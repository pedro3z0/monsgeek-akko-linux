#!/usr/bin/env python3
"""Cross-check the matrix row gate and ring advance against the firmware C.

Compiles scripts/scan_harness.c (which includes scan_core.h, the same header
handlers.c uses) and replays random operations through both.

Usage: python scripts/check_scan_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

COLUMNS = 14
ROWS = 6
KEYS = COLUMNS * ROWS


def should_scan(col, row, disabled, is_prio, mask, disabled_table):
    idx = col * ROWS + row
    if col >= COLUMNS or row >= ROWS or idx >= KEYS:
        return 0
    if disabled_table[idx]:
        return 0
    if is_prio and not ((mask >> row) & 1):
        return 0
    return 1


def advance(cbc, col, mask):
    for r in range(1, ROWS):
        if (mask >> r) & 1:
            idx = col * ROWS + r
            cbc[idx] = (cbc[idx] + 1) & 7
    return cbc[col * ROWS:(col + 1) * ROWS]


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(53)
    disabled = [0] * KEYS
    cbc = [0] * KEYS
    lines = []
    expected = []
    for _ in range(5000):
        if rnd.random() < 0.6:
            col = rnd.randrange(0, 16)
            row = rnd.randrange(0, 8)
            dis = rnd.randrange(2)
            prio = rnd.randrange(2)
            mask = rnd.randrange(256)
            lines.append(f"G {col} {row} {dis} {prio} {mask}")
            idx = col * ROWS + row
            table = list(disabled)
            if idx < KEYS:
                table[idx] = dis
            expected.append(str(should_scan(col, row, dis, prio, mask, table)))
        else:
            col = rnd.randrange(COLUMNS)
            mask = rnd.randrange(256)
            lines.append(f"A {col} {mask}")
            expected.extend(str(v) for v in advance(cbc, col, mask))

    # Explicit extremes: out-of-range coordinates must be rejected before any
    # table index, and a priority row outside the mask must be skipped.
    for col, row, dis, prio, mask in [
        (255, 255, 0, 0, 0),
        (255, 255, 1, 1, 255),
        (13, 5, 0, 1, 0),
        (13, 5, 0, 1, (1 << 5)),
    ]:
        lines.append(f"G {col} {row} {dis} {prio} {mask}")
        table = list(disabled)
        idx = col * ROWS + row
        if idx < KEYS:
            table[idx] = dis
        expected.append(str(should_scan(col, row, dis, prio, mask, table)))

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "scan_harness.exe" if os.name == "nt" else "scan_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "scan_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run([exe], input="\n".join(lines) + "\n",
                             capture_output=True, text=True)
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = run.stdout.split()

    if c_out != expected:
        i = next(i for i, (c, p) in enumerate(zip(c_out, expected)) if c != p)
        print(f"FAIL at output {i}: C={c_out[i]} Python={expected[i]}", file=sys.stderr)
        return 1

    # Explicit gate cases.
    z = [0] * KEYS
    assert should_scan(0, 0, 0, 0, 0, z) == 1
    dz = list(z)
    dz[0] = 1
    assert should_scan(0, 0, 1, 0, 0, dz) == 0           # disabled
    assert should_scan(0, 1, 0, 1, 0b00, z) == 0          # priority slot, row not set
    assert should_scan(0, 1, 0, 1, 0b10, z) == 1          # priority slot, row set
    assert should_scan(14, 0, 0, 0, 0, z) == 0            # column out of range
    assert should_scan(13, 6, 0, 0, 0, z) == 0            # row out of range
    # Row 0 never advances.
    ring = [0] * KEYS
    advance(ring, 3, 0xFF)
    assert ring[3 * ROWS] == 0
    assert all(v <= 7 for v in ring)
    print(f"scan model check: OK ({len(lines)} operations, C and Python identical)")


if __name__ == "__main__":
    sys.exit(main())
