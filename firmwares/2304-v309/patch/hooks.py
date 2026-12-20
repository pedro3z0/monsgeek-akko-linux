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
        name="snaptap_eval",
        target=0x0800F1BC,       # mode 7 / SnapTap+RT per-key evaluation
        handler="handle_snaptap_eval",
        mode="filter",
        displace=4,              # push.w {r4-fp, lr} — 4-byte Thumb2, safe
    ),
    Hook(
        name="post_scan_entry",
        target=0x0800FB42,       # stock post-scan routine, after base load
        handler="handle_post_scan_entry",
        mode="filter",
        displace=4,              # ldrb.w r1, [r0, #0x7b5] — 4-byte Thumb2
    ),
    Hook(
        name="post_scan_exit",
        target=0x0801086C,       # main return, matches the entry push
        handler="handle_post_scan_exit",
        mode="filter",
        displace=4,              # pop.w {r4-r11, pc} — 4-byte Thumb2
    ),
    Hook(
        name="key_event_prof",
        target=0x08010A44,       # FN_KEY_EVENT, counted while inside post-scan
        handler="handle_key_event_prof",
        mode="filter",
        displace=4,              # push.w {r4-r10, lr} — 4-byte Thumb2
    ),
    Hook(
        name="pending_flag_store",
        target=0x08011856,       # strb.w r1, [r2, #0x7b5] (TIM4 path)
        handler="handle_pending_flag_store",
        mode="filter",
        displace=4,              # strb.w r1, [r2, #0x7b5] — 4-byte Thumb2
    ),
    Hook(
        name="press_edge",
        target=0x080078FC,       # press_hid_key entry (r0 = HID usage)
        handler="handle_press_edge",
        mode="filter",
        displace=6,              # push {r4}; sub.w r2, r0, #0xe0
    ),
    Hook(
        name="usb_in_complete",
        target=0x08015CDE,       # OTG IN handler, before bl 0x0801501C
        handler="handle_usb_in_complete",
        mode="filter",
        displace=4,              # mov r0, r10; ldr r1, [r5, #0x14]
    ),
    Hook(
        name="usb_isr_entry",
        target=0x08015C04,       # OTG IN handler entry
        handler="handle_usb_isr_entry",
        mode="filter",
        displace=4,              # push.w {r0, r4-r11, lr}
    ),
    Hook(
        name="usb_isr_exit",
        target=0x08015D24,       # OTG IN handler main return
        handler="handle_usb_isr_exit",
        mode="filter",
        displace=4,              # pop.w {r3-r11, pc}
    ),
]

