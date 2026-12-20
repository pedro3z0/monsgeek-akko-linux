#!/usr/bin/env python3
"""Cross-check the post-scan suppression predicate against the firmware C.

Compiles scripts/post_gate_harness.c (which includes post_gate_core.h, the same
header handlers.c uses) and compares it with a Python model over random event
sequences, asserting the repeat/debounce safety invariants.

Usage: python scripts/check_post_gate_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

HOLD = 43_200_000  # 200 ms at 216 MHz


def step(st, enabled, now, pressed, hold):
    """Mirror of post_gate_suppress -> (suppress, state)."""
    if pressed != 0 or pressed != st["last_pressed"]:
        st["last_activity"] = now
        st["last_pressed"] = pressed
    if not enabled or pressed != 0 or st["suppressed_last"]:
        st["suppressed_last"] = 0
        return 0, st
    elapsed = ((now - st["last_activity"]) & 0xFFFFFFFF)
    if elapsed >= 0x80000000:          # int32_t negative: backwards jump
        st["last_activity"] = now
        elapsed = 0
    if elapsed >= hold:
        st["suppressed_last"] = 1
        return 1, st
    return 0, st


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(47)
    cases = []
    now = rnd.randrange(1 << 32)
    for _ in range(4000):
        now = (now + rnd.choice([0, 1, 1000, 216_000, 10_800_000, 43_200_000,
                                 50_000_000])) & 0xFFFFFFFF
        enabled = rnd.randrange(2)
        # Mostly idle, with bursts of held keys and changes.
        # The wire field is a 32-bit summary of the 14-byte bitmap.
        pressed = rnd.choice([0, 0, 0, 1 << rnd.randrange(32), rnd.getrandbits(32)])
        hold = rnd.choice([HOLD, HOLD, 1000, 0xFFFFFFFF])
        cases.append((enabled, now, pressed, hold))

    lines = "\n".join(" ".join(map(str, c)) for c in cases) + "\n"
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "post_gate_harness.exe" if os.name == "nt" else "post_gate_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "post_gate_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run([exe], input=lines, capture_output=True, text=True)
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]

    st = {"last_activity": 0, "last_pressed": 0, "suppressed_last": 0}
    prev_sup = 0
    for i, case in enumerate(cases):
        sup, st = step(st, *case)
        py = (sup, st["last_activity"], st["last_pressed"], st["suppressed_last"])
        if c_out[i] != py:
            print(f"FAIL case {i} {case}: C={c_out[i]} Python={py}", file=sys.stderr)
            return 1
        enabled, now, pressed, hold = case
        # Safety invariants: a held key is never suppressed, suppression only
        # happens when enabled and after the hold window, and never twice in a
        # row (the forced run bounds any pending work to one extra tick).
        if pressed != 0:
            assert sup == 0, (case,)
        if sup:
            assert enabled and pressed == 0, (case,)
            assert prev_sup == 0, ("two consecutive suppressions", case)
            assert ((now - py[1]) & 0xFFFFFFFF) >= hold, (case, py)
        prev_sup = sup

    # Deterministic properties.
    st = {"last_activity": 0, "last_pressed": 0, "suppressed_last": 0}
    assert step(st, 0, 1000, 0, HOLD)[0] == 0          # disabled
    assert step(st, 1, 1000, 1, HOLD)[0] == 0          # held
    t_rel = 5000
    assert step(st, 1, t_rel, 0, HOLD)[0] == 0         # release starts the window
    assert step(st, 1, t_rel + HOLD - 1, 0, HOLD)[0] == 0  # just before it
    assert step(st, 1, t_rel + HOLD, 0, HOLD)[0] == 1     # window elapsed
    assert step(st, 1, t_rel + HOLD, 0, HOLD)[0] == 0     # never twice in a row
    assert step(st, 1, t_rel + HOLD, 0, HOLD)[0] == 1     # alternates
    assert step(st, 1, t_rel + HOLD, 1, HOLD)[0] == 0     # press re-opens it
    print(f"post gate model check: OK ({len(cases)} events, C and Python identical; "
          "held/recent keys never suppressed)")


if __name__ == "__main__":
    sys.exit(main())
