#!/usr/bin/env python3
"""End-to-end press/release latency budget for the RY5088 scan pipeline.

The on-device bench reports pass costs (scan body, post-scan, jitter), but a
key press cares about the *time until its column is sampled* plus the filter
and report delays. This model composes the already-verified pieces:

  * the priority-scan scheduler from check_prio_model.py (C/Python identical),
  * the measured pass period (default 45.9 us average on the FUN60 Pro),
  * the measured ADC/RT pipeline latencies (0.8 sample press, 1.1 release),
  * the 200 Hz TIM4 post-scan quantum and the 8 kHz USB interval.

It is a research tool: it ranks bottlenecks and says which numbers the
firmware still has to measure, it does not replace the bench.

Usage: python scripts/latency_budget.py [--pass-us 45.9] [--post-ms 5.0]
"""

import argparse
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_prio_model import PRIO_COLUMNS, new_state, prio_next  # noqa: E402

# Passes to simulate. 200k passes is ~9 s of keyboard time at 45.9 us/pass,
# enough for stable p95/max with the rotating priority cursor.
STEPS = 200_000

# Measured on the FUN60 Pro (docs/STABILITY_REVIEW.md row 137):
# actuation crossing -> ARM is 0.8 samples, band floor -> RELEASE 1.0-1.1.
PRESS_FILTER_SAMPLES = 0.8
RELEASE_FILTER_SAMPLES = 1.1

# USB full-speed/high-speed interval on this board is 125 us.
USB_FRAME_US = 125.0


def run_schedule(n_prio, every):
    """Return per-column [(pass_index, is_priority_pass)] over STEPS passes."""
    st = new_state()
    mask = (1 << n_prio) - 1 if n_prio else 0
    col = 0
    visits = [[] for _ in range(PRIO_COLUMNS)]
    for step in range(STEPS):
        d = prio_next(st, col, mask, every if n_prio else 3)
        visits[d["next_col"]].append((step, bool(d["is_prio"])))
        col = d["next_col"]
    return visits


def percentile(sorted_values, q):
    if not sorted_values:
        return 0
    return sorted_values[min(len(sorted_values) - 1, int(q * len(sorted_values)))]


def gap_stats(visits, full_passes_only=False):
    """Inter-visit gaps in passes, optionally only full (background) passes."""
    steps = [s for s, is_prio in visits if not full_passes_only or not is_prio]
    gaps = [b - a for a, b in zip(steps, steps[1:])]
    if not gaps:
        return None
    gaps.sort()
    return {
        "mean": statistics.fmean(gaps),
        "p50": percentile(gaps, 0.50),
        "p95": percentile(gaps, 0.95),
        "max": max(gaps),
    }