BINARY_PATCHES = [
    # Skip stock active6 held-key re-scan (0x08005784..0x080057F0 -> 0x080057F2):
    # stock active6 locks slot0 on the last touched key (~18us wasted even at idle),
    # stalls +18us per held key, and runs stock 8-boxcar over our 4-sample trimmed-mean filter.
    BinaryPatch(
        0x08005782,
        b'\x06\x28',          # cmp r0, #6
        b'\x36\xe0',          # b #0x080057F2
        "matrix_scan: bypass stock active6 8-boxcar rescan loop",
    ),
    # Replace stock bitbanged entry column shift register (up to 48 BL calls) with direct GPIO writes:
    BinaryPatch(
        0x080057F2,
        b'\x94\xf8\x09\x89',  # ldrb.w r8, [r4, #0x909]
        b'',                   # replaced by BL to handle_entry_shift
        "matrix_scan entry: direct AHB1 GPIO column shift + row mux reset",
        bl_symbol="handle_entry_shift",
    ),
    BinaryPatch(
        0x080057F6,
        b'\xdf\xf8\x80\x93\x10\x21',  # ldr.w sb,[pc,#0x380]; movs r1,#0x10
        b'\xdf\xf8\x84\x73\x30\xe0',  # ldr.w r7,[pc,#0x384] (=GPIOC); b #0x0800585E (delay_us(5))
        "matrix_scan entry: restore GPIOC r7 and branch to delay_us(5)",
    ),
    # Replace stock 0x08005C94..0x08005E28 8-sample boxcar+EMA with adaptive 4-sample trimmed-mean+EMA:
    BinaryPatch(
        0x08005884,
        b'\x94\xf8\x08\x09',  # ldrb.w r0, [r4, #0x908]
        b'',                   # replaced by BL to handle_row_gate
        "matrix_scan row gate: skip disabled or non-priority rows & load per-key ring cbc",
        bl_symbol="handle_row_gate",
    ),
    BinaryPatch(
        0x08005888,
        b'\x94\xf8\x09\x19\x28\x44\x01\xeb',  # 8B original instructions
        b'\x00\x28\x40\xf0\x95\x85\x06\xe0',  # cmp r0,#0; bne.w 0x080063b8; b.n 0x0800589e
        "matrix_scan row gate: skip row if r0 != 0 else continue row scan",
    ),
    BinaryPatch(
        0x08005C94,
        b'\x94\xf8\x08\x19',  # ldrb.w r1, [r4, #0x908]
        b'\x94\xf8\x09\x09',  # ldrb.w r0, [r4, #0x909]  (arg0 = col)
        "matrix_scan ADC filter callout arg0 (col)",
    ),
    BinaryPatch(
        0x08005C98,
        b'\x05\xeb\x40\x10',  # add.w r0, r5, r0, lsl #5
        b'\x94\xf8\x08\x19',  # ldrb.w r1, [r4, #0x908]  (arg1 = row)
        "matrix_scan ADC filter callout arg1 (row)",
    ),
    BinaryPatch(
        0x08005C9C,
        b'\x00\xeb\x01\x10',  # add.w r0, r0, r1, lsl #4
        b'',                   # replaced by BL to handle_adc_filter in patch zone
        "matrix_scan: call adaptive 4-sample trimmed-mean + dual-EMA ADC filter",
        bl_symbol="handle_adc_filter",
    ),
    BinaryPatch(
        0x08005CA0,
        b'\x00\xf5',          # first 2B of add.w r0, r0, #0x1000
        b'\xf0\xe7',          # b #0x08005C84 (proceed to key_analog_depth_calc)
        "matrix_scan ADC filter callout return to depth_calc",
    ),
    # Replace matrix_scan exit / shift-out / next_col scheduler with direct GPIO flush
    # and interleaved Priority Scan scheduler (per-col ring counter + ghost-free 14-col flush):
    BinaryPatch(
        0x080063CC,
        b'\x94\xf8\x09\x09',  # ldrb.w r0, [r4, #0x909]
        b'',                   # replaced by BL to handle_matrix_scan_exit
        "matrix_scan exit: direct GPIO flush + Priority Scan scheduler",
        bl_symbol="handle_matrix_scan_exit",
    ),
    BinaryPatch(
        0x080063D0,
        b'\x40\x1c',          # adds r0, r0, #1
        b'\x5b\xe0',          # b.n #0x0800648A (pop + b.w 0x0800FB40)
        "matrix_scan exit: jump to pop/post_scan",
    ),
    # Align depth_calc evaluation & 0x1B report gate with the 0.10mm (0x0A) RT floor:
    BinaryPatch(
        0x0800DF10,
        b'\x14\x2a',          # cmp r2, #0x14 (0.20mm)
        b'\x0a\x2a',          # cmp r2, #0x0a (0.10mm)
        "depth_calc: lower key_eval_dispatch entry gate from 0.20mm to 0.10mm",
    ),
    BinaryPatch(
        0x0800DF22,
        b'\x14\x28',          # cmp r0, #0x14 (0.20mm)
        b'\x0a\x28',          # cmp r0, #0x0a (0.10mm)
        "depth_calc: lower key_eval_dispatch release-to-0 gate from 0.20mm to 0.10mm",
    ),
    BinaryPatch(
        0x0800DF5A,
        b'\x14\x29',          # cmp r1, #0x14 (0.20mm)
        b'\x0a\x29',          # cmp r1, #0x0a (0.10mm)
        "depth_calc: lower 0x1B depth telemetry active threshold from 0.20mm to 0.10mm",
    ),
    # Prevent mid-feather rest-baseline shifts when hovering at 0.10-0.30mm:
    BinaryPatch(
        0x0800DFC0,
        b'\x1e\x29',          # cmp r1, #0x1e (0.30mm)
        b'\x08\x29',          # cmp r1, #0x08 (0.08mm)
        "depth_calc: restrict dynamic rest re-zeroing to true rest <= 0.08mm",
    ),
    # Honor user anti_mistouch=off consistently during multi-key strafes/holds:
    BinaryPatch(
        0x0800E7A0,
        b'\x04\xbf\xb4\xf8\x24\x17\x00\x29',  # itt eq; ldrheq.w r1,[r4,#0x724]; cmpeq r1,#0
        b'\x00\xbf\x00\xbf\x00\xbf\x00\xbf',  # 4x nop (keep user anti_mistouch gate only)
        "key_eval_dispatch: do not silently clamp act/rt on multi-key hold when anti_mistouch is off",
    ),
    # Reduce hidden direction-reversal hold floor when rt_stability == 0 (0.10mm -> 0.04mm):
    BinaryPatch(
        0x08010F34,
        b'\x0a\x21',          # movs r1, #0x0a (0.10mm)
        b'\x04\x21',          # movs r1, #0x04 (0.04mm)
        "KBOPTION init: lower rt_stability==0 reversal hold floor from 0.10mm to 0.04mm",
    ),
    BinaryPatch(
        0x0801255A,
        b'\x0a\x22',          # movs r2, #0x0a (0.10mm)
        b'\x04\x22',          # movs r2, #0x04 (0.04mm)
        "KBOPTION apply: lower rt_stability==0 reversal hold floor from 0.10mm to 0.04mm",
    ),
    BinaryPatch(
        0x08014242,
        b'\xf3\xf7\xbd\xfe',  # bl 0x8007fc0 (RGB animation effect tick)
        b'',                   # replaced by BL to handle_led_effect in patch zone
        "Main loop: skip RGB effect calculation once latched in Turbo mode (off/dim)",
        bl_symbol="handle_led_effect",
    ),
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
    # Depth dispatch (0x0800DF18): clamp depth to zero below the top deadzone
    # before 0x0800E560 stores it at 0x200047B8, so normal-mode keys (not just
    # RT/SnapTap) honour 0xFB. r0=row, r1=col, r2=depth at this call.
    BinaryPatch(
        0x0800DF18,
        b'\x00\xf0\x22\xfb',  # bl 0x0800E560 (key_eval_dispatch)
        b'',                   # replaced by BL to handle_key_eval_depth
        "depth_calc: apply top deadzone to every key mode before dispatch",
        bl_symbol="handle_key_eval_depth",
    ),
    BinaryPatch(
        0x0801C276,
        b'\x01',               # 0x0801C274+2 in ROM factory config struct: 1 = 4000Hz
        b'\x00',               # 0 = 8000Hz default on wipe / factory reset
        "Factory defaults table (0x0801C274+2): default polling rate 8000Hz (0) instead of 4000Hz (1)",
    ),
    # GET_MACRO (0x8B) read stride: 0x08012064 computes macroIndex << 9 (x512)
    # before adding chunkIndex*64 and FLASH_MACROS_BASE (0x0802B800). SET_MACRO
    # and macro playback both use a 256-byte stride, so reads of index >= 1
    # returned the wrong slot (N read as 2N). Change the shift to <<8.
    BinaryPatch(
        0x08012064,
        b'\x40\x02',          # lsls r0, r0, #9
        b'\x00\x02',          # lsls r0, r0, #8  (macroIndex * 256)
        "GET_MACRO (0x8B): macro index stride 512 -> 256 bytes to match SET/playback",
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
        patch_zone_start=0x0801e700,   # free tail after 0x0801e6fc + 4KB sector before NVS
        patch_zone_end=0x0801f7ff,     # 4352B code budget (0x0801F800-0x0801FFFF reserved for NVS)
    ),
    flash_size=256 * 1024,    # AT32F405RCT7: 256KB flash
    sram_size=96 * 1024,      # 96KB SRAM (0x20000000-0x20017FFF)
)

