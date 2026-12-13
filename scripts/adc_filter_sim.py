#!/usr/bin/env python3
"""Synthetic comparison of the FUN60 Pro ADC depth filter variants.

No hardware needed. The matrix scan hands each key one raw ADC sample per
column sweep, so the filter in `firmwares/2304-v309/patch/handlers.c`
(`handle_adc_filter`) is a pure function of that sample stream. This script
feeds it ramps (press speeds) and noisy holds, and reports:

  depth@80  - true raw depth when the filtered value first reaches 80 counts
              (0.80 mm). The actuation point should not depend on press speed,
              so the spread between a fast slam (n=20) and a slow press
              (n=200) is the consistency metric.
  xings     - threshold crossings for a key held one count below actuation
              with Gaussian noise. Fewer means less chatter.
  spike     - output jump from one 350-count ADC spike, and the samples it
              takes to settle back.

Usage: python scripts/adc_filter_sim.py
"""
import math
import random

RND = random.Random(1234)


def trimmed_mid(hist):
    """4 newest samples, drop min/max, average the middle two (as in C)."""
    s = hist[-4:]
    if len(s) < 4:
        return sum(s) // max(1, len(s))
    return (sum(s) - min(s) - max(s) + 1) >> 1


def mk_filter(rest_shift=2, rest_band=4):
    """Adaptive EMA on the trimmed mean.

    rest_shift 2 = 1/4 (current firmware), 3 = 1/8, 4 = 1/16.
    rest_band is the |diff| at or below which the rest tier applies.
    """
    def f(hist, prev):
        mid = trimmed_mid(hist)
        if prev == 0:
            return mid
        diff = abs(mid - prev)
        if diff <= rest_band:
            if rest_shift == 2:
                return (mid + 3 * prev + 2) >> 2
            if rest_shift == 3:
                return (mid + 7 * prev + 4) >> 3
            return (mid + 15 * prev + 8) >> 4
        if diff <= 12:
            return (mid + prev + 1) >> 1
        if diff <= 32:
            return (3 * mid + prev + 2) >> 2
        return mid
    return f


def run(f, raw):
    hist, prev, out = [], 0, []
    for x in raw:
        hist.append(x)
        prev = f(hist, prev)
        out.append(prev)
    return out


def ramp(n, peak=300):
    return [int(round(peak * i / (n - 1))) for i in range(n)]


def depth_at_cross(f, n):
    raw = ramp(n)
    out = run(f, raw)
    i = next(i for i, v in enumerate(out) if v >= 80)
    return raw[i]


def crossings(f, sigma):
    raw = [max(0, int(round(RND.gauss(79, sigma)))) for _ in range(6000)]
    out = run(f, raw)
    return sum(1 for i in range(1, len(out)) if out[i - 1] < 80 <= out[i])


def spike(f):
    raw = [50] * 20 + [400] + [50] * 80
    out = run(f, raw)
    peak = max(out[20:30]) - 50
    rec = next((i for i in range(21, len(out)) if abs(out[i] - 50) <= 1), None)
    return peak, rec - 21 if rec is not None else None


def main():
    variants = {
        "1/4 rest (current)": mk_filter(2),
        "1/8 rest": mk_filter(3),
        "1/16 rest": mk_filter(4),
        "1/8 rest, band 6": mk_filter(3, 6),
    }
    print("depth@80 is the true raw depth at the 0.80 mm crossing "
          "(lower is earlier); spread = fast - slow.\n")
    print(f"{'variant':20} {'slow':>5} {'mid':>5} {'fast':>5} {'spread':>6} "
          f"{'xings s1':>8} {'s2':>4} {'s3':>4} {'spike':>5} {'recov':>5}")
    for name, f in variants.items():
        slow, mid, fast = depth_at_cross(f, 200), depth_at_cross(f, 50), depth_at_cross(f, 20)
        x1, x2, x3 = crossings(f, 1), crossings(f, 2), crossings(f, 3)
        sp, rec = spike(f)
        print(f"{name:20} {slow:>5} {mid:>5} {fast:>5} {fast - slow:>6} "
              f"{x1:>8} {x2:>4} {x3:>4} {sp:>5} {rec!s:>5}")


if __name__ == "__main__":
    main()
