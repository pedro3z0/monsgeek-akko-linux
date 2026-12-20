#!/usr/bin/env python3
"""Cross-check the combined Turbo latch + WS2812 dim path against the firmware C.

Compiles scripts/turbo_led_harness.c (which includes turbo_core.h and
led_dim_core.h together) and replays a random operation stream through both,
covering the USB wake relatch and the blank-frame budget while the persistent
LED destination buffer is dimmed.

Usage: python scripts/check_turbo_led_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_led_dim_model import OFF, dim_buffer_ref, encode  # noqa: E402
from check_turbo_model import COPY, DIM, SKIP, Turbo, UsbRelatch  # noqa: E402

CHANNELS = 8
LEN = CHANNELS * 8


def make_src(seed):
    src = []
    for ch in range(CHANNELS):
        src += encode((seed * (ch + 1)) & 0xFF)
    return src


def fnv(buf):
    h = 2166136261
    for b in buf:
        h = ((h ^ b) * 16777619) & 0xFFFFFFFF
    return h


class TurboLed:
    def __init__(self):
        self.t = Turbo()
        self.u = UsbRelatch()
        self.dst = [OFF] * LEN

    def apply(self, mode):
        self.t.apply(mode)
        return f"A {self.t.mode} {self.t.latch} {self.t.wait}"

    def frame(self, usb, seed):
        src = make_src(seed)
        lit = 1 if any(b != OFF for b in src) else 0
        act = self.t.dma(usb, lit)
        if act in (COPY, DIM):
            self.dst = list(src)
        if act == DIM:
            self.dst = dim_buffer_ref(self.dst)
        return f"F {act} {self.t.latch} {self.t.wait} {fnv(self.dst)}"

    def usb_edge(self, active, mode):
        rel = self.u.step(active, mode)
        if rel:
            self.t.apply(mode)
        return f"U {rel} {self.t.mode} {self.t.latch} {self.t.wait}"

    def work(self):
        return f"W {self.t.work_allowed()}"


def search_latch_window(seed=3):
    """Is the shipped (latch=36, wait=150) Pareto-optimal for a lit-heavy animation?

    Metrics: LED work frames (lower better), lit frames actually dimmed (higher
    better), lit frames skipped after the freeze (lower better). If another
    configuration dominates the shipped one, the Turbo constants deserve a
    second look.
    """
    rnd = random.Random(seed)
    frames = []
    while len(frames) < 400:
        if rnd.random() < 0.7:
            frames += [1] * rnd.randint(1, 30)
        else:
            frames += [0] * rnd.randint(1, 10)
    frames = frames[:400]

    def score(latch, wait):
        t = Turbo()
        t.apply(2)
        t.latch, t.wait = latch, wait
        work = dimmed = skipped = 0
        for lit in frames:
            work += t.work_allowed()
            act = t.dma(1, lit)
            if lit and act == DIM:
                dimmed += 1
            if lit and act == SKIP:
                skipped += 1
        return work, dimmed, skipped

    ref = score(36, 150)
    for latch in range(4, 61, 4):
        for wait in (0, 16, 32, 64, 100, 150, 200):
            s = score(latch, wait)
            dominates = (s[0] <= ref[0] and s[1] >= ref[1] and s[2] <= ref[2]
                         and s != ref)
            assert not dominates, (latch, wait, s, ref)
    return ref


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(71)
    model = TurboLed()
    lines, expected = [], []
    for _ in range(4000):
        kind = rnd.randrange(4)
        if kind == 0:
            mode = rnd.choice([0, 1, 2, 3, 9])
            lines.append(f"A {mode}")
            expected.append(model.apply(mode))
        elif kind == 1:
            usb, seed = rnd.randrange(2), rnd.randrange(256)
            lines.append(f"F {usb} {seed}")
            expected.append(model.frame(usb, seed))
        elif kind == 2:
            active, mode = rnd.randrange(2), rnd.choice([0, 1, 2])
            lines.append(f"U {active} {mode}")
            expected.append(model.usb_edge(active, mode))
        else:
            lines.append("W")
            expected.append(model.work())

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "turbo_led_harness.exe" if os.name == "nt" else "turbo_led_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "turbo_led_harness.c")],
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

    # Explicit properties of the combined path.
    m = TurboLed()
    m.apply(2)
    assert (m.t.mode, m.t.latch, m.t.wait) == (2, 36, 150)
    for _ in range(150):
        assert m.frame(1, 0).startswith("F 0 ")     # blank frames stay COPY
    assert m.t.wait == 0 and m.t.latch == 36
    assert m.frame(1, 0).startswith("F 0 ") and m.t.latch == 35
    lit_line = m.frame(1, 1)
    assert lit_line.startswith("F 1 ") and m.t.latch == 34
    # The DIM frame's hash is the quarter-brightness transform of its source.
    src = make_src(1)
    assert lit_line.endswith(str(fnv(dim_buffer_ref(src))))
    # USB resume while Turbo is active re-latches the state.
    m.t.latch = 0
    m.u.prev = 0
    assert m.usb_edge(1, 2) == "U 1 2 36 150"
    assert m.usb_edge(1, 2) == "U 0 2 36 150"

    ref = search_latch_window()
    print(f"Turbo window search: OK (36/150 is Pareto-optimal: work={ref[0]}, "
          f"dimmed={ref[1]}, skipped-lit={ref[2]})")
    print(f"turbo+led model check: OK ({len(lines)} operations, C and Python identical)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
