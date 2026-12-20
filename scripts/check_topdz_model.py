#!/usr/bin/env python3
"""Cross-check the top-deadzone table access against the firmware C.

Compiles scripts/topdz_harness.c (which includes topdz_core.h, the same header
handlers.c uses), replays a random sequence of per-key/paged SETs and GETs, and
checks the depth-unit Schmitt clamp against a Python mirror.

Usage: python scripts/check_topdz_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

KEY_COUNT = 84
PAGE_BYTES = 28
GET_KEYS = 32


def apply(table, flag, page, payload):
    if flag == 0:
        if page < KEY_COUNT:
            table[page] = payload[0] | (payload[1] << 8)
        return
    for i in range(PAGE_BYTES):
        idx = page * PAGE_BYTES + i
        if idx >= KEY_COUNT:
            break
        table[idx] = payload[i * 2] | (payload[i * 2 + 1] << 8)


def page_value(table, page, i):
    idx = page * GET_KEYS + i
    return table[idx] if idx < KEY_COUNT else 0


def get_value(table, flag, page, i):
    """Mirror of topdz_get_value: flag 0 is per-key, anything else is a page."""
    if flag == 0:
        return table[page] if page < KEY_COUNT else 0
    return page_value(table, page, i)


def clamp(d, dz, low):
    """Mirror of topdz_clamp_depth -> (output, new low)."""
    if dz == 0:
        return d, 0
    if low:
        if d > dz + 2:
            low = 0
    elif d <= dz:
        low = 1
    return (0 if low else d), low


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(23)
    table = [0] * KEY_COUNT
    lines = []
    expected = []
    for _ in range(3000):
        if rnd.random() < 0.55:
            flag = rnd.choice([0, 1, 2])
            page = rnd.randrange(0, 6)
            payload = [rnd.randrange(0, 256) for _ in range(PAGE_BYTES * 2)]
            lines.append(f"S {flag} {page} " + "".join(f"{b:02x}" for b in payload))
            apply(table, flag, page, payload)
            expected.append("OK")
        else:
            flag = rnd.choice([0, 0, 1, 2])
            page = rnd.randrange(0, 6)
            i = rnd.randrange(0, 32)
            lines.append(f"G {flag} {page} {i}")
            expected.append(str(get_value(table, flag, page, i)))

    # Extreme page/index: page 255 is far past the 84-entry table.
    payload = [0xFF] * (PAGE_BYTES * 2)
    lines.append("S 1 255 " + "".join(f"{b:02x}" for b in payload))
    apply(table, 1, 255, payload)
    expected.append("OK")
    lines.append("G 1 255 31")
    expected.append(str(page_value(table, 255, 31)))
    assert page_value(table, 255, 31) == 0

    # A per-key GET must return that key, not page `key_index`. Set key 1 to a
    # distinctive value: flag 0 reads 0x1234, the paged form reads key 32.
    lines.append("S 0 1 3412")
    apply(table, 0, 1, [0x34, 0x12])
    expected.append("OK")
    assert table[1] == 0x1234 and table[32] != table[1]
    lines.append("G 0 1 0")
    expected.append(str(get_value(table, 0, 1, 0)))
    assert get_value(table, 0, 1, 0) == 0x1234
    lines.append("G 1 1 0")
    expected.append(str(get_value(table, 1, 1, 0)))
    assert get_value(table, 1, 1, 0) == table[32]

    # Depth-unit Schmitt clamp: every boundary band, plus random walks with
    # per-deadzone state. A dz of 65535 also proves the dz+2 comparison is done
    # in 32 bits (it would wrap to 1 in u16 and leave the deadzone instantly).
    clamp_state = {}
    clamp_cases = []
    edge_depths = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13,
                   19, 20, 21, 22, 23, 49, 50, 51, 52, 53, 400, 65535]
    for dz in [0, 1, 5, 10, 20, 50, 400, 65535]:
        for d in edge_depths:
            clamp_cases.append((dz, d))
    for _ in range(2000):
        dz = rnd.choice([0, 1, 2, 5, 10, 20, 50, 400, 65535])
        clamp_cases.append((dz, rnd.randrange(0, 600)))

    for dz, d in clamp_cases:
        low = clamp_state.get(dz, 0)
        out, newlow = clamp(d, dz, low)
        lines.append(f"C {dz} {low} {d}")
        expected.append(f"{out} {newlow}")
        clamp_state[dz] = newlow

        assert out in (0, d)
        if dz == 0:
            assert out == d and newlow == 0
        if low != 0:
            # Once inside, only a depth above dz+2 may leave.
            if d <= dz + 2:
                assert newlow == 1 and out == 0
        elif d > dz:
            assert newlow == 0 and out == d

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "topdz_harness.exe" if os.name == "nt" else "topdz_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "topdz_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe], input="\n".join(lines) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = run.stdout.splitlines()

    for i, (c, p) in enumerate(zip(c_out, expected)):
        if c != p:
            print(f"FAIL op {i} ({lines[i]}): C={c} Python={p}", file=sys.stderr)
            return 1
    if len(c_out) != len(expected):
        print(f"FAIL length C={len(c_out)} Python={len(expected)}", file=sys.stderr)
        return 1

    # Table invariants after the whole sequence.
    assert all(0 <= v <= 0xFFFF for v in table)
    # Page 3 of GET starts at index 96, past the 84-entry table.
    assert page_value(table, 3, 0) == 0
    print(f"topdz model check: OK ({len(lines)} operations, C and Python identical; "
          "table and depth-unit Schmitt clamp)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