def us(passes, pass_us):
    return passes * pass_us


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--pass-us", type=float, default=45.9,
                    help="measured matrix_scan entry-to-entry period (default 45.9)")
    ap.add_argument("--post-ms", type=float, default=0.002,
                    help="measured wait for the next 200 Hz post tick "
                         "(default 0.002 from hardware; 5.0 was the old worst-case assumption)")
    ap.add_argument("--in-ms", type=float, default=None,
                    help="measured press->IN latency (GET_BENCH page 2); replaces the USB+post estimate")
    args = ap.parse_args()
    T = args.pass_us
    post_us = args.post_ms * 1000.0
    # Page 2 measures press_hid_key -> IN completion, which already includes
    # the post wait and USB transfer. Without it, estimate both.
    report_us = args.in_ms * 1000.0 if args.in_ms is not None else USB_FRAME_US + post_us

    # The firmware uses 1:1 for 1-2 priority columns and 2:1 above that
    # (docs/STABILITY_REVIEW.md row 158).
    configs = [(0, 3), (1, 2), (2, 2), (3, 3), (5, 3)]

    print(f"pass period {T:.1f} us; post-tick wait {args.post_ms * 1000:.1f} us; "
          f"USB frame {USB_FRAME_US:.0f} us")
    print()
    header = (f"{'priority':>9} {'cycle':>5} {'target':>10} {'mean':>6} {'p95':>5} "
              f"{'max':>4} {'wait p95':>9} {'wait max':>9} {'e2e p95':>8} {'e2e max+post':>12}")
    print(header)
    print("-" * len(header))

    results = {}
    for n_prio, every in configs:
        visits = run_schedule(n_prio, every)
        prio = gap_stats(visits[0]) if n_prio else None
        bg_col = gap_stats(visits[PRIO_COLUMNS - 1])
        bg_in_prio = gap_stats(visits[0], full_passes_only=True) if n_prio else None
        rows = [("background", bg_col)]
        if n_prio:
            rows.insert(0, ("priority", prio))
            if bg_in_prio:
                rows.append(("bg in prio col", bg_in_prio))
        for target, st in rows:
            if st is None:
                continue
            # Worst case: the edge happens just after a visit, so the whole gap
            # is waited out, and the filter adds its sample lag on top.
            wait_p95 = us(st["p95"], T)
            wait_max = us(st["max"], T)
            e2e_p95 = wait_p95 + us(st["p95"] * PRESS_FILTER_SAMPLES, T) + USB_FRAME_US
            e2e_max_post = wait_max + us(st["max"] * PRESS_FILTER_SAMPLES, T) + report_us
            results[(n_prio, target)] = {
                "gap": st,
                "wait_p95": wait_p95,
                "wait_max": wait_max,
                "e2e_p95": e2e_p95,
                "e2e_max_post": e2e_max_post,
            }
            print(f"{n_prio:>9} {every:>5} {target:>10} {st['mean']:>6.1f} {st['p95']:>5} "
                  f"{st['max']:>4} {wait_p95:>8.0f}us {wait_max:>8.0f}us "
                  f"{e2e_p95:>7.0f}us {e2e_max_post / 1000.0:>10.2f}ms")

    # Per-key sample rate is the number that the headline "20 kHz scan rate"
    # hides: one sample per key per full 14-column sweep.
    baseline = results[(0, "background")]["gap"]
    per_key_hz = 1e6 / (baseline["mean"] * T)
    print()
    print(f"headline pass rate        : {1e6 / T:8.0f} Hz")
    print(f"per-key sample rate (idle) : {per_key_hz:8.0f} Hz  "
          f"(one sample per 14-column sweep)")
    if (1, "priority") in results:
        p = results[(1, "priority")]["gap"]
        print(f"priority key sample rate  : {1e6 / (p['mean'] * T):8.0f} Hz  (1 priority column, 1:1)")

    # Two rankings: the post-scan path (where a 5 ms quantum dominates every
    # scan-side lever) and the scan-direct path (where the scheduler matters).
    for label, field in (("post-scan path (worst)", "e2e_max_post"),
                         ("scan-direct path (p95)", "e2e_p95")):
        base = results[(0, "background")][field]
        print()
        print(f"lever ranking, {label}:")
        print(f"  baseline, background key, no priority   {base / 1000.0:7.2f} ms")
        for n in (1, 2, 3, 5):
            p = results.get((n, "priority"))
            b = results.get((n, "background"))
            if not p or not b:
                continue
            print(f"  {n} priority column(s): target key          {p[field] / 1000.0:7.2f} ms  "
                  f"({(base - p[field]) / 1000.0:+.2f})   "
                  f"background key {b[field] / 1000.0:7.2f} ms ({(base - b[field]) / 1000.0:+.2f})")
        if field == "e2e_max_post":
            print(f"  scan-direct instead of post path        "
                  f"{results[(0, 'background')]['e2e_p95'] / 1000.0:7.2f} ms  "
                  f"({(base - results[(0, 'background')]['e2e_p95']) / 1000.0:+.2f})")
        rate = 1e6 / T
        fast = base * rate / 28_000.0
        print(f"  pass rate {rate:.0f} -> 28000 Hz              {fast / 1000.0:7.2f} ms  "
              f"({(base - fast) / 1000.0:+.2f})")

    worst = results[(0, "background")]["e2e_max_post"]
    print()
    if args.in_ms is None:
        print(f"post-tick wait is {post_us:.0f} us = {100.0 * post_us / worst:.1f}% "
              "of the worst press path (measured, not the old 5 ms assumption).")
    else:
        print(f"using measured press->IN latency {args.in_ms:.2f} ms "
              f"({100.0 * args.in_ms * 1000.0 / worst:.0f}% of the worst press path).")
    print("Measured components: pass/body/post from GET_BENCH; filter/RT from the RT pipeline.")

    # Invariants the model must keep.
    for n, every in configs[1:]:
        prio = results[(n, "priority")]["gap"]
        bg = results[(n, "background")]["gap"]
        assert prio["max"] <= bg["max"], (n, prio, bg)
        assert prio["p95"] <= bg["p95"], (n, prio, bg)
        assert bg["max"] <= 40, (n, bg)
    assert per_key_hz > 500, per_key_hz
    print()
    print(f"latency model: OK ({len(configs)} configs, {STEPS} passes each; "
          "priority never worse than background)")


if __name__ == "__main__":
    main()
