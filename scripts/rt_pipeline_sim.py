#!/usr/bin/env python3
"""End-to-end synthetic RT pipeline: ADC filter -> depth -> rt_core state.

Composes the two C-verified models (`adc_filter_sim.AdcFilter`, which
`check_adc_model.py` pins against adc_filter_core.h, and `check_rt_model`'s
`rt_state_step`, which `check_rt_model.py` pins against rt_core.h). No hardware
is needed.

A profile presses a key to a peak depth, holds, then releases, with Gaussian
noise on the raw ADC samples. Metrics are only counted after the press ramp
(the initial actuation crossing is not a release):
  relDepth  depth at which the patch leaves PRESSED (RT_STEP_RELEASE)
  refires   extra press edges after the first (spurious re-fires)
  chatter   PRESSED <-> HELD transitions after the first press
  stockRel  release depth under the stock relative rule (peak - depth >= rtl),
            i.e. the behaviour before the latch-ownership fix

Usage: python scripts/rt_pipeline_sim.py [--trials N]
"""
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from adc_filter_sim import AdcFilter  # noqa: E402
from check_rt_model import (  # noqa: E402
    RT_STEP_ARM, RT_STEP_RELEASE, rt_state_step, std_rt_hysteresis,
)
from check_snaptap_model import snaptap_step  # noqa: E402
from check_topdz_model import clamp as topdz_clamp  # noqa: E402

REST_RAW = 2166
SPAN_RAW = 1001       # rest -> ~3.50 mm
SPAN_DEPTH = 350

ACT = 80
REL = 40
WARMUP = 100


def raw_for_depth(depth):
    """Synthetic inverse of the stock depth conversion."""
    return REST_RAW - (depth * SPAN_RAW / SPAN_DEPTH)


