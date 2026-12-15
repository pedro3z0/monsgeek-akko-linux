#!/usr/bin/env python3
"""Cross-check the RT hysteresis band model against the firmware C.

Compiles scripts/rt_harness.c (which includes rt_core.h, the same header
handlers.c uses) and compares its output with a Python transcription over
random edge cases.

Usage: python scripts/check_rt_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

RT_HYST_MIN = 5
RT_HYST_MAX = 50
RT_HYST_DEFAULT = 20
RT_REST_COUNTS = 10

RT_STEP_NONE = 0
RT_STEP_ARM = 1
RT_STEP_DISARM = 2
RT_STEP_RELEASE = 3


def std_rt_hysteresis(act, rel, rtl):
    h = rtl
    if h == 0:
        h = (act - rel) if (rel > 0 and rel < act) else RT_HYST_DEFAULT
    h = max(h, RT_HYST_MIN)
    h = min(h, RT_HYST_MAX)
    if act > 1 and h >= act:
        h = act - 1
    if act > 2 and h > act // 2:
        h = act // 2
    return h


def cases(n=10000, seed=5):
    rnd = random.Random(seed)
    out = []
    # Edge grid plus random values, including nonsense zeros and huge inputs.
    for act in (0, 1, 2, 3, 4, 5, 10, 40, 80, 120, 400, 65535):
        for rel in (0, 1, act // 2 if act else 0, act, 400):
            for rtl in (0, 1, 5, 20, 50, 51, 400):
                out.append((act, rel, min(rtl, 65535)))
    for _ in range(n):
        out.append((
            rnd.choice([rnd.randint(0, 500), rnd.randint(0, 5)]),
            rnd.randint(0, 500),
            rnd.randint(0, 80),
        ))
    return out


def rt_state_step(state, act, rel, rtl, d):
    """Python mirror of rt_state_step in rt_core.h -> (state, action)."""
    if d <= RT_REST_COUNTS:
        return 0, RT_STEP_NONE
    if state == 0:
        if d >= act:
            return 1, RT_STEP_ARM
        return state, RT_STEP_NONE
    if state == 2:
        h = std_rt_hysteresis(act, rel, rtl)
        floor = act - h if act > h else 1
        if d <= floor:
            return state, RT_STEP_DISARM
        if d >= act:
            return 1, RT_STEP_ARM
        return state, RT_STEP_NONE
    if d < act:
        h = std_rt_hysteresis(act, rel, rtl)
        floor = act - h if act > h else 1
        if d <= floor:
            return 2, RT_STEP_RELEASE
    return state, RT_STEP_NONE


def state_cases(n_seq=200, length=300, seed=9):
    """Random depth walks around rest, the band and actuation."""
    rnd = random.Random(seed)
    lines = []
    bounds = []
    for _ in range(n_seq):
        act = rnd.randint(2, 200)
        rel = rnd.randint(0, act + 20)
        rtl = rnd.choice([0, rnd.randint(0, 60)])
        depth = 0
        start = len(lines)
        # A few rest samples reset the state between sequences.
        lines += [(act, rel, rtl, 0)] * 3
        for i in range(length):
            if i % 60 < 20:
                depth = rnd.randint(0, 5)                       # at rest
            elif i % 60 < 40:
                depth = max(0, act + rnd.randint(-20, 20))      # around act
            else:
                depth = max(0, min(400, depth + rnd.choice(
                    [-30, -10, -2, 0, 2, 10, 30, rnd.randint(-5, 5)])))
            lines.append((act, rel, rtl, depth))
        bounds.append((start, len(lines)))
    return lines, bounds


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0
    data = cases()

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "rt_harness.exe" if os.name == "nt" else "rt_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe, os.path.join(os.path.dirname(__file__), "rt_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe],
            input="\n".join(f"{a} {r} {s}" for a, r, s in data) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [int(v) for v in run.stdout.split()]

    py_out = [std_rt_hysteresis(*c) for c in data]
    for i, (case, c, p) in enumerate(zip(data, c_out, py_out)):
        if c != p:
            print(f"FAIL case {i} {case}: C={c} Python={p}", file=sys.stderr)
            return 1
        # Invariants the clamp chain is supposed to guarantee.
        act = case[0]
        if act > 2:
            assert c <= act // 2, (case, c)
        if act > 1:
            assert c < act, (case, c)
        assert c <= RT_HYST_MAX, (case, c)

    # ── State machine ─────────────────────────────────────────────────────
    seq, bounds = state_cases()
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "rt_state_harness.exe" if os.name == "nt" else "rt_state_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "rt_state_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: state harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe],
            input="\n".join(f"{a} {r} {s} {d}" for a, r, s, d in seq) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: state harness exited", run.returncode, file=sys.stderr)
            return 1
        c_state = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]

    py_state = []
    st = 0
    for a, r, s, d in seq:
        st, action = rt_state_step(st, a, r, s, d)
        py_state.append((st, action))

    for i, (case, c, p) in enumerate(zip(seq, c_state, py_state)):
        if c != p:
            print(f"FAIL state {i} {case}: C={c} Python={p}", file=sys.stderr)
            return 1
        act, depth, action = case[0], case[3], p[1]
        # A key can only be (re)armed at or past actuation.
        if action == RT_STEP_ARM:
            assert depth >= act, (case, p)

    print(
        f"rt checks: OK (band {len(data)} cases; state {len(seq)} samples over "
        f"{len(bounds)} sequences, C and Python identical)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
