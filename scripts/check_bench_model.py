#!/usr/bin/env python3
"""Cross-check the benchmark accumulator against the firmware C.

Compiles scripts/bench_harness.c (which includes bench_core.h, the same header
handlers.c uses) and replays random cycle sequences, including 32-bit wrap and
an exact-zero counter value.

Usage: python scripts/check_bench_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

U32 = 0xFFFFFFFF


class Bench:
    def __init__(self):
        self.reset()

    def reset(self):
        self.started = False
        self.last_start = 0
        self.acc = 0
        self.min = U32
        self.max = 0
        self.last = 0
        self.samples = 0

    def sample(self, now):
        if self.started:
            loop = (now - self.last_start) & U32
            self.last = loop
            self.min = min(self.min, loop)
            self.max = max(self.max, loop)
            self.acc = (self.acc + loop) & U32
            self.samples += 1
        self.last_start = now
        self.started = True
        return (self.last, self.min, self.max, self.acc, self.samples)


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(97)
    model = Bench()
    lines = []
    expected = []
    now = rnd.getrandbits(32)
    for _ in range(3000):
        if rnd.random() < 0.03:
            lines.append("R")
            model.reset()
            expected.append("R")
        else:
            if rnd.random() < 0.15:
                now = rnd.getrandbits(32)  # arbitrary, may be 0
            else:
                now = (now + rnd.choice([0, 1, 2, 5, 100, 1_000_000, 200_000_000])) & U32
            lines.append(str(now))
            expected.append(" ".join(str(v) for v in model.sample(now)))

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "bench_harness.exe" if os.name == "nt" else "bench_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "bench_harness.c")],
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
            print(f"FAIL op {i} ({lines[i]}): C={c} Python={p}", file=sys.stderr)
            return 1

    # Explicit wrap and zero-start cases.
    b = Bench()
    b.sample(0xFFFFFF00)
    assert b.sample(0x100)[0] == 0x200
    b.reset()
    b.sample(0)
    assert b.sample(100)[0] == 100, "a zero counter value must not drop the next interval"
    print(
        f"bench model check: OK ({len(lines)} operations, C and Python identical; "
        "wrap and zero-start covered)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