def depth_from_filt(filt):
    """Integer mirror of the harness's depth conversion (no float rounding)."""
    v = (REST_RAW - filt) * SPAN_DEPTH
    if v <= 0:
        return 0
    return (v + SPAN_RAW // 2) // SPAN_RAW


def profile_depths(peak, press_n=40, hold_n=60, release_n=60):
    depths = [(0, "rest")] * 20
    depths += [(int(peak * i / max(1, press_n - 1)), "press") for i in range(press_n)]
    depths += [(peak, "hold")] * hold_n
    depths += [(int(peak * (1 - i / max(1, release_n - 1))), "release")
               for i in range(release_n)]
    depths += [(0, "rest")] * 20
    return depths


def make_profile(peak, press_n, hold_n, release_n, sigma, seed):
    rnd = random.Random(seed)
    return [(max(0, int(round(raw_for_depth(d) + rnd.gauss(0, sigma)))), phase)
            for d, phase in profile_depths(peak, press_n, hold_n, release_n)]


def rt_latency(variant, rtl, peak, sigma, seed):
    """Samples from the true depth crossing to the RT event.

    press: clean depth >= act  ->  first ARM
    release: clean depth <= band floor after the peak  ->  first RELEASE
    """
    clean = [d for d, _ in profile_depths(peak)]
    p = Pipeline(rtl, stock_relative=False, variant=variant)
    for _ in range(WARMUP):
        p.step(REST_RAW, "rest")
    for raw, _ in make_profile(peak, 40, 60, 60, sigma, seed):
        p.step(raw, "hold")
    seq = p.seq[WARMUP:]
    floor = max(1, ACT - std_rt_hysteresis(ACT, REL, rtl))
    press_i = next(i for i, d in enumerate(clean) if d >= ACT)
    arm_i = next((i for i in range(press_i, len(seq))
                  if seq[i][2] == RT_STEP_ARM), len(seq))
    peak_i = max(range(len(clean)), key=lambda i: clean[i])
    rel_i = next((i for i in range(peak_i, len(clean)) if clean[i] <= floor), None)
    rel_at = None
    if rel_i is not None:
        rel_at = next((i for i in range(rel_i, len(seq))
                       if seq[i][2] == RT_STEP_RELEASE), None)
    return (arm_i - press_i,
            (rel_at - rel_i) if rel_at is not None else None)


class Pipeline:
    def __init__(self, rtl, stock_relative=False, variant=1, top_dz=0):
        params = dict(fast_window_threshold=60, fast_window_len=2,
                      fast_guard="monotonic")
        if variant:
            params.update(fast_threshold=8, deadband=2, hybrid_switch=40)
        self.f = AdcFilter(**params)
        self.rtl = rtl
        self.top_dz = top_dz
        self.top_low = 0
        self.stock = stock_relative
        self.state = 0
        self.pressed = False
        self.seen_press = False
        self.peak = 0
        self.rel_depth = None
        self.stock_rel_depth = None
        self.refires = 0
        self.chatter = 0
        self.warm = 0
        self.seq = []
        self.stock_seq = []

    def step(self, raw, phase):
        filt = self.f.step(raw)
        # The filter starts with a zero ring; let it settle before the state
        # machine sees anything, otherwise the startup transient looks like a
        # full press and pollutes every metric.
        if self.warm < WARMUP:
            self.warm += 1
            self.seq.append((0, 0, 0, 0))
            self.stock_seq.append((0, 0, 0))
            return 0
        depth = depth_from_filt(filt)
        # Same Schmitt clamp as the firmware's depth dispatcher.
        depth, self.top_low = topdz_clamp(depth, self.top_dz, self.top_low)
        settle = phase != "press"
        st, action = rt_state_step(self.state, ACT, REL, self.rtl, depth)
        # Count only oscillations after the first release: one 1 -> 2 is the
        # legitimate key-up, not chatter.
        if settle and self.rel_depth is not None and {st, self.state} == {1, 2}:
            self.chatter += 1
        self.state = st
        if settle and action == RT_STEP_RELEASE and self.rel_depth is None:
            self.rel_depth = depth

        if self.stock:
            # Pre-fix stock relative rule: the latch stays set while pressed.
            if self.pressed:
                if self.peak - depth >= self.rtl:
                    if settle and self.stock_rel_depth is None:
                        self.stock_rel_depth = depth
                    self.pressed = False
                if depth > self.peak:
                    self.peak = depth
            elif depth >= ACT:
                self.pressed = True
                self.peak = depth
        else:
            # Fixed firmware: the patch keeps the latch clear while PRESSED.
            if action == RT_STEP_ARM:
                self.pressed = True
            elif action == RT_STEP_RELEASE:
                self.pressed = False
            # Stock's rest-release path still clears the pressed bit even when
            # a top deadzone hides the band (depth < 0.10 mm).
            if depth <= 10:
                self.pressed = False

        if settle and self.seen_press and self.pressed and action == RT_STEP_ARM:
            self.refires += 1
        if self.pressed:
            self.seen_press = True
        self.seq.append((depth, self.state, action, int(self.pressed)))
        self.stock_seq.append((depth, int(self.pressed), self.peak))
        return depth


def run_trial(rtl, stock, variant, peak, sigma, seed, top_dz=0,
              press_n=40, hold_n=60, release_n=60):
    p = Pipeline(rtl, stock_relative=stock, variant=variant, top_dz=top_dz)
    for _ in range(WARMUP):
        p.step(REST_RAW, "rest")
    for raw, phase in make_profile(peak, press_n, hold_n, release_n, sigma, seed):
        p.step(raw, phase)
    return p


def fuzz(rounds=40):
    """Random profiles: assert the patch and stock-relative bounds."""
    rnd = random.Random(2024)
    patch_cases = stock_cases = 0
    for i in range(rounds):
        peak = rnd.randint(120, 350)
        press_n, hold_n = rnd.randint(15, 80), rnd.randint(10, 80)
        release_n = rnd.randint(15, 80)
        sigma = rnd.choice([0, 1, 2, 3, 4])
        rtl = rnd.randint(5, 50)
        tdz = rnd.choice([0, 0, 10, 20, 30, 40, 50, 60, 80, 100])
        variant = rnd.randrange(2)
        seed = rnd.randrange(1 << 30)
        flavour = rnd.choice([0, 0, 0, 1, 2])
        floor = max(1, ACT - std_rt_hysteresis(ACT, REL, rtl))
        if flavour == 0:
            p = run_trial(rtl, False, variant, peak, sigma, seed, top_dz=tdz,
                          press_n=press_n, hold_n=hold_n, release_n=release_n)
            if p.rel_depth is not None:
                assert p.rel_depth <= floor + 2, (i, p.rel_depth, floor)
            assert p.refires == 0, (i, p.refires)
            assert p.chatter == 0, (i, p.chatter)
            # A top deadzone at/above the band floor hides the band: the patch
            # never owns the release and stock's rest release clears the key.
            if tdz >= floor:
                assert p.rel_depth is None, (i, p.rel_depth, tdz, floor)
            seen = False
            for d, _, _, pr in p.seq:
                if d > 0:
                    seen = True
                elif seen:
                    assert pr == 0, (i, "stuck pressed bit at rest")
            if tdz < floor:
                lat = repress_latency(variant, rtl, tdz, floor - 10)
                assert lat is not None and 0 <= lat <= 10, (i, lat)
            patch_cases += 1
        else:
            # Flavours 1/2 pass through to the stock relative engine.
            s = run_trial(rtl, True, variant, peak, sigma, seed, top_dz=tdz,
                          press_n=press_n, hold_n=hold_n, release_n=release_n)
            if s.stock_rel_depth is not None:
                # A top deadzone at/above the band floor hides the band, so the
                # stock release can legitimately land at depth 0.
                if tdz < floor:
                    assert s.stock_rel_depth >= floor, (i, s.stock_rel_depth, floor)
                assert s.stock_rel_depth <= peak + 80, (i, s.stock_rel_depth, peak)
            stock_cases += 1
    print(f"fuzz: OK ({rounds} random profiles: {patch_cases} patch, "
          f"{stock_cases} stock-relative (flavours 1/2))")


def snaptap_trial(variant, rtl=20, cycles=3, peak=150, sigma=2, seed=500, top_dz=0):
    """Self key pressed/released `cycles` times while its partner stays held.

    The partner latch should inject the partner exactly once: a second
    injection while the partner is still down is the chatter this checks for.
    """
    p = Pipeline(rtl, stock_relative=False, variant=variant, top_dz=top_dz)
    for _ in range(WARMUP):
        p.step(REST_RAW, "rest")
    latch = 0
    armed = 0
    pressed = False
    partner_presses = 0
    releases = []
    seq = [(0, 0, 0, 0, 0, 0)] * WARMUP
    raws = [REST_RAW] * WARMUP
    for cyc in range(cycles):
        for raw, phase in make_profile(peak, 40, 30, 50, sigma, seed + cyc):
            raws.append(raw)
            d = p.step(raw, phase)
            if d >= ACT:
                pressed = True
                armed = 1
            out = snaptap_step(dict(
                armed=armed, pressed=int(pressed), d=d, act=ACT, rel=REL,
                rtl=rtl, top_dz=0, partner_valid=1, partner_pressed=1,
                partner_active=latch,
            ))
            if out["release"]:
                pressed = False
                armed = 0
                releases.append(d)
            if out["press"]:
                partner_presses += 1
            latch = out["active"]
            if not out["armed"]:
                armed = 0
            seq.append((d, out["release"], out["press"], out["clear"], latch, armed))
    return partner_presses, releases, seq, raws


def snaptap_fuzz(rounds=25):
    """Random SnapTap profiles with partner-injection / latch assertions."""
    rnd = random.Random(808)
    for i in range(rounds):
        peak = rnd.randint(120, 350)
        sigma = rnd.choice([0, 1, 2, 3, 4])
        rtl = rnd.randint(5, 50)
        tdz = rnd.choice([0, 0, 10, 20, 30, 40, 50, 60, 80, 100])
        variant = rnd.randrange(2)
        seed = rnd.randrange(1 << 30)
        presses, releases, seq, _ = snaptap_trial(
            variant, rtl=rtl, peak=peak, sigma=sigma, seed=seed, top_dz=tdz)
        floor = max(1, ACT - std_rt_hysteresis(ACT, REL, rtl))
        assert presses == 1, (i, presses)
        for r in releases:
            assert r <= floor + 2, (i, r, floor)
        # The partner latch is set by an injection and never drops while the
        # partner stays held.
        active = 0
        for _, _, press, _, latch, _ in seq:
            if press:
                assert latch == 1, (i, press, latch)
            if active:
                assert latch == 1, (i, latch)
            active = latch
    # A partner observed up clears the latch; a disarmed key never injects.
    out = snaptap_step(dict(armed=1, pressed=1, d=0, act=ACT, rel=REL, rtl=20,
                           top_dz=0, partner_valid=1, partner_pressed=0,
                           partner_active=1))
    assert out["active"] == 0, out
    out = snaptap_step(dict(armed=0, pressed=1, d=0, act=ACT, rel=REL, rtl=20,
                           top_dz=0, partner_valid=1, partner_pressed=1,
                           partner_active=0))
    assert out["press"] == 0, out
    print(f"SnapTap fuzz: OK ({rounds} random profiles; one injection, latch held)")


def repeat_profile(peak1, release_to, peak2, press_n=30, hold_n=20, rel_n=20):
    depths = [(0, "rest")] * 20
    depths += [(int(peak1 * i / (press_n - 1)), "press") for i in range(press_n)]
    depths += [(peak1, "hold")] * hold_n
    depths += [(int(peak1 + (release_to - peak1) * i / (rel_n - 1)), "release")
               for i in range(rel_n)]
    depths += [(release_to, "hold")] * 10
    depths += [(int(release_to + (peak2 - release_to) * i / (press_n - 1)), "press")
               for i in range(press_n)]
    depths += [(peak2, "hold")] * hold_n
    depths += [(int(peak2 * (1 - i / (rel_n - 1))), "release") for i in range(rel_n)]
    depths += [(0, "rest")] * 20
    return depths


def repress_latency(variant, rtl, top_dz, release_to, sigma=2, seed=321):
    """Samples from the second press's true act crossing to the next ARM."""
    clean = [d for d, _ in repeat_profile(150, release_to, 150)]
    p = Pipeline(rtl, stock_relative=False, variant=variant, top_dz=top_dz)
    for _ in range(WARMUP):
        p.step(REST_RAW, "rest")
    rnd = random.Random(seed)
    for d, _ in repeat_profile(150, release_to, 150):
        p.step(max(0, int(round(raw_for_depth(d) + rnd.gauss(0, sigma)))), "hold")
    seq = p.seq[WARMUP:]
    first_rel = next((i for i, s in enumerate(seq)
                      if s[2] == RT_STEP_RELEASE), None)
    if first_rel is None:
        return None
    rearm = next((i for i in range(first_rel, len(seq))
                  if seq[i][2] == RT_STEP_ARM), None)
    cross = next((i for i in range(first_rel, len(clean))
                  if clean[i] >= ACT and clean[i - 1] < ACT), None)
    if rearm is None or cross is None:
        return None
    return rearm - cross


def cross_check():
    """Compile the three-header C chain and compare it with the Python one."""
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("cross-check: SKIP (no C compiler)")
        return
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "rt_pipeline_harness.exe"
                           if os.name == "nt" else "rt_pipeline_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(HERE, "rt_pipeline_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            raise SystemExit("FAIL: pipeline harness did not compile\n" + build.stderr)

        def run_c(mode, variant, rtl, top_dz, raws):
            r = subprocess.run(
                [exe, mode, str(variant), str(rtl), str(top_dz)],
                input="\n".join(str(v) for v in raws) + "\n",
                capture_output=True, text=True,
            )
            if r.returncode != 0:
                raise SystemExit("FAIL: pipeline harness exited")
            return [tuple(int(x) for x in line.split()) for line in r.stdout.splitlines()]

        rt_checked = 0
        snap_checked = 0
        stock_checked = 0
        raws = [REST_RAW] * WARMUP
        raws += [raw for raw, _ in make_profile(320, 40, 60, 60, 2, 77)]
        # Cross-check every top-deadzone step, for both filter variants and
        # both chains.
        for top_dz in range(0, 101, 10):
            for variant in (0, 1):
                p = Pipeline(20, stock_relative=False, variant=variant,
                             top_dz=top_dz)
                for raw in raws:
                    p.step(raw, "hold")
                c = run_c("rt", variant, 20, top_dz, raws)
                assert len(c) == len(p.seq)
                for i, (cc, pp) in enumerate(zip(c, p.seq)):
                    if cc != pp:
                        raise SystemExit(
                            f"FAIL rt variant {variant} top_dz {top_dz} sample {i}: "
                            f"C={cc} Python={pp}")
                    rt_checked += 1

                # Flavours 1/2: the stock relative pass-through.
                ps = Pipeline(20, stock_relative=True, variant=variant,
                              top_dz=top_dz)
                for raw in raws:
                    ps.step(raw, "hold")
                c = run_c("stock", variant, 20, top_dz, raws)
                assert len(c) == len(ps.stock_seq)
                for i, (cc, pp) in enumerate(zip(c, ps.stock_seq)):
                    if cc != pp:
                        raise SystemExit(
                            f"FAIL stock variant {variant} top_dz {top_dz} sample {i}: "
                            f"C={cc} Python={pp}")
                    stock_checked += 1

                _, _, seq, sraws = snaptap_trial(variant, top_dz=top_dz)
                c = run_c("snaptap", variant, 20, top_dz, sraws)
                assert len(c) == len(seq)
                for i, (cc, pp) in enumerate(zip(c, seq)):
                    if cc != pp:
                        raise SystemExit(
                            f"FAIL snaptap variant {variant} top_dz {top_dz} sample {i}: "
                            f"C={cc} Python={pp}")
                    snap_checked += 1

        # Randomized profiles: random peak, press/release speed, noise, rtl and
        # top deadzone, cross-checked sample by sample.
        frnd = random.Random(99)
        for _ in range(6):
            peak = frnd.randint(120, 350)
            press_n, hold_n = frnd.randint(15, 80), frnd.randint(10, 80)
            release_n = frnd.randint(15, 80)
            sigma = frnd.choice([0, 2, 4])
            rtl = frnd.randint(5, 50)
            tdz = frnd.choice([0, 20, 40, 60])
            variant = frnd.randrange(2)
            seed = frnd.randrange(1 << 30)
            raws = [REST_RAW] * WARMUP
            raws += [raw for raw, _ in make_profile(
                peak, press_n, hold_n, release_n, sigma, seed)]
            p = Pipeline(rtl, stock_relative=False, variant=variant, top_dz=tdz)
            for raw in raws:
                p.step(raw, "hold")
            c = run_c("rt", variant, rtl, tdz, raws)
            assert len(c) == len(p.seq)
            for i, (cc, pp) in enumerate(zip(c, p.seq)):
                if cc != pp:
                    raise SystemExit(
                        f"FAIL fuzz variant {variant} rtl {rtl} top_dz {tdz} "
                        f"sample {i}: C={cc} Python={pp}")
                rt_checked += 1

            ps = Pipeline(rtl, stock_relative=True, variant=variant, top_dz=tdz)
            for raw in raws:
                ps.step(raw, "hold")
            c = run_c("stock", variant, rtl, tdz, raws)
            assert len(c) == len(ps.stock_seq)
            for i, (cc, pp) in enumerate(zip(c, ps.stock_seq)):
                if cc != pp:
                    raise SystemExit(
                        f"FAIL stock variant {variant} rtl {rtl} top_dz {tdz} "
                        f"sample {i}: C={cc} Python={pp}")
                stock_checked += 1
    print(f"cross-check: OK (C harness matches Python on {rt_checked} RT, "
          f"{snap_checked} SnapTap and {stock_checked} stock-relative samples)")


def main():
    trials = 30
    if "--trials" in sys.argv:
        trials = max(1, int(sys.argv[sys.argv.index("--trials") + 1]))
    peaks = [140, 220, 320]
    rnd = random.Random(7)

    print(f"act={ACT} rel={REL} counts, {trials} trials/row, peaks {peaks}, sigma=2")
    print(f"{'rtl':>4} {'relDepth':>9} {'err':>6} {'stockRel':>9} {'repress':>7} "
          f"{'refires':>8} {'chatter':>8}")
    for rtl in (5, 10, 15, 20, 25, 30, 40, 50):
        rel, ref, chat, stock = [], 0, 0, []
        for t in range(trials):
            peak = peaks[t % len(peaks)]
            seed = rnd.randrange(1 << 30)
            p = run_trial(rtl, False, 1, peak, 2, seed)
            if p.rel_depth is not None:
                rel.append(p.rel_depth)
            ref += p.refires
            chat += p.chatter
            s = run_trial(rtl, True, 1, peak, 2, seed)
            if s.stock_rel_depth is not None:
                stock.append(s.stock_rel_depth)
        floor = ACT - std_rt_hysteresis(ACT, REL, rtl)
        mean_rel = statistics.mean(rel)
        err = mean_rel - floor
        stock_mean = statistics.mean(stock) if stock else float("nan")
        repress = repress_latency(1, rtl, 0, max(0, floor - 10))
        # Every rtl must release near its floor (not follow the peak), stay
        # chatter-free, keep the stock relative rule releasing earlier (deeper),
        # and re-arm within a bounded number of samples.
        assert abs(err) <= 15, (rtl, mean_rel, floor)
        assert ref == 0 and chat == 0, (rtl, ref, chat)
        assert stock_mean > floor + 50, (rtl, stock_mean, floor)
        assert repress is not None and 0 <= repress <= 10, (rtl, repress)
        print(f"{rtl:>4} {mean_rel:>9.1f} {err:>6.1f} {stock_mean:>9.1f} "
              f"{repress:>7} {ref:>8} {chat:>8}")

    # The patch must release near its band floor regardless of peak depth.
    depths = []
    for i, peak in enumerate(peaks):
        p = run_trial(20, False, 1, peak, 2, 100 + i)
        depths.append(p.rel_depth)
    spread = max(depths) - min(depths)
    assert spread <= 10, (depths, spread)
    # A deep press under the stock relative rule releases much earlier.
    stock_deep = run_trial(20, True, 1, 320, 2, 17).stock_rel_depth
    patch_deep = run_trial(20, False, 1, 320, 2, 17).rel_depth
    assert stock_deep is not None and patch_deep is not None
    assert stock_deep > patch_deep + 50, (stock_deep, patch_deep)

    # ── Filter variants (0xA7: 0 legacy, 1 tuned default) ────────────────
    print("\nfilter variants at rtl=20:")
    print(f"{'variant':>7} {'relDepth':>9} {'refires':>8} {'chatter':>8} "
          f"{'pressLat':>9} {'relLat':>7}")
    for variant in (0, 1):
        rel, ref, chat = [], 0, 0
        for t in range(trials):
            p = run_trial(20, False, variant, peaks[t % len(peaks)], 2, 900 + t)
            if p.rel_depth is not None:
                rel.append(p.rel_depth)
            ref += p.refires
            chat += p.chatter
        assert ref == 0 and chat == 0, (variant, ref, chat)
        assert abs(statistics.mean(rel) - 60) <= 15, (variant, rel)
        lats = [rt_latency(variant, 20, peaks[t % len(peaks)], 2, 900 + t)
                for t in range(trials)]
        press_lat = statistics.mean(x[0] for x in lats)
        rel_lats = [x[1] for x in lats if x[1] is not None]
        rel_lat = statistics.mean(rel_lats) if rel_lats else float("nan")
        # Latency is in samples; the release must not trail the floor crossing
        # by more than a few samples.
        assert press_lat <= 10, (variant, press_lat)
        assert rel_lat <= 10, (variant, rel_lat)
        print(f"{variant:>7} {statistics.mean(rel):>9.1f} {ref:>8} {chat:>8} "
              f"{press_lat:>9.1f} {rel_lat:>7.1f}")

    # ── SnapTap partner latch while the partner stays held ───────────────
    print("\nSnapTap (partner held, 3 self press/release cycles):")
    for variant in (0, 1):
        presses, releases, _, _ = snaptap_trial(variant)
        # The latch must inject the partner exactly once, not per cycle.
        assert presses == 1, (variant, presses)
        assert releases and abs(statistics.mean(releases) - 60) <= 15, (variant, releases)
        print(f"variant {variant}: partner presses={presses} "
              f"release depths={[round(x) for x in releases]}")

    # ── Top deadzone sweep through the same chain ───────────────────────
    print("\ntop deadzone sweep (rtl=20, variant 1):")
    print(f"{'topDz':>5} {'relDepth':>9} {'floor':>6}")
    floor = ACT - std_rt_hysteresis(ACT, REL, 20)
    for tdz in range(0, 101, 10):
        trials = [run_trial(20, False, 1, peaks[t % len(peaks)], 2, 400 + t,
                            top_dz=tdz).rel_depth for t in range(10)]
        # None means the clamp held the depth at rest, so rt_state_step reset
        # to IDLE and stock did the release; count that as depth 0.
        vals = [0 if v is None else v for v in trials]
        mean = statistics.mean(vals)
        # The clamp can only hide the band, never move the release deeper.
        assert mean <= floor + 2, (tdz, mean, floor)
        assert mean >= 0, (tdz, mean)
        hidden = sum(v is None for v in trials)
        print(f"{tdz:>5} {mean:>9.1f} {floor:>6}"
              + (f"  ({hidden}/10 clamped to rest)" if hidden else ""))

    # ── HELD -> re-press latency ─────────────────────────────────────────
    print("\nHELD -> re-press latency (rtl=20):")
    print(f"{'releaseTo':>9} {'variant':>7} {'topDz':>5} {'latency':>7}")
    for release_to in (0, floor - 10):
        for variant in (0, 1):
            for tdz in (0, 40):
                lat = repress_latency(variant, 20, tdz, release_to)
                assert lat is not None and 0 <= lat <= 10, (release_to, variant, tdz, lat)
                print(f"{release_to:>9} {variant:>7} {tdz:>5} {lat:>7}")

    fuzz()
    snaptap_fuzz()
    cross_check()

    print(f"\nrt pipeline check: OK (patch release {depths}, spread {spread}; "
          f"deep press: stock {stock_deep} vs patch {patch_deep} counts; "
          "variants and SnapTap latched)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
