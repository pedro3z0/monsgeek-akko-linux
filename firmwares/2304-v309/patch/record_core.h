/* Shared on-device macro recording core for the FUN60 patch.
 *
 * Captures matrix press/release edges while recording, timestamps them from
 * the DWT cycle counter, and stores 4-byte events:
 *   [keyIndex, flags(bit0 = down), delayLo, delayHi]
 */
#ifndef RECORD_CORE_H
#define RECORD_CORE_H

#include <stdint.h>

#define REC_MAX_EVENTS 128u
#define REC_COLUMNS    14u
#define REC_ROWS       6u

typedef struct {
    uint8_t key;
    uint8_t down;
    uint16_t delay_ms;
} rec_event_t;

typedef struct {
    uint8_t prev[REC_COLUMNS];
} rec_edge_state_t;

/* Milliseconds between two DWT captures, wrap-safe and saturated to u16. */
static inline uint16_t rec_ms_delta(uint32_t now, uint32_t last, uint32_t clock_hz)
{
    /* An unknown clock would divide by zero (undefined behaviour); a zero
     * delay is the only meaningful answer we can give. */
    if (clock_hz == 0u) {
        return 0u;
    }
    uint32_t cycles = now - last;
    uint64_t ms = ((uint64_t)cycles * 1000u) / clock_hz;
    return (ms > 65535u) ? (uint16_t)65535u : (uint16_t)ms;
}

static inline uint8_t rec_push(
    rec_event_t *buf, uint16_t *count, uint16_t max,
    uint8_t key, uint8_t down, uint16_t delay_ms)
{
    if (*count >= max) {
        return 0u;
    }
    buf[*count].key = key;
    buf[*count].down = down;
    buf[*count].delay_ms = delay_ms;
    (*count)++;
    return 1u;
}

/* One byte of the recorded event stream, or zero past `count` events. The
 * buffer is not cleared between recordings, so a page read must not expose
 * stale events from an earlier one. */
static inline uint8_t rec_read_byte(
    const rec_event_t *buf, uint16_t count, uint32_t idx)
{
    if (idx >= (uint32_t)count * 4u) {
        return 0u;
    }
    return ((const uint8_t *)buf)[idx];
}

/* Compare the pressed bitmap with the previous one. Edges are written to
 * `out` up to `max`; unprocessed keys keep their previous bit so the next
 * call can still see them. */
static inline uint32_t rec_edges(
    rec_edge_state_t *st, const uint8_t *cur, rec_event_t *out, uint32_t max)
{
    uint32_t n = 0u;
    for (uint32_t col = 0u; col < REC_COLUMNS; col++) {
        uint8_t prev = st->prev[col];
        uint8_t now = cur[col];
        for (uint32_t row = 0u; row < REC_ROWS; row++) {
            uint8_t p = (uint8_t)((prev >> row) & 1u);
            uint8_t c = (uint8_t)((now >> row) & 1u);
            if (p != c) {
                if (n >= max) {
                    return n;
                }
                out[n].key = (uint8_t)(col * REC_ROWS + row);
                out[n].down = c;
                out[n].delay_ms = 0u;
                n++;
            }
            prev = (uint8_t)((prev & ~(1u << row)) | (c << row));
            st->prev[col] = prev;
        }
    }
    return n;
}

#endif /* RECORD_CORE_H */
