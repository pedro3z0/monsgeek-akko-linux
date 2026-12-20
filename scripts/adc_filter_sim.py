#!/usr/bin/env python3
"""Synthetic model of the FUN60 Pro ADC depth filter.

No hardware needed. The matrix scan hands each key one raw ADC sample per
column sweep, so `handle_adc_filter` in
`firmwares/2304-v309/patch/handlers.c` is a pure function of that sample
stream. This script mirrors the shipped C step by step:

  4-sample trimmed mean (drop min/max, average the middle two)
  -> accumulated-movement velocity (decay on no movement, reset on reversal)
  -> 3-tier adaptive EMA (1/4 rest, 1/2 moderate, 3/4 fast), or a guarded
     two-newest-sample window on sustained movement
  -> +/-1 output deadband

Metrics:
  depth@80  true raw depth when the output first reaches 80 counts (0.80 mm).
            Actuation should not depend on press speed, so spread = fast - slow.
  xings     threshold crossings for a key held one count below actuation with
            Gaussian noise (chatter).
  spike     output jump from one 350-count ADC spike and samples to settle.
  step      samples to reach 80 after a 0 -> 300 step (latency).
  jitter    output std after settling on a noisy 150-count hold.
  t_err     mean |reported - true| over a noisy press/hold/release profile;
            t_max is its worst sample and t_rel the mean over the release leg.
            Unlike jitter, a deadband cannot game this by quantising output.

Usage: python scripts/adc_filter_sim.py
"""
import math
import random
import sys


