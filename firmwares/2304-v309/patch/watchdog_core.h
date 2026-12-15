/* Shared stuck-key watchdog logic for the FUN60 patch.
 *
 * The firmware and a host harness compile this same header. The stock depth
 * table zeroes entries below 0.20 mm, so a per-key raw baseline is what tells a
 * shallow real hold from a stuck pressed bit.
 */
#ifndef WATCHDOG_CORE_H
#define WATCHDOG_CORE_H

#include <stdint.h>

#define WD_STUCK_DEPTH   10u  /* 0.10 mm: the firmware's own rest gate */
#define WD_STUCK_SCANS   8u
#define WD_RAW_MARGIN    20u  /* ~5 sigma above the measured ADC noise */
/* Only learn the baseline at true rest. A finger resting on a key at 0.3 mm
 * is "not pressed" but must not become the rest reference. */
#define WD_REST_LEARN_DEPTH 5u
/* A raw value this far above the learned rest is not rest yet. The stock depth
 * table zeroes everything below 0.20 mm, so a light 0.15 mm hover still looks
 * like depth 0; adopting it instantly would hide a real shallow hold from the
 * stuck-key check. Upward changes must persist this many learn samples before
 * they are adopted (downward changes are immediate). */
#define WD_LEARN_MARGIN  6u
#define WD_DRIFT_SCANS   4096u

typedef struct {
    uint8_t count;       /* consecutive near-rest scans */
    uint16_t baseline;   /* learned rest estimate, raw ADC counts (0 = unlearned) */
    uint16_t drift;      /* consecutive learn samples above baseline + margin */
} watchdog_state_t;

/* Feed one rest sample. The caller decides when a key is "not pressed"; the
 * depth gate keeps a resting finger from being learned as rest. */
static inline void wd_learn(watchdog_state_t *st, uint16_t raw, uint16_t depth)
{
    if (raw == 0u || depth > WD_REST_LEARN_DEPTH) {
        return;
    }
    if (st->baseline == 0u) {
        st->baseline = raw;
        st->drift = 0u;
        return;
    }
    if ((uint32_t)raw > (uint32_t)st->baseline + WD_LEARN_MARGIN) {
        if (st->drift < WD_DRIFT_SCANS) {
            st->drift++;
            return;
        }
    } else {
        st->drift = 0u;
    }
    st->baseline = (uint16_t)(((uint32_t)st->baseline * 7u + raw) >> 3);
}

/* Returns 1 when the key should be force-released. */
static inline uint8_t wd_pressed(watchdog_state_t *st, uint16_t depth, uint16_t raw)
{
    if (depth > WD_STUCK_DEPTH) {
        st->count = 0u;
        return 0u;
    }
    if (st->baseline != 0u && raw > st->baseline + WD_RAW_MARGIN) {
        st->count = 0u;
        return 0u;
    }
    if (++st->count >= WD_STUCK_SCANS) {
        st->count = 0u;
        return 1u;
    }
    return 0u;
}

#endif /* WATCHDOG_CORE_H */
