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
        target=0x0800E26C,       # mode 0 / Rapid Trigger per-key evaluation (in app flash)
        handler="handle_rt_eval",
        mode="filter",           # preserves r0-r3, r12, lr; returns 0 to continue to original
        displace=4,              # push.w {r4-fp, lr} — 4-byte Thumb2, safe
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
    Hook(
        name="press_hid_key",
        target=0x080078FC,       # press_hid_key(uint8_t keycode)
        handler="handle_press_hid_key",
        mode="filter",
        displace=6,              # push {r4} (2B) + sub.w r2, r0, #0xe0 (4B) — 6 bytes, safe
    ),
]

BINARY_PATCHES = [
    # NOTE: Keep stock 0x08005C10 (8-sample boxcar + 2-sample EMA ADC filter),
    # stock 0x08014234 (USB configured state check), and stock 0x0801424A (periodic loop)
    # intact for noise immunity, stability, and zero double-tapping.
    BinaryPatch(
        0x08014292,
        b'\xf1\xf7\xe8\xf9',  # bl 0x8005666 (__aeabi_memset on led_buf)
        b'',                   # replaced by BL to handle_led_memset in patch zone
        "Main loop: skip redundant 1464B LED memset once blank frame latched in Turbo mode",
        bl_symbol="handle_led_memset",
    ),
    BinaryPatch(
        0x0801429A,
        b'\x00\xf0\xf1\xfa',  # bl 0x8014880 (original indicator call)
        b'',                   # replaced by BL to handle_indicator_led in patch zone
        "Main loop: gate indicator LED call on turbo mode (turbo ON → skip caps/win overlay)",
        bl_symbol="handle_indicator_led",
    ),
    BinaryPatch(
        0x080142B2,
        b'\xf1\xf7\x61\xf9',  # bl 0x8005578 (memcpy led_buf -> dma_buf)
        b'',                   # replaced by BL to handle_led_dma_copy in patch zone
        "Main loop: skip redundant 1464B LED DMA memcpy once frame latched in Turbo mode",
        bl_symbol="handle_led_dma_copy",
    ),
    BinaryPatch(
        0x0801C276,
        b'\x01',               # 0x0801C274+2 in ROM factory config struct: 1 = 4000Hz
        b'\x00',               # 0 = 8000Hz default on wipe / factory reset
        "Factory defaults table (0x0801C274+2): default polling rate 8000Hz (0) instead of 4000Hz (1)",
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
