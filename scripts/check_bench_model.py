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
HIST_BUCKETS = 16
HIST_SHIFT = 7


def hist_bucket(cycles):
    """Mirror of bench_hist_bucket: floor(log2(cycles)) - 7, clamped to 15."""
    b = 0
    v = cycles >> HIST_SHIFT
    while v and b + 1 < HIST_BUCKETS:
        v >>= 1
        b += 1
    return b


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
        self.hist = [0] * HIST_BUCKETS

    def sample(self, now):
        if self.started:
            loop = (now - self.last_start) & U32
            self.last = loop
            self.min = min(self.min, loop)
            self.max = max(self.max, loop)
            if self.acc > U32 - loop:
                # Mirror the firmware's overflow guard: keep the average.
                self.acc >>= 1
                self.samples >>= 1
            self.acc = (self.acc + loop) & U32
            self.samples += 1
            self.hist[hist_bucket(loop)] += 1
        self.last_start = now
        self.started = True
        return (self.last, self.min, self.max, self.acc, self.samples, *self.hist)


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

    # Deterministic accumulator-overflow sequence (a huge interval followed by
    # more samples), replayed by both implementations.
    lines.append("R")
    expected.append("R")
    overflow = Bench()
    for now in (0, 0xFFFFFFF0, 0xFFFFFFEF, 0x1000, 0x2000):
        lines.append(str(now))
        expected.append(" ".join(str(v) for v in overflow.sample(now)))
    assert overflow.samples < 5, "the overflow guard must have halved the count"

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
    assert sum(b.hist) == b.samples, "every interval lands in exactly one bucket"
    b.reset()
    assert sum(b.hist) == 0, "reset clears the histogram"
    b.sample(0)
    assert b.sample(100)[0] == 100, "a zero counter value must not drop the next interval"

    # Bucket boundaries (upper bucket of each power of two).
    for cycles, bucket in [
        (0, 0), (127, 0), (128, 1), (255, 1), (256, 2),
        (2**21 - 1, 14), (2**21, 15), (U32, 15),
    ]:
        assert hist_bucket(cycles) == bucket, (cycles, hist_bucket(cycles))
    print(
        f"bench model check: OK ({len(lines)} operations, C and Python identical; "
        "wrap, zero-start and the 16-bucket log2 histogram covered)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
