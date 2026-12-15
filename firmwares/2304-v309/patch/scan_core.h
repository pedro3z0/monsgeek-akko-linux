/* Shared matrix-scan decisions for the FUN60 patch. */
#ifndef SCAN_CORE_H
#define SCAN_CORE_H

#include <stdint.h>

#define SCAN_COLUMNS 14u
#define SCAN_ROWS    6u
#define SCAN_KEYS    (SCAN_COLUMNS * SCAN_ROWS)

/* Whether handle_row_gate should scan this position. `disabled` is the stock
 * per-position table, `row_mask` the priority column's row bitmap. */
static inline uint8_t scan_row_should_scan(
    uint8_t col, uint8_t row,
    const uint8_t *disabled,
    uint8_t is_prio_slot,
    const uint8_t *row_mask)
{
    uint32_t idx = (uint32_t)col * SCAN_ROWS + row;
    if (col >= SCAN_COLUMNS || row >= SCAN_ROWS || idx >= SCAN_KEYS) {
        return 0u;
    }
    if (disabled[idx] != 0u) {
        return 0u;
    }
    if (is_prio_slot != 0u && ((row_mask[col] >> row) & 1u) == 0u) {
        return 0u;
    }
    return 1u;
}

/* Advance the per-key ADC ring counter only for rows actually scanned this
 * pass. Row 0 is deliberately skipped: it is unpopulated on this matrix. */
static inline void scan_advance_ring(uint8_t *cbc, uint8_t col, uint8_t scanned_mask)
{
    for (uint32_t r = 1u; r < SCAN_ROWS; r++) {
        if ((scanned_mask >> r) & 1u) {
            uint32_t idx = (uint32_t)col * SCAN_ROWS + r;
            cbc[idx] = (uint8_t)((cbc[idx] + 1u) & 7u);
        }
    }
}

#endif /* SCAN_CORE_H */
