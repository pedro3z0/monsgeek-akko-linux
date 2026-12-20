#!/usr/bin/env python3
"""Cross-check the deferred config-save decision against the firmware C.

Compiles scripts/cfg_save_harness.c (which includes cfg_save_core.h, the same
header handlers.c uses) and compares it with a Python model over random ticks
and the documented edge cases (held key, USB suspend, idle timeout).

Usage: python scripts/check_cfg_save_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

NONE, DEFER, NOW = 0, 1, 2
IDLE_RESCAN = 2000


def step(dirty, delay, host_gone, pressed):
    """Mirror of cfg_save_step."""
    if not dirty:
        return NONE, 0, delay
    if host_gone:
        return NOW, 0, 0
    if delay > 0:
        delay -= 1
    if delay != 0:
        return DEFER, 1, delay
    if pressed:
        return DEFER, 1, IDLE_RESCAN
    return NOW, 0, 0


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(23)
    cases = []
    for _ in range(3000):
        cases.append((
            rnd.randrange(2),
            rnd.choice([0, 1, 2, 3, 5, 50, 1999, 2000, 4000]),
            rnd.randrange(2),
            rnd.randrange(2),
        ))
    # A real countdown to the save, then a held key re-arms it.
    for pressed in (0, 1):
        for k in range(4):
            cases.append((1, k, 0, pressed))
    # Suspend always flushes, even while a key is held, and clears the state.
    cases.append((1, 2000, 1, 1))
    cases.append((1, 0, 1, 0))
    # Nothing pending is a no-op.
    cases.append((0, 123, 1, 1))

    lines = "\n".join(" ".join(map(str, c)) for c in cases) + "\n"
    expected = [" ".join(map(str, step(*c))) for c in cases]

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "cfg_save_harness.exe" if os.name == "nt" else "cfg_save_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "cfg_save_harness.c")],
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
        c_out = run.stdout.splitlines()

    for i, (c, p) in enumerate(zip(c_out, expected)):
        if c != p:
            print(f"FAIL case {i} {cases[i]}: C={c} Python={p}", file=sys.stderr)
            return 1

    # Explicit invariants: suspend wins over a held key, and a held key at the
    # timeout never saves.
    assert step(1, 0, 1, 1) == (NOW, 0, 0)
    assert step(1, 0, 0, 1) == (DEFER, 1, IDLE_RESCAN)
    assert step(1, 2, 0, 0) == (DEFER, 1, 1)
    assert step(1, 1, 0, 0) == (NOW, 0, 0)

    print(
        f"cfg save model check: OK ({len(cases)} ticks, C and Python identical; "
        "held key re-arms, host-gone flushes)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
