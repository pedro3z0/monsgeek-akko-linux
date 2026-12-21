#!/usr/bin/env python3
"""Synthetic stock-vs-patch comparison for the FUN60 Pro.

Composes the verified models that already live in this directory:

  * adc_filter_sim.py  - our 4-sample trimmed mean + adaptive EMA
  * rt_pipeline_sim.py - patch bounded RT vs stock relative RT
  * latency_budget.py  - priority-scan column gaps (reuses check_prio_model)

The stock filter is a model of the documented stock path (8-sample boxcar +
fixed 2-EMA), not a bit-exact copy: the exact EMA weights are not in this repo.
Everything else is the same model the firmware checks use.

Usage: python scripts/compare_stock_patch.py
"""

import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import adc_filter_sim as adc  # noqa: E402
import rt_pipeline_sim as rtp  # noqa: E402
from latency_budget import gap_stats, run_schedule  # noqa: E402

# Measured on the FUN60 Pro (docs/LATENCY_RESEARCH.md): average pass period.
PASS_US = 45.9
# Measured press->IN report path after press_hid_key (hardware).
REPORT_US = 32.0
# RT lift band used for the release-precision comparison (0.20 mm).
RTL = 20


class StockFilter:
    """Documented stock path: 8-sample boxcar followed by a fixed 2-EMA.

    Approximate: the firmware's exact EMA shifts are not published, but the
    architecture is, and this model reproduces its ~5 ms group delay.
    """

    def __init__(self):
        self.ring = [0] * 8
        self.ema1 = 0
        self.ema2 = 0

    def step(self, sample):
        self.ring.append(int(sample))
        self.ring.pop(0)
        mid = sum(self.ring) // 8
        self.ema1 = mid if self.ema1 == 0 else (mid + self.ema1) // 2
        self.ema2 = self.ema1 if self.ema2 == 0 else (self.ema1 + self.ema2) // 2
        return self.ema2


def patch_filter():
    return adc.AdcFilter(fast_threshold=8, deadband=2,
                         fast_window_threshold=60, fast_window_len=2,
                         fast_guard="monotonic")


def filter_table():
    rows = []
    for name, factory in (("stock 8-box + 2EMA", StockFilter),
                          ("patch tuned", patch_filter)):
        terr, tmax, trel = adc.tracking_error(factory)
        rows.append({
            "name": name,
            "jitter": adc.jitter(factory),
            "tracking": terr,
            "tracking_max": tmax,
            "release": trel,
            "step": adc.step_latency(factory),
            "spike": adc.spike(factory),
        })
    return rows


def rt_table():
    """Release depth and stability for stock relative vs patch bounded RT."""
    out = {}
    for name, stock in (("stock relative", True), ("patch bounded", False)):
        depths, refires, chatter = [], 0, 0
        for peak in (140, 220, 320):
            for seed in range(1, 6):
                p = rtp.run_trial(RTL, stock, 1, peak, 2, seed)
                depth = p.stock_rel_depth if stock else p.rel_depth
                if depth is not None:
                    depths.append(depth)
                refires += p.refires
                chatter += p.chatter
        out[name] = {
            "depth": statistics.fmean(depths),
            "spread": max(depths) - min(depths),
            "refires": refires,
            "chatter": chatter,
        }
    return out


def scan_table():
    """Worst column gap in passes for stock (no priority) and the patch."""
    out = {}
    visits = run_schedule(0, 3)
    out["stock (no priority)"] = gap_stats(visits[0])
    visits = run_schedule(1, 2)
    out["patch 1 priority col"] = gap_stats(visits[0])
    visits = run_schedule(2, 2)
    out["patch 2 priority cols"] = gap_stats(visits[0])
    return out


def main():
    filt = filter_table()
    rt = rt_table()
    scan = scan_table()

    print(f"pass period {PASS_US:.1f} us; report path {REPORT_US:.0f} us "
          "(measured); RT band 0.20 mm\n")

    print("A. Filter precision and step latency")
    print(f"{'filter':>18} {'jitter':>6} {'track':>6} {'trackmax':>8} {'release':>7} {'step':>5} {'spike':>5}")
    for r in filt:
        print(f"{r['name']:>18} {r['jitter']:>6.2f} {r['tracking']:>6.2f} "
              f"{r['tracking_max']:>8} {r['release']:>7.2f} {r['step']:>5} {str(r['spike']):>5}")

    print("\nB. RT release precision (release depth in raw counts, act 0.80 mm)")
    print(f"{'engine':>16} {'mean':>6} {'spread':>6} {'refires':>7} {'chatter':>7}")
    for name, r in rt.items():
        print(f"{name:>16} {r['depth']:>6.1f} {r['spread']:>6.1f} "
              f"{r['refires']:>7} {r['chatter']:>7}")

    print("\nC. Scan wait (worst gap before the key's column is visited)")
    print(f"{'config':>22} {'max passes':>10} {'max us':>7} {'mean us':>7}")
    for name, s in scan.items():
        print(f"{name:>22} {s['max']:>10} {s['max'] * PASS_US:>7.0f} {s['mean'] * PASS_US:>7.0f}")

    print("\nD. Composed press latency = gap x filter step latency x pass + report")
    stock_step = next(r["step"] for r in filt if r["name"].startswith("stock"))
    patch_step = next(r["step"] for r in filt if r["name"].startswith("patch"))
    for name, s, step in (
        ("stock (no priority)", scan["stock (no priority)"], stock_step),
        ("patch (1 priority col)", scan["patch 1 priority col"], patch_step),
        ("patch (2 priority cols)", scan["patch 2 priority cols"], patch_step),
    ):
        worst = s["max"] * step * PASS_US + REPORT_US
        typical = s["mean"] * step * PASS_US + REPORT_US
        print(f"{name:>23} step={step:>2} samples  typical={typical / 1000:>6.2f} ms  "
              f"worst={worst / 1000:>6.2f} ms")

    # Invariants the comparison must keep.
    stock, patch = filt[0], filt[1]
    assert patch["tracking"] < stock["tracking"], (stock, patch)
    assert patch["release"] < stock["release"], (stock, patch)
    assert rt["patch bounded"]["spread"] < rt["stock relative"]["spread"], rt
    assert scan["patch 1 priority col"]["max"] < scan["stock (no priority)"]["max"], scan
    # Jitter is the one metric where stock wins: an 8-sample boxcar is smoother
    # than any low-lag filter. It pays for that with ~5x the tracking error and
    # 5x the release-leg error, so the trade is deliberate, not a regression.
    assert stock["jitter"] <= patch["jitter"] + 0.1, (stock, patch)
    print("\nstock-vs-patch comparison: OK "
          "(patch better on tracking, release error, RT spread and target scan wait; "
          "stock is marginally smoother at rest by design)")


if __name__ == "__main__":
    main()
