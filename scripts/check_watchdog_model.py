#!/usr/bin/env python3
"""Cross-check the Python watchdog model against the firmware's C logic.

Compiles scripts/watchdog_harness.c (which includes watchdog_core.h, the same
header handlers.c uses), feeds both the same event stream, and compares every
release decision.

Usage: python scripts/check_watchdog_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from watchdog_sim import (  # noqa: E402
    RAW_PER_MM,
    REST_RAW,
    Watchdog,
    table_depth,
)


def events(seed):
    rnd = random.Random(seed)
    out = []
    segments = {}

    def segment(name, rows):
        start = len(out)
        out.extend(rows)
        segments[name] = (start, len(out))

    # Warm up the rest baseline while the key is up.
    segment("warmup", [(0, int(rnd.gauss(REST_RAW, 2)), 0) for _ in range(300)])
    # A finger resting on the key at 0.3 mm is "not pressed" but must not be
    # learned as the rest baseline.
    segment("resting_finger", [(0, REST_RAW + 150, 30) for _ in range(200)])
    # A real 0.15 mm hold: the stock table zeroes it to 0.
    segment("shallow", [
        (1, REST_RAW + int(0.15 * RAW_PER_MM) + rnd.randint(-2, 2), table_depth(15))
        for _ in range(100)
    ])
    # A normal 0.80 mm press.
    segment("real", [(1, REST_RAW + int(0.80 * RAW_PER_MM), 80) for _ in range(100)])
    # A genuinely stuck key: pressed bit set but the raw value is at rest.
    segment("stuck", [(1, REST_RAW + rnd.randint(-2, 2), 0) for _ in range(50)])
    # A transient dip back to 0.15 mm, then a real press again.
    segment("dip", [(1, REST_RAW + int(0.15 * RAW_PER_MM), 0) for _ in range(20)])
    segment("repress", [(1, REST_RAW + int(0.80 * RAW_PER_MM), 80) for _ in range(20)])

    # A light 0.15 mm hover while the key is up: the table still reads 0, but
    # this must not be adopted as the rest baseline (it would hide a real hold).
    segment("hover", [(0, REST_RAW + int(0.15 * RAW_PER_MM), 0) for _ in range(500)])
    segment("shallow_after_hover", [
        (1, REST_RAW + int(0.15 * RAW_PER_MM), table_depth(15)) for _ in range(100)
    ])
    # The rest baseline drifts while the key is up, then a shallow press is
    # measured against the new baseline (a fixed threshold would fail here).
    # The sustained shift is long enough for the guarded upward learning to
    # adopt it.
    drifted = REST_RAW + 50
    segment("drift", [(0, REST_RAW + min(i // 4, 50), 0) for i in range(5000)])
    segment("shallow_after_drift", [
        (1, drifted + int(0.15 * RAW_PER_MM), table_depth(15)) for _ in range(100)
    ])
    # Back to rest, then a second stuck-key episode.
    segment("rest_after_drift", [(0, drifted, 0) for _ in range(100)])
    segment("stuck_after_drift", [(1, drifted, 0) for _ in range(50)])
    return out, segments


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0
    seeds = list(range(1, 21))
    total = 0
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "watchdog_harness.exe" if os.name == "nt" else "watchdog_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe, os.path.join(HERE, "watchdog_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1

        for seed in seeds:
            ev, seg = events(seed)
            total += len(ev)
            run = subprocess.run(
                [exe],
                input="\n".join(f"{p} {raw} {d}" for p, raw, d in ev) + "\n",
                capture_output=True, text=True,
            )
            if run.returncode != 0:
                print("FAIL: harness exited", run.returncode, file=sys.stderr)
                return 1
            c_out = [int(v) for v in run.stdout.split()]

            model = Watchdog()
            py_out = [model.step(p, d, raw) for p, raw, d in ev]

            if c_out != py_out:
                i = next(i for i, (c, p) in enumerate(zip(c_out, py_out)) if c != p)
                print(f"FAIL seed {seed} event {i}: {ev[i]} C={c_out[i]} Python={py_out[i]}",
                      file=sys.stderr)
                return 1

            def section(name, out=py_out, ranges=seg):
                a, b = ranges[name]
                return out[a:b]

            assert not any(section("shallow")), "a 0.15 mm hold must not be released"
            assert not any(section("real")), "a real press must not be released"
            stuck = section("stuck")
            assert 1 in stuck and stuck.index(1) == 7, "stuck key releases after 8 scans"
            assert not any(section("dip")), "a shallow dip after release must be kept"
            assert not any(section("shallow_after_hover")), \
                "a 0.15 mm hover must not poison the rest baseline"
            assert not any(section("shallow_after_drift")), "baseline drift must not cause a release"
            stuck2 = section("stuck_after_drift")
            assert 1 in stuck2 and stuck2.index(1) == 7, "stuck key releases after drift"

    print(
        f"watchdog model check: OK ({len(seeds)} random scenarios, {total} events, "
        "C and Python identical; shallow holds kept across baseline drift, "
        "real presses kept, stuck keys released)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
