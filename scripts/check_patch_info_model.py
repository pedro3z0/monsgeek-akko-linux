#!/usr/bin/env python3
"""Cross-check the GET_PATCH_INFO payload against the firmware C.

Compiles scripts/patch_info_harness.c (which includes patch_info_core.h, the
same header handlers.c uses) and compares the exact 13-byte layout.

Usage: python scripts/check_patch_info_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile


def encode(version, caps):
    return bytes([
        0xCA, 0xFE, version & 0xFF,
        caps & 0xFF, (caps >> 8) & 0xFF,
    ]) + b"MONSMOD\0"


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    cases = []
    for caps in (0, 1, 0x80, 0x680, 0xE80, 0xFFFF):
        for version in (0, 1, 2, 255):
            cases.append((version, caps))
    rnd = random.Random(67)
    for _ in range(500):
        cases.append((rnd.randrange(256), rnd.randrange(65536)))

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "patch_info_harness.exe" if os.name == "nt" else "patch_info_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "patch_info_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe], input="\n".join(f"{v} {c}" for v, c in cases) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = run.stdout.splitlines()

    for i, (version, caps) in enumerate(cases):
        want = encode(version, caps).hex()
        if c_out[i] != want:
            print(f"FAIL case {i} v={version} caps={caps}: C={c_out[i]} Python={want}",
                  file=sys.stderr)
            return 1
        raw = bytes.fromhex(c_out[i])
        assert raw[:2] == b"\xca\xfe"
        assert raw[2] == version
        assert raw[3] | (raw[4] << 8) == caps
        assert raw[5:] == b"MONSMOD\0"

    print(f"patch info model check: OK ({len(cases)} cases, C and Python identical; "
          "caps round-trip)")


if __name__ == "__main__":
    sys.exit(main())