if __name__ == '__main__':
    project.main()
    if len(sys.argv) >= 2 and sys.argv[1] == "patch":
        fw_path = SCRIPT_DIR / ".." / "fw_at32_patched.bin"
        data = bytearray(fw_path.read_bytes())
        changed = False
        for fname, addr, limit, label in [
            ("cold_adc.bin", 0x08005CA4, 388, "Cold section"),
            ("dead_exit.bin", 0x080063D4, 180, "Dead-exit section"),
            ("dead2.bin", 0x08005784, 108, "Dead2 section"),
            # 32KB erased gap before config at 0x08028000 (see patch.ld).
            ("text2.bin", 0x08020000, 32768, "Text2 section"),
        ]:
            p = SCRIPT_DIR / fname
            if p.exists():
                b = p.read_bytes()
                if len(b) > limit:
                    raise SystemExit(f"{fname} overflow: {len(b)} > {limit}")
                if len(b) > 0:
                    off = addr - 0x08000000
                    # A slice assignment past the end is clamped to the end by
                    # Python, which would append the section instead of placing
                    # it. Pad erased flash (0xFF) up to the offset explicitly.
                    if len(data) < off:
                        data.extend(b'\xff' * (off - len(data)))
                    data[off:off + len(b)] = b
                    changed = True
                    print(f"  {label}: {len(b)} / {limit} bytes at 0x{addr:08X}")
        if changed:
            fw_path.write_bytes(data)
