#!/usr/bin/env python3
"""Cross-check the Python ADC model against the firmware's C filter math.

Compiles scripts/adc_filter_harness.c (which includes the exact
adc_filter_core.h used by handlers.c), feeds it a deterministic synthetic
stream, and compares every output with scripts/adc_filter_sim.py.

Usage: python scripts/check_adc_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from adc_filter_sim import AdcFilter  # noqa: E402


def synthetic_stream(n=4000, seed=7):
    rnd = random.Random(seed)
    out = []
    while len(out) < n:
        out += [max(0, int(rnd.gauss(40, 2))) for _ in range(120)]          # rest
        out += [int(40 + (260 * i / 29)) for i in range(30)]                 # press
        out += [max(0, int(rnd.gauss(300, 2))) for _ in range(120)]          # hold
        out += [400] + [max(0, int(rnd.gauss(300, 3))) for _ in range(30)]   # spike
        out += [int(300 - (260 * i / 39)) for i in range(40)]                # release
    return out[:n]


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0
    seeds = list(range(1, 21))
    total = 0
    configs = 0
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "adc_filter_harness.exe" if os.name == "nt" else "adc_filter_harness")
        src = os.path.join(HERE, "adc_filter_harness.c")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe, src],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1

        # Variant 0 is the legacy filter; variant 1 is the tuned default that
        # the runtime switch (vendor 0xA7) selects.
        variants = [
            (0, dict(fast_window_threshold=60, fast_window_len=2,
                     fast_guard="monotonic")),
            (1, dict(fast_window_threshold=60, fast_window_len=2,
                     fast_guard="monotonic", fast_threshold=8, deadband=2,
                     hybrid_switch=40)),
        ]
        for seed in seeds:
            stream = synthetic_stream(2500, seed)
            for variant, params in variants:
                run = subprocess.run(
                    [exe, str(variant)],
                    input="\n".join(str(v) for v in stream) + "\n",
                    capture_output=True, text=True,
                )
                if run.returncode != 0:
                    print("FAIL: harness exited", run.returncode, file=sys.stderr)
                    return 1
                c_out = [int(v) for v in run.stdout.split()]

                model = AdcFilter(**params)
                py_out = [model.step(v) for v in stream]

                if len(c_out) != len(py_out):
                    print(
                        f"FAIL seed {seed} variant {variant}: length C={len(c_out)} "
                        f"Python={len(py_out)}",
                        file=sys.stderr,
                    )
                    return 1
                for i, (raw, c, p) in enumerate(zip(stream, c_out, py_out)):
                    if c != p:
                        print(
                            f"FAIL seed {seed} variant {variant} sample {i}: "
                            f"raw={raw} C={c} Python={p}",
                            file=sys.stderr,
                        )
                        return 1
                configs += 1
                total += len(stream)

    print(
        f"adc model check: OK ({configs} streams, {total} samples, "
        "C and Python identical)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
