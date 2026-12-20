/* Shared Rapid Trigger band math for the FUN60 patch.
 *
 * The RT lift sensitivity is the hysteresis band. The release point is only a
 * fallback when RT sensitivity is unset. The clamps keep a nonsense value from
 * making a key chatter (band too small) or feel stuck (band too large).
 *
 * Interaction with the stock engine (v309 handler at 0x0800E26C, verified on
 * hardware with GET_RT_TRACE): the hook always continues into stock, so the
 * caller keeps the stock per-key latch CLEAR while this machine owns a held
 * key. Stock then skips its relative release (peak - depth >= rt_lift, peak at
 * 0x200021D4 + col*12 + row*2) and, at depth >= actuation, its absolute path
 * fires the press and re-pins peak = depth. Measured before the change: a deep
 * press to 350 counts released at ~330 via the stock relative path; after it:
 * pressed stayed 1 down to the band floor (~60 for act 80 / h 20).
 */
#ifndef RT_CORE_H
#define RT_CORE_H

#include <stdint.h>

#define RT_HYST_MIN     5u
#define RT_HYST_MAX     50u
#define RT_HYST_DEFAULT 20u

/* Below this travel the key is treated as fully at rest (0.10 mm). */
#define RT_REST_COUNTS 10u

static inline uint32_t std_rt_hysteresis(uint32_t act, uint32_t rel, uint32_t rtl);

/* What the bounded-RT state machine wants the caller to do this scan. */
typedef enum {
    RT_STEP_NONE = 0,
    RT_STEP_ARM,      /* stock fires on this press; make sure armed is set */
    RT_STEP_DISARM,   /* released state: keep armed clear inside the band */
    RT_STEP_RELEASE,  /* pressed state: force release and disarm */
} rt_step_action_t;

/* Per-key bounded-RT state:
 *   0 = IDLE     at rest or not yet pressed past actuation
 *   1 = PRESSED  stock fired; watch for a lift out of the actuation band
 *   2 = HELD     released and disarmed; stay until a real re-press
 */
static inline rt_step_action_t rt_state_step(
    uint8_t *state, uint32_t act, uint32_t rel, uint32_t rtl, uint32_t d)
{
    if (d <= RT_REST_COUNTS) {
        *state = 0u;
        return RT_STEP_NONE;
    }
    uint8_t st = *state;
    if (st == 0u) {
        if (d >= act) {
            *state = 1u;
            return RT_STEP_ARM;
        }
        return RT_STEP_NONE;
    }
    if (st == 2u) {
        uint32_t h = std_rt_hysteresis(act, rel, rtl);
        uint32_t floor = (act > h) ? (act - h) : 1u;
        if (d <= floor) {
            return RT_STEP_DISARM;
        }
        if (d >= act) {
            *state = 1u;
            return RT_STEP_ARM;
        }
        return RT_STEP_NONE;
    }
    if (d < act) {
        uint32_t h = std_rt_hysteresis(act, rel, rtl);
        uint32_t floor = (act > h) ? (act - h) : 1u;
        if (d <= floor) {
            *state = 2u;
            return RT_STEP_RELEASE;
        }
    }
    return RT_STEP_NONE;
}

static inline uint32_t std_rt_hysteresis(uint32_t act, uint32_t rel, uint32_t rtl)
{
    uint32_t h = rtl;
    if (h == 0u) {
        h = (rel > 0u && rel < act) ? (act - rel) : RT_HYST_DEFAULT;
    }
    if (h < RT_HYST_MIN) {
        h = RT_HYST_MIN;
    }
    if (h > RT_HYST_MAX) {
        h = RT_HYST_MAX;
    }
    if (act > 1u && h >= act) {
        h = act - 1u;
    }
    /* Never let the band eat more than half the actuation. */
    if (act > 2u && h > act / 2u) {
        h = act / 2u;
    }
    return h;
}

#endif /* RT_CORE_H */
