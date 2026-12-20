/* Shared benchmark accumulator for the FUN60 patch.
 *
 * DWT_CYCCNT is a free-running 32-bit counter, so a sample can wrap. Unsigned
 * subtraction gives the correct elapsed cycles across the wrap.
 */
#ifndef BENCH_CORE_H
#define BENCH_CORE_H

#include <stdint.h>

/* Log2 histogram of pass periods. Max/avg alone are noise-prone: the same
 * firmware has measured both ~115 us and ~204 us in different runs, so a
 * single outlier cannot be told from a real regression. Percentiles from
 * buckets survive that. Bucket 0 is "below 128 cycles", each next bucket
 * doubles; bucket 15 covers >= 2^21 cycles (~9.7 ms at 216 MHz). */
#define BENCH_HIST_BUCKETS 16u
#define BENCH_HIST_SHIFT   7u

typedef struct {
    uint8_t started;   /* last_start is valid (0 is a real counter value) */
    uint32_t last_start;
    uint32_t cycles_acc;
    uint32_t min;
    uint32_t max;
    uint32_t last;
    uint32_t samples;
    uint32_t hist[BENCH_HIST_BUCKETS];
} bench_state_t;

/* Bucket for one interval: floor(log2(cycles)) - 7, clamped to 0..15. */
static inline uint8_t bench_hist_bucket(uint32_t cycles)
{
    uint8_t b = 0u;
    uint32_t v = cycles >> BENCH_HIST_SHIFT;
    while (v != 0u && b + 1u < BENCH_HIST_BUCKETS) {
        v >>= 1;
        b++;
    }
    return b;
}

static inline void bench_hist_add(uint32_t *hist, uint32_t cycles)
{
    hist[bench_hist_bucket(cycles)]++;
}

static inline void bench_state_reset(bench_state_t *st)
{
    st->started = 0u;
    st->last_start = 0u;
    st->cycles_acc = 0u;
    st->min = 0xFFFFFFFFu;
    st->max = 0u;
    st->last = 0u;
    st->samples = 0u;
    for (uint32_t i = 0u; i < BENCH_HIST_BUCKETS; i++) {
        st->hist[i] = 0u;
    }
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
        /* The accumulator is 32-bit: at 216 MHz it wraps after ~20 s of
         * profiling, which turned GET_BENCH's average into garbage. Halve both
         * accumulator and count instead, keeping the average meaningful. */
        if (st->cycles_acc > 0xFFFFFFFFu - loop) {
            st->cycles_acc >>= 1;
            st->samples >>= 1;
        }
        st->cycles_acc += loop;
        st->samples++;
        bench_hist_add(st->hist, loop);
    }
    st->last_start = now;
    st->started = 1u;
}

#endif /* BENCH_CORE_H */
