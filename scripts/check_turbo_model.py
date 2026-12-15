#!/usr/bin/env python3
"""Cross-check the Turbo LED latch state machine against the firmware C.

Compiles scripts/turbo_harness.c (which includes turbo_core.h, the same header
handlers.c uses) and replays a random operation stream through both.

Usage: python scripts/check_turbo_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

COPY, DIM, SKIP = 0, 1, 2


class Turbo:
    def __init__(self):
        self.mode = 0
        self.latch = 0
        self.wait = 0

    def apply(self, mode):
        self.mode = mode if mode <= 2 else 2
        if self.mode == 1:
            self.latch, self.wait = 24, 0
        elif self.mode == 2:
            self.latch, self.wait = 36, 150
        else:
            self.latch, self.wait = 0, 0

    def dma(self, usb, lit):
        if self.mode == 0 or not usb:
            return COPY
        if self.latch == 0:
            return SKIP
        if self.mode == 2:
            if not lit and self.wait > 0:
                self.wait -= 1
                return COPY
            self.latch -= 1
            return DIM if lit else COPY
        self.latch -= 1
        return COPY

    def work_allowed(self):
        return 0 if (self.mode != 0 and self.latch == 0) else 1

    def indicator_allowed(self):
        return 1 if self.mode == 0 else 0


class UsbRelatch:
    def __init__(self):
        self.prev = 0

    def step(self, active, mode):
        relatch = 1 if (self.prev == 0 and active and mode) else 0
        self.prev = active
        return relatch


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(83)
    model = Turbo()
    usb_edge = UsbRelatch()
    lines = []
    expected = []
    for _ in range(4000):
        kind = rnd.randrange(5)
        if kind == 0:
            mode = rnd.choice([0, 1, 2, 3, 9])
            lines.append(f"A {mode}")
            model.apply(mode)
            expected.append(f"{model.mode} {model.latch} {model.wait}")
        elif kind == 1:
            usb = rnd.randrange(2)
            lit = rnd.randrange(2)
            lines.append(f"D {usb} {lit}")
            act = model.dma(usb, lit)
            expected.append(f"{act} {model.latch} {model.wait}")
        elif kind == 2:
            lines.append("W")
            expected.append(str(model.work_allowed()))
        elif kind == 3:
            lines.append("I")
            expected.append(str(model.indicator_allowed()))
        else:
            active = rnd.randrange(2)
            mode = rnd.choice([0, 1, 2])
            lines.append(f"U {active} {mode}")
            expected.append(str(usb_edge.step(active, mode)))

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "turbo_harness.exe" if os.name == "nt" else "turbo_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "turbo_harness.c")],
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
    if len(c_out) != len(expected):
        print(f"FAIL length C={len(c_out)} Python={len(expected)}", file=sys.stderr)
        return 1

    # Explicit state-machine properties.
    t = Turbo()
    t.apply(1)
    assert (t.mode, t.latch, t.wait) == (1, 24, 0)
    t.apply(2)
    assert (t.mode, t.latch, t.wait) == (2, 36, 150)
    t.apply(9)
    assert t.mode == 2
    t.apply(2)
    for _ in range(150):
        assert t.dma(1, 0) == COPY
    assert t.wait == 0 and t.latch == 36
    assert t.dma(1, 0) == COPY and t.latch == 35
    assert t.dma(1, 1) == DIM and t.latch == 34
    t.latch = 0
    assert t.dma(1, 1) == SKIP
    assert t.dma(0, 1) == COPY
    assert t.work_allowed() == 0
    assert t.indicator_allowed() == 0
    t.apply(0)
    assert t.work_allowed() == 1 and t.indicator_allowed() == 1

    u = UsbRelatch()
    assert u.step(0, 2) == 0
    assert u.step(1, 2) == 1          # resume while Turbo active
    assert u.step(1, 2) == 0          # only the rising edge
    assert u.step(0, 2) == 0
    assert u.step(1, 0) == 0          # no Turbo, no relatch
    assert u.step(0, 0) == 0
    assert u.step(1, 2) == 1

    print(f"turbo model check: OK ({len(lines)} operations, C and Python identical)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
