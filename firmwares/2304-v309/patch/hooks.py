#!/usr/bin/env python3
"""
Hook configuration for FUN60 Pro (dev_id 2304, firmware v309) standard-RT patch.

Goal: implement true traditional / standard Rapid Trigger with runtime flavor
switching and patch discovery.

Hooks:
  1. rt_eval (0x08001FE8):
     Filter hook on per-key RT evaluation. When g_rt_flavour == 0 (traditional/standard),
     disarms RT whenever key depth rises above actuation (d < act). When g_rt_flavour == 1,
     passes through to stock continuous RT (CRT).
  2. vendor_dispatch (0x08011BF8):
     Filter hook on vendor command dispatch. Handles:
       - 0xE7: GET_PATCH_INFO (returns magic 0xCAFE, version, capability standard_rt)
       - 0x1F: SET_RTMODE (0 = traditional, 1 = continuous)
       - 0x9F: GET_RTMODE (returns current RT flavor)
     Other commands pass through to original firmware handlers.

Usage:
    python3 hooks.py generate    # Write hooks_gen.S
    python3 hooks.py patch       # Compile + splice hook.bin into fw_at32.bin
    python3 hooks.py validate    # Validate hook points only
"""

import sys
from pathlib import Path

# Shared hook framework at repo root
sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent.parent / "patch"))
from hook_framework import BinaryPatch, Hook, PatchProject

SCRIPT_DIR = Path(__file__).parent

HOOKS = [
    Hook(
        name="rt_eval",
        target=0x08001FE8,       # rt_eval_per_key
        handler="handle_rt_eval",
        mode="filter",
        displace=4,              # stmdb sp!,{r4-r10,lr} — 4-byte Thumb2, safe
    ),
    Hook(
        name="vendor_dispatch",
        target=0x08011BF8,       # vendor_command_dispatch
        handler="handle_vendor_cmd",
        mode="filter",
        displace=4,              # stmdb sp!,{r4-r10,lr} — 4-byte Thumb2, safe
    ),
    Hook(
        name="matrix_scan",
        target=0x08005774,       # matrix_scan
        handler="handle_matrix_scan",
        mode="filter",
        displace=4,              # stmdb sp!,{r4-r10,fp,ip,lr} — 4-byte Thumb2, safe
    ),
]

BINARY_PATCHES = [
    BinaryPatch(
        0x08005C10,
        b'\x40\xd0',  # beq.n 0x8005c94
        b'\x00\xbf',  # nop
        "ADC scan: bypass 8-sample boxcar & 2-sample EMA filter (raw 1-sample fast path)",
    ),
    BinaryPatch(
        0x0801424A,
        b'\x06\xd3',  # blo.n 0x801425a
        b'\x06\xe0',  # b.n   0x801425a
        "Main loop: bypass wireless check and dummy function calls on wired board",
    ),
    BinaryPatch(
        0x0801488C,
        b'\x70\x47\x38\xb5',  # bx lr; push {r3, r4, r5, lr}
        b'\x70\x47\x70\x47',  # bx lr; bx lr
        "Indicator LED: silence Caps Lock & Win Lock LED overlays (eliminates white LED bleed)",
    ),
    BinaryPatch(
        0x08014286,
        b'\x06\xd0',  # beq.n 0x8014296 (only skips memset, still executes indicator & 1464B memcpy)
        b'\x16\xd0',  # beq.n 0x80142b6 (skips entire LED rendering pipeline & memcpy when disabled)
        "Main loop: skip all LED frame processing and 1464-byte memcpy when backlight is disabled",
    ),
    BinaryPatch(
        0x08014234,
        b'\xa0\x7e\x06\x28\x03\xd1',  # ldrb r0,[r4,#0x1a]; cmp r0,#6; bne 0x8014242
        b'\x00\xbf\x00\xbf\x00\xbf',  # 3x nop
        "Main loop: unconditional USB HID report dispatch (eliminates state-gating latency)",
    ),
    BinaryPatch(
        0x08002058,
        b'\x06\xd9',  # bls 0x8002068 (drops travel deltas equal to quantized threshold)
        b'\x06\xd3',  # blo 0x8002068 (accepts exact match, improving stroke boundary accuracy)
        "Rapid Trigger: allow exact sensitivity boundary match in downward RT re-fire evaluation",
    ),
]

project = PatchProject(
    hooks=HOOKS,
    binary_patches=BINARY_PATCHES,
    firmware_bin=SCRIPT_DIR / ".." / "fw_at32.bin",
    patched_bin=SCRIPT_DIR / ".." / "fw_at32_patched.bin",
    hook_bin=SCRIPT_DIR / "hook.bin",
    elf_path=SCRIPT_DIR / "hook.elf",
    build_dir=SCRIPT_DIR,
    engine_kwargs=dict(
        file_base=0x08000000,          # fw_at32.bin starts at flash 0x08000000
        patch_zone_start=0x0801e800,   # first free 2KB sector after code
        patch_zone_end=0x0801ffff,     # 6KB patch budget
    ),
    flash_size=256 * 1024,    # AT32F405RCT7: 256KB flash
    sram_size=96 * 1024,      # 96KB SRAM (0x20000000-0x20017FFF)
)

if __name__ == '__main__':
    project.main()
