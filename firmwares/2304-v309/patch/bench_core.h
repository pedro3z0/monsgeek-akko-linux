/* Shared benchmark accumulator for the FUN60 patch.
 *
 * DWT_CYCCNT is a free-running 32-bit counter, so a sample can wrap. Unsigned
 * subtraction gives the correct elapsed cycles across the wrap.
 */
#ifndef BENCH_CORE_H
#define BENCH_CORE_H

#include <stdint.h>

typedef struct {
    uint8_t started;   /* last_start is valid (0 is a real counter value) */
    uint32_t last_start;
    uint32_t cycles_acc;
    uint32_t min;
    uint32_t max;
    uint32_t last;
    uint32_t samples;
} bench_state_t;

static inline void bench_state_reset(bench_state_t *st)
{
    st->started = 0u;
    st->last_start = 0u;
    st->cycles_acc = 0u;
    st->min = 0xFFFFFFFFu;
    st->max = 0u;
    st->last = 0u;
    st->samples = 0u;
}

static inline void bench_state_sample(bench_state_t *st, uint32_t now)
{
    if (st->started != 0u) {
        uint32_t loop = now - st->last_start; /* wrap-safe */
        st->last = loop;
        if (loop < st->min) {
            st->min = loop;
        }
        if (loop > st->max) {
            st->max = loop;
        }
        st->cycles_acc += loop;
        st->samples++;
    }
    st->last_start = now;
    st->started = 1u;
}

#endif /* BENCH_CORE_H */
