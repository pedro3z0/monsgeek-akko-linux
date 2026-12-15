/* Shared Turbo LED latch state machine for the FUN60 patch.
 *
 * `on` blanks the LEDs after a short latch; `dim` copies frames at quarter
 * brightness for a bounded number of frames, then freezes the last frame.
 */
#ifndef TURBO_CORE_H
#define TURBO_CORE_H

#include <stdint.h>

typedef struct {
    uint8_t mode;    /* 0 off, 1 on/blackout, 2 dim */
    uint8_t latch;   /* frames left before LED work is skipped */
    uint8_t wait;    /* dim: blank frames allowed before the latch counts down */
} turbo_state_t;

typedef enum {
    TURBO_ACTION_COPY = 0u,
    TURBO_ACTION_COPY_DIM = 1u,
    TURBO_ACTION_SKIP = 2u,
} turbo_action_t;

static inline void turbo_apply(turbo_state_t *st, uint8_t mode)
{
    st->mode = (mode <= 2u) ? mode : 2u;
    if (st->mode == 1u) {
        st->latch = 24u;
        st->wait = 0u;
    } else if (st->mode == 2u) {
        st->latch = 36u;  /* ~72 ms so a 30-60 Hz RGB tick draws first */
        st->wait = 150u;  /* 150 * 2 ms = 300 ms budget before latching off */
    } else {
        st->latch = 0u;
        st->wait = 0u;
    }
}

/* One DMA-copy opportunity. `lit` is whether the source frame has any lit
 * channel; only the dim mode uses it. */
static inline turbo_action_t turbo_dma_step(
    turbo_state_t *st, uint8_t usb_active, uint8_t lit)
{
    if (st->mode == 0u || usb_active == 0u) {
        return TURBO_ACTION_COPY;
    }
    if (st->latch == 0u) {
        return TURBO_ACTION_SKIP;
    }
    if (st->mode == 2u) {
        if (lit == 0u && st->wait > 0u) {
            st->wait--;
            return TURBO_ACTION_COPY;
        }
        st->latch--;
        return (lit != 0u) ? TURBO_ACTION_COPY_DIM : TURBO_ACTION_COPY;
    }
    st->latch--;
    return TURBO_ACTION_COPY;
}

/* Whether the LED effect/memset work may run this frame. */
static inline uint8_t turbo_led_work_allowed(const turbo_state_t *st)
{
    return (st->mode != 0u && st->latch == 0u) ? 0u : 1u;
}

/* USB suspend/resume edge: re-apply the Turbo state on a 0 -> 1 transition
 * while Turbo is active. Returns 1 when the caller should re-latch. */
typedef struct {
    uint8_t prev_usb_active;
} turbo_usb_t;

static inline uint8_t turbo_usb_relatch(turbo_usb_t *st, uint8_t active, uint8_t mode)
{
    uint8_t relatch = (st->prev_usb_active == 0u && active != 0u && mode != 0u) ? 1u : 0u;
    st->prev_usb_active = active;
    return relatch;
}

/* The Caps/Win indicator overlay is skipped whenever Turbo is active. */
static inline uint8_t turbo_indicator_allowed(const turbo_state_t *st)
{
    return st->mode == 0u;
}

#endif /* TURBO_CORE_H */
