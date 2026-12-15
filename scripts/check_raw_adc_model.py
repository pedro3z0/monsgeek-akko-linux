#!/usr/bin/env python3
"""Cross-check the raw ADC ring copy against the firmware C.

Compiles scripts/raw_adc_harness.c (which includes raw_adc_core.h, the same
header handlers.c uses) and compares random rings for every ring index.

Usage: python scripts/check_raw_adc_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

SAMPLES = 8


def copy_ref(ring, cbc):
    return [ring[(cbc - i) & (SAMPLES - 1)] for i in range(SAMPLES)]


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(71)
    cases = []
    for cbc in range(SAMPLES):
        for _ in range(50):
            ring = [rnd.randrange(0, 4096) for _ in range(SAMPLES)]
            cases.append((cbc, ring))

    # cbc is masked to the ring size; an out-of-range value must behave like
    # its low three bits, not index out of bounds.
    cases.append((255, [rnd.randrange(0, 4096) for _ in range(SAMPLES)]))

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "raw_adc_harness.exe" if os.name == "nt" else "raw_adc_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "raw_adc_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        payload = "\n".join(
            f"{cbc} " + " ".join(map(str, ring)) for cbc, ring in cases
        )
        run = subprocess.run([exe], input=payload + "\n",
                             capture_output=True, text=True)
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [[int(v) for v in line.split()] for line in run.stdout.splitlines()]

    for i, (cbc, ring) in enumerate(cases):
        want = copy_ref(ring, cbc)
        if c_out[i] != want:
            print(f"FAIL case {i} cbc={cbc} ring={ring}: C={c_out[i]} Python={want}",
                  file=sys.stderr)
            return 1
        # Newest first, then the rest of the ring exactly once.
        assert c_out[i][0] == ring[cbc & (SAMPLES - 1)]
        assert c_out[i][-1] == ring[(cbc + 1) & (SAMPLES - 1)]
        assert sorted(c_out[i]) == sorted(ring)

    print(f"raw adc model check: OK ({len(cases)} rings, C and Python identical)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
