/* Shared ADC depth-filter math for the FUN60 patch.
 *
 * Kept header-only so the firmware and a host test harness compile the exact
 * same code. The caller owns the per-key state:
 *   vel_state  accumulated movement (int8, clamped +/-120)
 *   prev_ema   previous true estimate (0 = not started)
 *   last_out   last reported value (output deadband)
 */
#ifndef ADC_FILTER_CORE_H
#define ADC_FILTER_CORE_H

#include <stdint.h>

/* Above this accumulated movement the two newest samples are averaged instead
 * of the 4-sample trimmed mean: on a real press/release the extra samples only
 * add lag, and the trimmed mean already rejects a lone spike before it can move
 * the accumulator. The monotonic guard keeps a noisy pair out of the fast path. */
#define ADC_FAST_WINDOW_SPEED 60

/* Above this accumulated movement the tuned variant aggregates the newest
 * three samples with a median instead of the 4-sample trimmed mean: once the
 * key is moving, the extra sample only adds lag, while the median still rejects
 * a lone spike. At rest the trimmed mean keeps its better noise rejection.
 * Measured with scripts/adc_filter_sim.py over 20 seeds: mean tracking error
 * 6.14 -> 3.53 counts and release-leg error 15.02 -> 7.92, with worst chatter,
 * jitter, spike rejection and step latency unchanged. */
#define ADC_HYBRID_SWITCH 40

/* Median of three values (branch-free enough for the hot path). */
static inline uint32_t adc_med3(uint32_t a, uint32_t b, uint32_t c)
{
    uint32_t lo = (a < b) ? a : b;
    uint32_t hi = (a < b) ? b : a;
    if (c < lo) return lo;
    if (c > hi) return hi;
    return c;
}

/* `variant` is a runtime diagnostic switch (vendor 0xA7): 0 is the legacy
 * filter, 1 is the tuned default (rest tier 8 instead of 5, output deadband 2
 * instead of 1). Keeping both in one build lets the bench A/B them
 * interleaved, which the drifting host/USB baseline requires. The interleaved
 * run on the FUN60 measured the tuned variant at max 124.8 us / jitter 87.5 us
 * versus 129.4 / 92.2 for legacy, with the scan rate within 0.1% (noise). */
static inline uint16_t adc_filter_step(
    uint16_t s0, uint16_t s1, uint16_t s2, uint16_t s3,
    int8_t *vel_state,
    uint16_t *prev_ema,
    uint16_t *last_out,
    uint8_t variant)
{
    /* 4-sample trimmed mean: drop min and max, average the middle two. */
    uint32_t mn = s0, mx = s0;
    if (s1 < mn) mn = s1;
    if (s1 > mx) mx = s1;
    if (s2 < mn) mn = s2;
    if (s2 > mx) mx = s2;
    if (s3 < mn) mn = s3;
    if (s3 > mx) mx = s3;
    uint32_t mid = ((uint32_t)s0 + s1 + s2 + s3 - mn - mx + 1u) >> 1;
    /* Tuned variant: once moving, the 3-newest median tracks with less lag.
     * `*vel_state` still holds the previous step's movement here. */
    if (variant != 0u) {
        int32_t vel_prev = *vel_state;
        uint32_t sprev = (uint32_t)(vel_prev < 0 ? -vel_prev : vel_prev);
        if (sprev > ADC_HYBRID_SWITCH) {
            mid = adc_med3(s0, s1, s2);
        }
    }

    uint32_t prev = *prev_ema;
    uint32_t out;
    if (prev == 0u) {
        out = mid;
    } else {
        int32_t delta = (int32_t)mid - (int32_t)prev;
        int32_t vel = *vel_state;
        if (delta == 0) {
            vel -= vel >> 2;                /* no movement: decay */
        } else if (vel == 0 || ((delta > 0) == (vel > 0))) {
            vel += delta;                   /* sustained movement */
        } else {
            vel = delta;                    /* direction reversal restarts */
        }
        if (vel > 120) vel = 120;
        if (vel < -120) vel = -120;
        *vel_state = (int8_t)vel;
        uint32_t speed = (uint32_t)(vel < 0 ? -vel : vel);
        int32_t pair = (int32_t)s0 - (int32_t)s1;
        uint8_t fast = (speed > ADC_FAST_WINDOW_SPEED
                        && ((vel > 0 && pair >= 0) || (vel < 0 && pair <= 0)))
            ? 1u : 0u;
        uint32_t rest_hi = (variant != 0u) ? 8u : 5u;
        if (fast != 0u) {
            out = ((uint32_t)s0 + s1 + 1u) >> 1;
        } else if (speed <= rest_hi) {
            out = (mid + (3u * prev) + 2u) >> 2;
        } else if (speed <= 12u) {
            out = (mid + prev + 1u) >> 1;
        } else {
            out = ((3u * mid) + prev + 2u) >> 2;
        }
    }

    /* Output deadband (1 shipped, 2 candidate): prev_ema keeps the estimate. */
    uint32_t db = (variant != 0u) ? 2u : 1u;
    uint32_t last = *last_out;
    uint32_t report = out;
    if (out + db < last || out > last + db) {
        *last_out = (uint16_t)out;
    } else {
        report = last;
    }

    *prev_ema = (uint16_t)out;
    return (uint16_t)report;
}

#endif /* ADC_FILTER_CORE_H */
