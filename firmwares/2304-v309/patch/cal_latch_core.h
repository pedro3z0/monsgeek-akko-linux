/* Shared calibration-latch sampling for the FUN60 patch.
 *
 * While max calibration is active the stock progress table holds live travel
 * in 0.01 mm units. The latch keeps the peak per matrix position so a released
 * key still reports what it reached. GET_CAL_LATCH (0xA3) serves it.
 */
#ifndef CAL_LATCH_CORE_H
#define CAL_LATCH_CORE_H

#include <stdint.h>

#define CAL_KEY_COUNT 84u

typedef struct {
    uint16_t peak[CAL_KEY_COUNT];
    uint8_t seen;
} cal_latch_t;

static inline void cal_latch_begin(cal_latch_t *st)
{
    for (uint32_t i = 0u; i < CAL_KEY_COUNT; i++) {
        st->peak[i] = 0u;
    }
    st->seen = 1u;
}

/* Sample one column (0..13) of the live table. */
static inline void cal_latch_sample(
    cal_latch_t *st, const uint16_t *table, uint8_t col)
{
    if (st->seen == 0u) {
        cal_latch_begin(st);
    }
    uint32_t base = (uint32_t)col * 6u;
    for (uint32_t r = 0u; r < 6u; r++) {
        uint16_t v = table[base + r];
        if (v > st->peak[base + r]) {
            st->peak[base + r] = v;
        }
    }
}

static inline uint16_t cal_latch_get(const cal_latch_t *st, uint32_t key)
{
    return (key < CAL_KEY_COUNT) ? st->peak[key] : 0u;
}

/* Fill one 32-entry GET page; positions past the table read zero. */
static inline void cal_latch_fill_page(
    const cal_latch_t *st, uint8_t page, volatile uint16_t *out, uint32_t n)
{
    for (uint32_t i = 0u; i < n; i++) {
        out[i] = cal_latch_get(st, ((uint32_t)page * 32u) + i);
    }
}

#endif /* CAL_LATCH_CORE_H */
