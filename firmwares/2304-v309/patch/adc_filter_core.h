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

static inline uint16_t adc_filter_step(
    uint16_t s0, uint16_t s1, uint16_t s2, uint16_t s3,
    int8_t *vel_state,
    uint16_t *prev_ema,
    uint16_t *last_out)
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
        if (fast != 0u) {
            out = ((uint32_t)s0 + s1 + 1u) >> 1;
        } else if (speed <= 5u) {
            out = (mid + (3u * prev) + 2u) >> 2;
        } else if (speed <= 12u) {
            out = (mid + prev + 1u) >> 1;
        } else {
            out = ((3u * mid) + prev + 2u) >> 2;
        }
    }

    /* +/-1 output deadband: prev_ema keeps the true estimate. */
    uint32_t last = *last_out;
    uint32_t report = out;
    if (out + 1u < last || out > last + 1u) {
        *last_out = (uint16_t)out;
    } else {
        report = last;
    }

    *prev_ema = (uint16_t)out;
    return (uint16_t)report;
}

#endif /* ADC_FILTER_CORE_H */
