/* Shared Priority Scan scheduler for the FUN60 patch.
 *
 * The fast path runs a 2:1 background:priority schedule. Every third pass
 * picks one priority column round-robin (never the column just scanned);
 * the other two passes advance the normal 14-column sequence.
 */
#ifndef PRIO_CORE_H
#define PRIO_CORE_H

#include <stdint.h>

#define PRIO_COLUMNS 14u
#define PRIO_MAX_KEYS 5u

#define FPS_DEFAULT_LO   ((1u << 9) | (1u << 14) | (1u << 15) | (1u << 21))
#define MOBA_DEFAULT_LO  ((1u << 8) | (1u << 14) | (1u << 20) | (1u << 26))
#define MOBA_DEFAULT_HI  (1u << (41u - 32u)) /* Space = 41 */

/* Canonicalised priority setting: mode, rebuilt 64-bit payload and key list. */
typedef struct {
    uint8_t mode;
    uint32_t lo;
    uint32_t hi;
    uint8_t count;
    uint8_t keys[PRIO_MAX_KEYS];
} prio_state_t;

/* Normalise a SET_PRIORITY_MASK payload exactly like the firmware:
 *  - mode 0 clears everything;
 *  - mode 3 is a 5-byte key list (invalid/duplicate entries dropped, padded
 *    with 0xFF);
 *  - any other mode is a 64-bit mask (unknown modes canonicalise to 0xFF),
 *    with the FPS/MOBA presets substituted when the mask is empty.
 * A result with no keys reports mode 0 but keeps the rebuilt payload. */
static inline prio_state_t prio_canonicalize(uint8_t mode, uint32_t lo, uint32_t hi)
{
    prio_state_t st = {0, 0, 0, 0, {0xFF, 0xFF, 0xFF, 0xFF, 0xFF}};
    if (mode == 0u) {
        return st;
    }

    if (mode == 3u) {
        st.mode = 3u;
        for (uint32_t i = 0u; i < PRIO_MAX_KEYS; i++) {
            uint8_t k = (uint8_t)((i < 4u ? lo >> (i * 8u) : hi >> ((i - 4u) * 8u)) & 0xFFu);
            if (k >= 84u) continue;
            uint8_t dup = 0u;
            for (uint32_t j = 0u; j < st.count; j++) {
                if (st.keys[j] == k) { dup = 1u; break; }
            }
            if (dup) continue;
            uint8_t pos = st.count;
            st.keys[pos] = k;
            if (pos < 4u) st.lo |= (uint32_t)k << (pos * 8u);
            else st.hi |= (uint32_t)k << ((pos - 4u) * 8u);
            st.count++;
        }
        if (st.count < 4u) {
            st.lo |= 0xFFFFFFFFu << (st.count * 8u);
        }
        st.hi |= (st.count >= 5u) ? 0xFFFFFF00u : 0xFFFFFFFFu;
    } else {
        if (lo == 0u && hi == 0u) {
            if (mode == 1u) {
                lo = FPS_DEFAULT_LO;
            } else if (mode == 2u) {
                lo = MOBA_DEFAULT_LO;
                hi = MOBA_DEFAULT_HI;
            }
        }
        st.mode = (mode == 1u || mode == 2u) ? mode : 0xFFu;
        for (uint32_t idx = 0u; idx < 64u && st.count < PRIO_MAX_KEYS; idx++) {
            uint32_t bit = (idx < 32u) ? ((lo >> idx) & 1u) : ((hi >> (idx - 32u)) & 1u);
            if (bit == 0u || idx >= 84u) continue;
            uint8_t dup = 0u;
            for (uint32_t j = 0u; j < st.count; j++) {
                if (st.keys[j] == (uint8_t)idx) { dup = 1u; break; }
            }
            if (dup) continue;
            st.keys[st.count] = (uint8_t)idx;
            if (idx < 32u) st.lo |= (1u << idx);
            else st.hi |= (1u << (idx - 32u));
            st.count++;
        }
    }

    if (st.count == 0u) {
        st.mode = 0u;
    }
    return st;
}

typedef struct {
    uint8_t prio_slot;   /* 0..2; slot 2 is a priority pass */
    uint8_t prio_cursor; /* last priority column picked */
    uint8_t seq_cursor;  /* last background column picked */
    uint8_t is_prio;     /* the next pass is a priority slot */
} prio_sched_t;

typedef struct {
    uint8_t next_col;
    uint8_t is_prio;
    uint8_t sweep_done;
} prio_decision_t;

/* Advance one pass. The caller only uses this when the fast path is active
 * (warm-up done, a non-empty/non-full priority mask, no calibration).
 *
 * `prio_every` is the slot cycle: 3 is the 2:1 background:priority schedule,
 * 2 is 1:1. With P priority columns the worst-case gap for a priority key is
 * still bounded by P passes either way, but a smaller cycle reaches that bound
 * with fewer columns prioritized. */
static inline prio_decision_t prio_next(
    prio_sched_t *st, uint8_t col_done, uint16_t prio_col_mask,
    uint8_t prio_every)
{
    prio_decision_t out = { col_done, 0u, 0u };
    uint8_t picked_prio = 0u;
    if (prio_every < 2u) {
        prio_every = 3u;
    }

    st->prio_slot = (uint8_t)((st->prio_slot + 1u) % prio_every);
    if (st->prio_slot == (uint8_t)(prio_every - 1u)) {
        uint8_t c = st->prio_cursor;
        for (uint32_t k = 0u; k < PRIO_COLUMNS; k++) {
            c = (uint8_t)(((c + 1u) < PRIO_COLUMNS) ? (c + 1u) : 0u);
            if (((prio_col_mask >> c) & 1u) != 0u && c != col_done) {
                picked_prio = 1u;
                break;
            }
        }
        if (picked_prio != 0u) {
            st->prio_cursor = c;
            out.next_col = c;
        }
    }

    if (picked_prio != 0u) {
        st->is_prio = 1u;
        out.is_prio = 1u;
    } else {
        uint8_t nc = (uint8_t)(st->seq_cursor + 1u);
        if (nc >= PRIO_COLUMNS) {
            nc = 0u;
            out.sweep_done = 1u;
        }
        /* A priority pass does not advance the background cursor, so the
         * sequence can land on the column that pass just scanned. That is not
         * a wasted pass and must NOT be skipped: a priority pass only scans
         * the priority rows, so the following full background pass is the
         * only thing that scans the rest of that column. Skipping it (the old
         * behaviour) could starve a priority column's background passes
         * entirely: with the 1:1 cycle and two priority columns every
         * background pass was skipped, so all non-priority keys in those
         * columns went dead. */
        st->seq_cursor = nc;
        out.next_col = nc;
        st->is_prio = 0u;
    }
    return out;
}

#endif /* PRIO_CORE_H */
