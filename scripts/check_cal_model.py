#!/usr/bin/env python3
"""Cross-check the calibration-latch peak hold against the firmware C.

Compiles scripts/cal_harness.c (which includes cal_latch_core.h, the same
header handlers.c uses) and compares it with a Python model over random
column/table sequences.

Usage: python scripts/check_cal_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

CAL_KEY_COUNT = 84


class CalLatch:
    def __init__(self):
        self.peak = [0] * CAL_KEY_COUNT
        self.seen = False

    def begin(self):
        self.peak = [0] * CAL_KEY_COUNT
        self.seen = True

    def sample(self, col, values):
        if not self.seen:
            self.begin()
        base = col * 6
        for r, v in enumerate(values):
            if v > self.peak[base + r]:
                self.peak[base + r] = v
        return self.peak[base:base + 6]


def sequence(rnd, n=500):
    out = []
    for i in range(n):
        col = rnd.randrange(14)
        phase = (i // 50) % 3
        if phase == 0:
            vals = [rnd.randint(0, 400) for _ in range(6)]
        elif phase == 1:
            vals = [max(0, 350 - (i % 50) * 5) for _ in range(6)]
        else:
            vals = [min(400, (i % 50) * 6) for _ in range(6)]
        out.append((col, vals))
    return out


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    seeds = list(range(1, 21))
    events = 0
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "cal_harness.exe" if os.name == "nt" else "cal_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "cal_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1

        for seed in seeds:
            seq = sequence(random.Random(seed))
            # 255 is past the 3 real pages: it must read all zeros.
            pages = [0, 1, 2, 3, 255]
            payload = "\n".join(
                [f"S {c} " + " ".join(map(str, v)) for c, v in seq]
                + [f"P {p}" for p in pages]
            )
            run = subprocess.run(
                [exe], input=payload + "\n", capture_output=True, text=True,
            )
            if run.returncode != 0:
                print("FAIL: harness exited", run.returncode, file=sys.stderr)
                return 1
            c_out = [[int(x) for x in line.split()] for line in run.stdout.splitlines()]

            model = CalLatch()
            maxima = [0] * CAL_KEY_COUNT
            for i, (col, vals) in enumerate(seq):
                py = model.sample(col, vals)
                for r, v in enumerate(vals):
                    maxima[col * 6 + r] = max(maxima[col * 6 + r], v)
                if c_out[i] != py:
                    print(f"FAIL seed {seed} event {i}: C={c_out[i]} Python={py}",
                          file=sys.stderr)
                    return 1
            # The latch is exactly the per-position maximum.
            assert model.peak == maxima, seed
            # GET paging: 32 entries per page, zero past the table.
            for p, got in zip(pages, c_out[len(seq):]):
                expected = [
                    model.peak[p * 32 + i] if p * 32 + i < CAL_KEY_COUNT else 0
                    for i in range(32)
                ]
                assert got == expected, (seed, p)
            events += len(seq)

    print(
        f"cal model check: OK ({len(seeds)} sequences, {events} events, "
        "C and Python identical; peaks equal per-position maxima)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
