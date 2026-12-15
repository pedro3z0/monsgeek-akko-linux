#!/usr/bin/env python3
"""Decode the rebuilt firmware image's binary patches and check their meaning.

The patch framework validates the *original* bytes it overwrites, but nothing
re-checks the final image: a stale splice, a reverted patch or a wrong BL
displacement would silently ship. This check decodes the instructions in
`fw_at32_patched.bin` and asserts:

  * GET_MACRO (0x8B) at 0x08012064 shifts the macro index by 8, not 9
    (stock was `lsls r0, r0, #9` = 0x0240; patched is 0x0200).
  * The depth-dispatch call at 0x0800DF18 is a BL to the top-deadzone handler.
    Stock called 0x0800E560.
  * Every other BL binary patch declared in `hooks.py` lands on its
    `bl_symbol` in `hook.elf` (when the ELF is present).

Skips cleanly when the firmware images are not present.

Usage: python scripts/check_patch_image_model.py
"""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
FW_DIR = os.path.join(REPO, "firmwares", "2304-v309")
PATCH_DIR = os.path.join(FW_DIR, "patch")
STOCK = os.path.join(FW_DIR, "fw_at32.bin")
PATCHED = os.path.join(FW_DIR, "fw_at32_patched.bin")
HOOK_ELF = os.path.join(PATCH_DIR, "hook.elf")

BASE = 0x08000000
GET_MACRO_SHIFT = 0x08012064
DISPATCH_BL = 0x0800DF18
STOCK_DISPATCH = 0x0800E560
# patch.ld: PATCH2 at 0x08020000, 32 KB before config at 0x08028000.
TEXT2_START = 0x08020000
TEXT2_END = 0x08028000


def read_u16(image, addr):
    off = addr - BASE
    return int.from_bytes(image[off:off + 2], "little")


def decode_bl(image, addr):
    """Return the absolute target of a Thumb-2 BL at addr, or None."""
    hi = read_u16(image, addr)
    lo = read_u16(image, addr + 2)
    if (hi & 0xF800) != 0xF000 or (lo & 0xD000) != 0xD000:
        return None
    s = (hi >> 10) & 1
    imm10 = hi & 0x3FF
    j1 = (lo >> 13) & 1
    j2 = (lo >> 11) & 1
    imm11 = lo & 0x7FF
    i1 = (~(j1 ^ s)) & 1
    i2 = (~(j2 ^ s)) & 1
    imm = (s << 24) | (i1 << 23) | (i2 << 22) | (imm10 << 12) | (imm11 << 1)
    if s:
        imm -= 1 << 25
    return (addr + 4 + imm) & 0xFFFFFFFF


def elf_symbols(path):
    """Minimal ELF32 little-endian symbol table reader."""
    data = open(path, "rb").read()
    if data[:4] != b"\x7fELF" or data[4] != 1 or data[5] != 1:
        return {}
    shoff = int.from_bytes(data[32:36], "little")
    shentsize = int.from_bytes(data[46:48], "little")
    shnum = int.from_bytes(data[48:50], "little")
    sections = []
    for i in range(shnum):
        off = shoff + i * shentsize
        sections.append([
            int.from_bytes(data[off + j:off + j + 4], "little")
            for j in range(0, 40, 4)
        ])
    for sh in sections:
        if sh[1] != 2:  # SHT_SYMTAB
            continue
        strtab = sections[sh[6]]
        strings = data[strtab[4]:strtab[4] + strtab[5]]
        symbols = {}
        entsize = sh[9] or 16
        for off in range(sh[4], sh[4] + sh[5], entsize):
            name_off = int.from_bytes(data[off:off + 4], "little")
            value = int.from_bytes(data[off + 4:off + 8], "little")
            if name_off == 0 or value == 0:
                continue
            end = strings.find(b"\0", name_off)
            name = strings[name_off:end].decode("utf-8", "replace")
            symbols[name] = value & ~1  # clear the Thumb bit
        return symbols
    return {}


def declared_bl_patches():
    """The BL binary patches from the patch project's own configuration."""
    if PATCH_DIR not in sys.path:
        sys.path.insert(0, PATCH_DIR)
    import hooks  # noqa: E402  (needs the path above)

    return [p for p in hooks.project.binary_patches if p.bl_symbol is not None]


def main():
    if not os.path.exists(STOCK) or not os.path.exists(PATCHED):
        print("SKIP: firmware images not found")
        return 0
    stock = open(STOCK, "rb").read()
    patched = open(PATCHED, "rb").read()
    symbols = elf_symbols(HOOK_ELF) if os.path.exists(HOOK_ELF) else {}
    failures = []

    # GET_MACRO macro-index shift: 9 (stock) -> 8 (patched).
    if read_u16(stock, GET_MACRO_SHIFT) != 0x0240:
        failures.append(
            f"stock GET_MACRO at 0x{GET_MACRO_SHIFT:08X} is "
            f"0x{read_u16(stock, GET_MACRO_SHIFT):04X}, expected 0x0240 (lsls #9)")
    got_shift = read_u16(patched, GET_MACRO_SHIFT)
    if got_shift != 0x0200:
        failures.append(
            f"patched GET_MACRO at 0x{GET_MACRO_SHIFT:08X} is 0x{got_shift:04X}, "
            "expected 0x0200 (lsls #8)")

    # The dispatch site in particular: stock target must still be the dispatcher.
    stock_target = decode_bl(stock, DISPATCH_BL)
    if stock_target != STOCK_DISPATCH:
        failures.append(
            f"stock dispatch at 0x{DISPATCH_BL:08X} targets "
            f"{stock_target if stock_target is None else hex(stock_target)}, "
            f"expected 0x{STOCK_DISPATCH:08X}")

    # Every declared BL patch must point at its symbol in the rebuilt image.
    checked = 0
    dispatch_detail = None
    for patch in declared_bl_patches():
        target = decode_bl(patched, patch.addr)
        expected = symbols.get(patch.bl_symbol)
        if target is None:
            failures.append(
                f"0x{patch.addr:08X} ({patch.bl_symbol}): not a BL")
            continue
        if expected is not None and target != expected:
            failures.append(
                f"0x{patch.addr:08X} ({patch.bl_symbol}): targets "
                f"0x{target:08X}, symbol is at 0x{expected:08X}")
            continue
        if expected is None and patch.addr == DISPATCH_BL \
                and not (TEXT2_START <= target < TEXT2_END):
            failures.append(
                f"dispatch targets 0x{target:08X}, outside .text2 "
                f"0x{TEXT2_START:08X}-0x{TEXT2_END:08X}")
            continue
        if patch.addr == DISPATCH_BL:
            dispatch_detail = (
                f"0x{target:08X} [{patch.bl_symbol}]" if expected is not None
                else f"0x{target:08X} [.text2]")
        checked += 1

    if failures:
        for f in failures:
            print(f"FAIL: {f}", file=sys.stderr)
        return 1
    print(
        "patch image check: OK "
        f"(GET_MACRO 0x{GET_MACRO_SHIFT:08X} lsls #8; "
        f"{checked} BL patches resolved"
        + (f"; dispatch 0x{DISPATCH_BL:08X} -> {dispatch_detail}" if dispatch_detail else "")
        + ")"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
