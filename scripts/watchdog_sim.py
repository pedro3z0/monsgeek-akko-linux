#!/usr/bin/env python3
"""Synthetic model of the stuck-key watchdog in the FUN60 patch.

The firmware releases a key still marked pressed when its depth has stayed
near rest for STUCK_SCANS scans:

    depth = CAL_PROGRESS_TABLE[idx];        // live depth, 0.01 mm units
    if (depth > STUCK_DEPTH_COUNTS) count = 0;
    else if (++count >= STUCK_SCANS) release;

`docs/FUN60_PRO.md` says the stock table zeroes entries below 20 counts
(0.20 mm). If so, a key held steadily at 0.15 mm looks exactly like rest and is
force-released. This script compares debounce lengths and a raw-depth-aware
variant.

Scenarios (depth is the table value, raw is the ADC estimate above rest):
  steady     a key held at 0.15 mm forever
  transient  0.15 mm for 100 scans, then a real 0.80 mm hold
  stuck      a key really stuck with no travel at all

Usage: python scripts/watchdog_sim.py
"""
TABLE_ZERO_BELOW = 20
STUCK_DEPTH = 10
STUCK_SCANS = 8
RAW_PER_MM = 500
REST_RAW = 2200
RAW_MARGIN = 20
REST_LEARN_DEPTH = 5
LEARN_MARGIN = 6
DRIFT_SCANS = 4096


class Watchdog:
    """Mirror of watchdog_core.h: learns a rest baseline, then decides."""

    def __init__(self):
        self.count = 0
        self.baseline = 0
        self.drift = 0

    def learn(self, raw, depth):
        if raw == 0 or depth > REST_LEARN_DEPTH:
            return
        if self.baseline == 0:
            self.baseline = raw
            self.drift = 0
            return
        if abs(raw - self.baseline) > LEARN_MARGIN:
            if self.drift < DRIFT_SCANS:
                self.drift += 1
                return
        else:
            self.drift = 0
        self.baseline = (self.baseline * 7 + raw) >> 3

    def step(self, pressed, depth, raw):
        """`depth` is the already-zeroed stock table value."""
        if not pressed:
            self.learn(raw, depth)
            return 0
        if depth > STUCK_DEPTH:
            self.count = 0
            return 0
        if self.baseline and abs(raw - self.baseline) > RAW_MARGIN:
            self.count = 0
            return 0
        self.count += 1
        if self.count >= STUCK_SCANS:
            self.count = 0
            return 1
        return 0


def table_depth(mm_100: int) -> int:
    """Documented stock behaviour: entries below 20 counts read as zero."""
    return 0 if mm_100 < TABLE_ZERO_BELOW else mm_100


def run(depth_series, raw_series, debounce, raw_aware=False, baseline=None,
        raw_margin=RAW_MARGIN):
    """Return the 1-based scan where the watchdog releases, or None.

    `baseline=None` models an unlearned baseline: the firmware then keeps the
    old table-only behaviour. A learned baseline enables the raw check.
    """
    count = 0
    for i, (depth, raw) in enumerate(zip(depth_series, raw_series)):
        depth = table_depth(depth)
        if depth > STUCK_DEPTH:
            count = 0
            continue
        if raw_aware and baseline is not None and abs(raw - baseline) > raw_margin:
            count = 0
            continue
        count += 1
        if count >= debounce:
            return i + 1
    return None


def scenarios(n=2000):
    steady_depth = [15] * n
    steady_raw = [REST_RAW + int(0.15 * RAW_PER_MM)] * n

    transient_depth = [15] * 100 + [80] * (n - 100)
    transient_raw = (
        [REST_RAW + int(0.15 * RAW_PER_MM)] * 100
        + [REST_RAW + int(0.80 * RAW_PER_MM)] * (n - 100)
    )

    stuck_depth = [0] * n
    stuck_raw = [REST_RAW] * n
    return {
        "steady 0.15mm": (steady_depth, steady_raw),
        "transient 100 scans": (transient_depth, transient_raw),
        "truly stuck": (stuck_depth, stuck_raw),
    }


def main():
    cases = scenarios()
    print(f"{'debounce':>8} {'raw-aware':>10} {'steady':>7} {'transient':>10} {'stuck':>6}")
    results = {}
    for debounce in (8, 64, 256, 1024):
        row = []
        for name, (depth, raw) in cases.items():
            row.append(run(depth, raw, debounce))
        results[debounce] = row
        print(f"{debounce:>8} {'no':>10} {str(row[0]):>7} {str(row[1]):>10} {str(row[2]):>6}")
    raw_row = [
        run(depth, raw, 256, raw_aware=True, baseline=REST_RAW)
        for depth, raw in cases.values()
    ]
    results["raw"] = raw_row
    print(f"{256:>8} {'yes':>10} {str(raw_row[0]):>7} {str(raw_row[1]):>10} {str(raw_row[2]):>6}")
    fallback = run(*cases["steady 0.15mm"], 256, raw_aware=True, baseline=None)
    print(f"  unlearned baseline falls back to table-only: releases at {fallback}")

    # What the model establishes:
    assert results[8][0] is not None, "current debounce releases a shallow hold"
    assert results[1024][0] is not None, "a longer debounce alone cannot fix a steady shallow hold"
    assert results[8][1] is not None, "current debounce releases on a 100-scan dip"
    assert results[256][1] is None, "256 scans rides out a 100-scan dip"
    assert results[256][2] is not None, "256 scans still catches a truly stuck key"
    assert raw_row[0] is None, "raw-aware keeps a real 0.15 mm hold"
    assert raw_row[1] is None, "raw-aware keeps the transient case"
    assert raw_row[2] is not None, "raw-aware still catches a stuck key"
    assert fallback is not None, "without a learned baseline the old behaviour is kept"
    print(
        "\nwatchdog check: OK\n"
        "  debounce alone cannot distinguish a steady 0.15 mm hold from rest;\n"
        "  it only rides out transient dips. A raw-depth-aware check (with a\n"
        "  rest baseline) is needed to fix the shallow-hold case."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
