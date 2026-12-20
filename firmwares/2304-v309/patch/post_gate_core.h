/* Shared decision for suppressing the 200 Hz TIM4-driven post-scan call.
 *
 * The stock routine services time-based key state (repeat, debounce, toggles),
 * so it may only be skipped when nothing can be pending: no key held and the
 * pressed bitmap unchanged for longer than the largest debounce/stability
 * window. It is also never skipped twice in a row: the run after a suppressed
 * one always executes, so a pending tap/repeat is delayed by at most one tick
 * instead of being dropped. The gate is a runtime switch (vendor 0xA9).
 */
#ifndef POST_GATE_CORE_H
#define POST_GATE_CORE_H

#include <stdint.h>

/* 200 ms at 216 MHz - above the 125 ms RT-stability maximum. */
#define POST_GATE_HOLD_CYCLES 43200000u

typedef struct {
    uint32_t last_activity;  /* DWT time of the last pressed-bitmap change */
    uint32_t last_pressed;   /* previous pressed summary */
    uint8_t  suppressed_last;/* the previous decision was "suppress" */
} post_gate_state_t;

/* Returns 1 when the caller may skip the post-scan work.
 * Invariants: never while a key is held, never within `hold` of a change,
 * and never on two consecutive calls. */
static inline uint8_t post_gate_suppress(
    post_gate_state_t *st, uint8_t enabled, uint32_t now,
    uint32_t pressed, uint32_t hold)
{
    if (pressed != 0u || pressed != st->last_pressed) {
        st->last_activity = now;
        st->last_pressed = pressed;
    }
    if (enabled == 0u || pressed != 0u || st->suppressed_last != 0u) {
        st->suppressed_last = 0u;
        return 0u;
    }
    /* Wrap-safe, and a backwards jump (DWT reset) restarts the window rather
     * than looking like a huge elapsed time. */
    int32_t elapsed = (int32_t)(now - st->last_activity);
    if (elapsed < 0) {
        st->last_activity = now;
        elapsed = 0;
    }
    if ((uint32_t)elapsed >= hold) {
        st->suppressed_last = 1u;
        return 1u;
    }
    return 0u;
}

#endif /* POST_GATE_CORE_H */
