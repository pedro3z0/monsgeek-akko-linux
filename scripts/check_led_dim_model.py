#!/usr/bin/env python3
"""Cross-check the WS2812 dim transform against the firmware C.

Compiles scripts/led_dim_harness.c (which includes led_dim_core.h, the same
header handlers.c uses) and compares every channel value plus random buffers
with a reference model: value >> 2, floored at 1 when lit.

Usage: python scripts/check_led_dim_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

ON = 0xF0
OFF = 0xC0


def decode(ch):
    v = 0
    for b in ch:
        v = (v << 1) | (1 if b != OFF else 0)
    return v


def encode(v):
    return [ON if (v >> (7 - i)) & 1 else OFF for i in range(8)]


def dim_ref(ch):
    v = decode(ch)
    nv = 0 if v == 0 else max(1, v >> 2)
    return encode(nv)


def dim_buffer_ref(buf):
    out = list(buf)
    for i in range(0, len(buf) - 7, 8):
        out[i:i + 8] = dim_ref(buf[i:i + 8])
    # A trailing partial channel is untouched (same loop bound as the C).
    return out


def to_hex(buf):
    return "".join(f"{b:02x}" for b in buf)


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    cases = []
    # Every possible channel value.
    for v in range(256):
        cases.append(encode(v))
    # Random multi-channel buffers, including a non-channel tail.
    rnd = random.Random(61)
    for _ in range(200):
        n = rnd.randrange(1, 12)
        buf = []
        for _ in range(n):
            buf += encode(rnd.randrange(256))
        buf += [rnd.randrange(256) for _ in range(rnd.randrange(0, 8))]
        cases.append(buf)

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "led_dim_harness.exe" if os.name == "nt" else "led_dim_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "led_dim_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe], input="\n".join(to_hex(c) for c in cases) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = run.stdout.splitlines()

    for i, case in enumerate(cases):
        want = to_hex(dim_buffer_ref(case))
        if c_out[i] != want:
            print(f"FAIL case {i} ({to_hex(case)}): C={c_out[i]} Python={want}", file=sys.stderr)
            return 1

    # The floor must be monotonic: 1..8 -> 1,1,1,1,1,1,1,2 (the old bit-1
    # floor gave 2,2,2,1,1,1,1,2).
    floor = [decode(dim_ref(encode(v))) for v in range(1, 9)]
    assert floor == [1, 1, 1, 1, 1, 1, 1, 2], floor
    values = [decode(dim_ref(encode(v))) for v in range(256)]
    assert values == sorted(values), "dim must not get brighter as input grows"
    assert decode(dim_ref(encode(0))) == 0
    print(
        f"led dim model check: OK (256 channel values + {len(cases) - 256} buffers, "
        "C and Python identical; monotonic 1-bit floor)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
