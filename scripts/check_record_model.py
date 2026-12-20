#!/usr/bin/env python3
"""Cross-check the on-device recording core against the firmware C.

Compiles scripts/record_harness.c (which includes record_core.h, the same
header handlers.c uses) and replays random delay, buffer and edge operations.

Usage: python scripts/check_record_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

U32 = 0xFFFFFFFF
COLUMNS = 14
ROWS = 6


def ms_delta(now, last, clock):
    if clock == 0:
        # Mirror rec_ms_delta: an unknown clock yields no meaningful delay.
        return 0
    cycles = (now - last) & U32
    ms = (cycles * 1000) // clock
    return min(ms, 65535)


def push(buf, key, down, delay, limit=8):
    if len(buf) >= limit:
        return
    buf.append((key, down, delay))


def read_byte(buf, count, idx):
    raw = b"".join(bytes([k, dn]) + dl.to_bytes(2, "little") for k, dn, dl in buf)
    return raw[idx] if idx < count * 4 else 0


def edges(prev, cur, limit):
    out = []
    n = 0
    for col in range(COLUMNS):
        p = prev[col]
        now = cur[col]
        for row in range(ROWS):
            pb = (p >> row) & 1
            cb = (now >> row) & 1
            if pb != cb:
                if n >= limit:
                    return out, prev
                out.append((col * ROWS + row, cb, 0))
                n += 1
            p = (p & ~(1 << row)) | (cb << row)
            prev[col] = p
    return out, prev


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(103)
    lines = []
    expected = []
    buf = []
    prev = [0] * COLUMNS
    for _ in range(4000):
        kind = rnd.randrange(5)
        if kind == 0:
            now = rnd.getrandbits(32)
            last = rnd.getrandbits(32)
            clock = rnd.choice([0, 1, 1000, 1_000_000, 216_000_000])
            lines.append(f"D {now} {last} {clock}")
            expected.append(str(ms_delta(now, last, clock)))
        elif kind == 1:
            lines.append("R")
            buf = []
            expected.append("R")
        elif kind == 2:
            key = rnd.randrange(84)
            down = rnd.randrange(2)
            delay = rnd.randrange(65536)
            lines.append(f"P {key} {down} {delay}")
            push(buf, key, down, delay)
            tail = f" {buf[-1][0]} {buf[-1][1]} {buf[-1][2]}" if buf else ""
            expected.append(f"{len(buf)}{tail}")
        elif kind == 4:
            count = rnd.randrange(0, len(buf) + 1)
            idx = rnd.randrange(0, count * 4 + 5)
            lines.append(f"X {count} {idx}")
            expected.append(str(read_byte(buf, count, idx)))
        else:
            cur = [rnd.randrange(256) for _ in range(COLUMNS)]
            limit = rnd.randrange(0, 9)
            lines.append(
                f"E {limit} " + "".join(f"{b:02x}" for b in prev)
                + " " + "".join(f"{b:02x}" for b in cur)
            )
            out, prev = edges(prev, cur, limit)
            tail = "".join(f" {k} {d} {delay}" for k, d, delay in out)
            expected.append(
                f"{len(out)}{tail} |" + "".join(f"{b:02x}" for b in prev)
            )

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "record_harness.exe" if os.name == "nt" else "record_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "record_harness.c")],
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
        c_out = run.stdout.splitlines()

    for i, (c, p) in enumerate(zip(c_out, expected)):
        if c != p:
            print(f"FAIL op {i} ({lines[i]}):\n  C={c}\n  P={p}", file=sys.stderr)
            return 1
    if len(c_out) != len(expected):
        print(f"FAIL length C={len(c_out)} Python={len(expected)}", file=sys.stderr)
        return 1

    # Explicit edge properties.
    assert ms_delta(0x10000, 0xFFFF0000, 1_000_000) == 131
    assert ms_delta(100_000, 0, 1000) == 65535
    assert ms_delta(0xFFFFFFFF, 0, 0) == 0, "unknown clock must not divide by zero"
    p = [0] * COLUMNS
    cur = [0] * COLUMNS
    cur[2] = (1 << 3) | (1 << 4)
    out, p = edges(p, cur, 1)
    assert len(out) == 1 and p[2] & (1 << 3)
    assert not (p[2] & (1 << 4)), "unprocessed edge must stay pending"
    out, p = edges(p, cur, 5)
    assert len(out) == 1 and out[0][0] == 2 * ROWS + 4

    print(f"record model check: OK ({len(lines)} operations, C and Python identical)")


if __name__ == "__main__":
    sys.exit(main())