def aggregate(hist, agg="trim4"):
    """Noise-rejecting average of the newest samples.

    trim4 is what the firmware ships (4 newest, drop min/max, average the
    middle two). med3/mean3 use only three samples, trading some noise
    rejection for lower lag.
    """
    if agg == "med3":
        s = sorted(hist[-3:])
        return s[1] if len(s) == 3 else sum(s) // max(1, len(s))
    if agg == "mean3":
        s = hist[-3:]
        return (sum(s) + len(s) // 2) // max(1, len(s))
    s = hist[-4:]
    if len(s) < 4:
        return sum(s) // max(1, len(s))
    return (sum(s) - min(s) - max(s) + 1) >> 1


def trimmed_mid(hist):
    """Backwards-compatible name for the shipped 4-sample trimmed mean."""
    return aggregate(hist, "trim4")


class AdcFilter:
    """Faithful model of handle_adc_filter for one key."""

    def __init__(
        self,
        rest_shift=2,
        fast_threshold=5,
        mid_threshold=12,
        clamp=120,
        decay_shift=2,
        deadband=1,
        agg="trim4",
        snap_threshold=None,
        fast_window_threshold=None,
        fast_window_len=1,
        fast_guard=None,
        fast_guard_delta=8,
        hybrid_switch=None,
    ):
        self.rest_shift = rest_shift
        self.fast_threshold = fast_threshold
        self.mid_threshold = mid_threshold
        self.clamp = clamp
        self.decay_shift = decay_shift
        self.deadband = deadband
        self.agg = agg
        self.snap_threshold = snap_threshold
        self.fast_window_threshold = fast_window_threshold
        self.fast_window_len = fast_window_len
        self.fast_guard = fast_guard
        self.fast_guard_delta = fast_guard_delta
        self.hybrid_switch = hybrid_switch
        # The firmware ring starts zeroed; matching that makes the first
        # samples comparable with the C harness.
        self.hist = [0, 0, 0, 0]
        self.prev = 0
        self.vel = 0
        self.last_out = 0

    def _rest_ema(self, mid):
        p = self.prev
        if self.rest_shift == 2:
            return (mid + 3 * p + 2) >> 2
        if self.rest_shift == 3:
            return (mid + 7 * p + 4) >> 3
        return (mid + 15 * p + 8) >> 4

    def step(self, sample):
        self.hist.append(sample)
        agg = self.agg
        if self.hybrid_switch is not None and abs(self.vel) > self.hybrid_switch:
            agg = "med3"
        mid = aggregate(self.hist, agg)

        if self.prev == 0:
            out = mid
        else:
            delta = mid - self.prev
            if delta == 0:
                self.vel -= self.vel >> self.decay_shift
            elif self.vel == 0 or (delta > 0) == (self.vel > 0):
                self.vel += delta
            else:
                self.vel = delta
            self.vel = max(-self.clamp, min(self.clamp, self.vel))
            speed = abs(self.vel)
            use_fast = (self.fast_window_threshold is not None
                        and speed > self.fast_window_threshold)
            if use_fast and self.fast_guard == "monotonic" and len(self.hist) >= 2:
                pair = int(self.hist[-1]) - int(self.hist[-2])
                direction = 1 if self.vel > 0 else -1
                use_fast = pair * direction >= 0
            elif use_fast and self.fast_guard == "delta" and len(self.hist) >= 2:
                use_fast = (abs(int(self.hist[-1]) - int(self.hist[-2]))
                            >= self.fast_guard_delta)
            if use_fast:
                recent = self.hist[-self.fast_window_len:]
                # Round like the C: (sum + len/2) / len.
                out = (sum(recent) + len(recent) // 2) // len(recent)
            elif self.snap_threshold is not None and speed > self.snap_threshold:
                out = mid
            elif speed <= self.fast_threshold:
                out = self._rest_ema(mid)
            elif speed <= self.mid_threshold:
                out = (mid + self.prev + 1) >> 1
            else:
                out = (3 * mid + self.prev + 2) >> 2

        # +/-deadband on the reported value (prev keeps the true estimate).
        report = out
        if self.deadband:
            if out + self.deadband < self.last_out or out > self.last_out + self.deadband:
                self.last_out = out
            else:
                report = self.last_out
        else:
            self.last_out = out

        self.prev = out
        return report


def run(factory, raw):
    f = factory()
    return [f.step(x) for x in raw]


def ramp(n, peak=300):
    return [int(round(peak * i / (n - 1))) for i in range(n)]


def depth_at_cross(factory, n):
    raw = ramp(n)
    out = run(factory, raw)
    i = next(i for i, v in enumerate(out) if v >= 80)
    return raw[i]


def crossings(factory, sigma, seed=1234):
    rnd = random.Random(seed)
    raw = [max(0, int(round(rnd.gauss(79, sigma)))) for _ in range(6000)]
    out = run(factory, raw)
    return sum(1 for i in range(1, len(out)) if out[i - 1] < 80 <= out[i])


def spike(factory):
    raw = [50] * 20 + [400] + [50] * 80
    out = run(factory, raw)
    peak = max(out[20:30]) - 50
    rec = next((i for i in range(21, len(out)) if abs(out[i] - 50) <= 1), None)
    return peak, rec - 21 if rec is not None else None


def step_latency(factory):
    raw = [0] * 10 + [300] * 60
    out = run(factory, raw)
    return next((i - 10 for i in range(10, len(out)) if out[i] >= 80), None)


def jitter(factory, sigma=2, seed=1234):
    rnd = random.Random(seed)
    raw = [150] * 20 + [max(0, int(round(rnd.gauss(150, sigma)))) for _ in range(2000)]
    out = run(factory, raw)[20:]
    mean = sum(out) / len(out)
    return math.sqrt(sum((v - mean) ** 2 for v in out) / len(out))


def press_profile():
    """A real press-hold-release shape in raw ADC counts (deeper = smaller)."""
    seq = [2160] * 60
    seq += [int(2160 - (2160 - 1300) * i / 59) for i in range(60)]   # press
    seq += [1300] * 120                                             # hold
    seq += [int(1300 + (2160 - 1300) * i / 59) for i in range(60)]   # release
    seq += [2160] * 60
    return seq


def tracking_error(factory, sigma=2, seed=5):
    """Mean/max |reported - true| against the clean profile under noise.

    This is the accuracy metric a deadband cannot game: unlike output std, it
    penalises a report that lags or is biased away from the true depth.
    """
    clean = press_profile()
    rnd = random.Random(seed)
    raw = [max(0, int(round(v + rnd.gauss(0, sigma)))) for v in clean]
    out = run(factory, raw)
    errs = [abs(o - c) for o, c in zip(out[20:], clean[20:])]
    release = errs[240 - 20:300 - 20]
    return (sum(errs) / len(errs),
            max(errs),
            sum(release) / len(release))


def main():
    variants = {
        "current (1/4)": lambda: AdcFilter(),
        "1/8 rest": lambda: AdcFilter(rest_shift=3),
        "1/16 rest": lambda: AdcFilter(rest_shift=4),
        "fast@3": lambda: AdcFilter(fast_threshold=3),
        "fast@8": lambda: AdcFilter(fast_threshold=8),
        "clamp 60": lambda: AdcFilter(clamp=60),
        "clamp 240": lambda: AdcFilter(clamp=240),
        "decay 1/8": lambda: AdcFilter(decay_shift=3),
        "no deadband": lambda: AdcFilter(deadband=0),
        "deadband 2": lambda: AdcFilter(deadband=2),
        "snap@30": lambda: AdcFilter(snap_threshold=30),
        "snap@60": lambda: AdcFilter(snap_threshold=60),
        "snap@30 db2": lambda: AdcFilter(snap_threshold=30, deadband=2),
        "fastwin1@30": lambda: AdcFilter(fast_window_threshold=30, fast_window_len=1),
        "fastwin2@30": lambda: AdcFilter(fast_window_threshold=30, fast_window_len=2),
        "fastwin2@60": lambda: AdcFilter(fast_window_threshold=60, fast_window_len=2),
        "fastwin2 mono": lambda: AdcFilter(
            fast_window_threshold=60, fast_window_len=2, fast_guard="monotonic"),
        "fastwin2 d8": lambda: AdcFilter(
            fast_window_threshold=60, fast_window_len=2, fast_guard="delta",
            fast_guard_delta=8),
        "fastwin2 d20": lambda: AdcFilter(
            fast_window_threshold=60, fast_window_len=2, fast_guard="delta",
            fast_guard_delta=20),
        "med3": lambda: AdcFilter(agg="med3"),
        "mean3": lambda: AdcFilter(agg="mean3"),
        "med3 fastwin2 mono": lambda: AdcFilter(
            agg="med3", fast_window_threshold=60, fast_window_len=2,
            fast_guard="monotonic"),
        "mean3 fastwin2 mono": lambda: AdcFilter(
            agg="mean3", fast_window_threshold=60, fast_window_len=2,
            fast_guard="monotonic"),
        "fastwin2 mono db2": lambda: AdcFilter(
            fast_window_threshold=60, fast_window_len=2, fast_guard="monotonic",
            deadband=2),
        "fastwin2 mono fast@8": lambda: AdcFilter(
            fast_threshold=8, fast_window_threshold=60, fast_window_len=2,
            fast_guard="monotonic"),
        # The current firmware default (variant 1 of the 0xA7 switch).
        "tuned default": lambda: AdcFilter(
            fast_threshold=8, deadband=2, fast_window_threshold=60,
            fast_window_len=2, fast_guard="monotonic"),
    }
    print("depth@80 is the true raw depth at the 0.80 mm crossing "
          "(lower is earlier); spread = fast - slow.\n")
    print(f"{'variant':16} {'slow':>5} {'mid':>5} {'fast':>5} {'spread':>6} "
          f"{'xing1':>6} {'xing2':>6} {'xing3':>6} {'spike':>6} {'rec':>4} "
          f"{'step':>5} {'jit':>5} {'t_err':>6} {'t_max':>6} {'t_rel':>6}")
    for name, factory in variants.items():
        slow = depth_at_cross(factory, 200)
        mid = depth_at_cross(factory, 50)
        fast = depth_at_cross(factory, 20)
        x1, x2, x3 = crossings(factory, 1), crossings(factory, 2), crossings(factory, 3)
        sp, rec = spike(factory)
        step = step_latency(factory)
        jit = jitter(factory)
        terr, tmax, trel = tracking_error(factory)
        print(f"{name:16} {slow:>5} {mid:>5} {fast:>5} {fast - slow:>6} "
              f"{x1:>6} {x2:>6} {x3:>6} {sp:>6} {rec!s:>4} {step!s:>5} {jit:>5.2f} "
              f"{terr:>6.2f} {tmax:>6} {trel:>6.2f}")

    if "--check" in sys.argv:
        base = lambda: AdcFilter(fast_window_threshold=None)
        tuned = lambda: AdcFilter(
            fast_window_threshold=60, fast_window_len=2, fast_guard="monotonic")
        speeds = [12, 20, 30, 50, 100, 200]
        seeds = [1, 2, 3, 4, 5]

        def spread(factory):
            depths = [depth_at_cross(factory, n) for n in speeds]
            return max(depths) - min(depths), depths

        base_spread, base_depths = spread(base)
        tuned_spread, tuned_depths = spread(tuned)
        base_chatter = max(crossings(base, 2, s) for s in seeds)
        tuned_chatter = max(crossings(tuned, 2, s) for s in seeds)
        base_jitter = max(jitter(base, 2, s) for s in seeds)
        tuned_jitter = max(jitter(tuned, 2, s) for s in seeds)

        assert tuned_spread <= 30, tuned_spread
        assert tuned_spread <= base_spread - 20, (tuned_spread, base_spread)
        assert tuned_chatter <= base_chatter + 25, (tuned_chatter, base_chatter)
        assert tuned_jitter < 1.5, tuned_jitter
        print(
            f"\nadc filter check: OK\n"
            f"  speeds {speeds}: depths {base_depths} -> {tuned_depths}\n"
            f"  spread {base_spread} -> {tuned_spread} counts\n"
            f"  worst chatter over seeds {seeds}: {base_chatter} -> {tuned_chatter}\n"
            f"  worst jitter: {base_jitter:.2f} -> {tuned_jitter:.2f}"
        )


if __name__ == "__main__":
    main()
