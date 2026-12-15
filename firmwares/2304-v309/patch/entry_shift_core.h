/* Shared entry column shift-register sequence for the FUN60 patch.
 *
 * PA4 is the data line, PA5 the clock and PA6 the latch. A one is shifted in
 * on the first clock and zeros afterwards, so after col+1 clocks exactly bit
 * `col` is set.
 */
#ifndef ENTRY_SHIFT_CORE_H
#define ENTRY_SHIFT_CORE_H

#include <stdint.h>

/* Overridable so a host harness can record the write sequence without
 * changing what the firmware compiles. */
#ifndef ENTRY_SHIFT_WRITE
#define ENTRY_SHIFT_WRITE(ptr, val) (*(ptr) = (val))
#endif

static inline void entry_shift_bits(
    volatile uint32_t *a_set,
    volatile uint32_t *a_clr,
    volatile uint32_t *c_clr,
    uint32_t col)
{
    ENTRY_SHIFT_WRITE(a_set, (1u << 4) | (1u << 6));
    ENTRY_SHIFT_WRITE(c_clr, (1u << 6) | (1u << 7) | (1u << 8));
    for (uint32_t i = 0u; i <= col; i++) {
        ENTRY_SHIFT_WRITE(a_set, (1u << 5));
        ENTRY_SHIFT_WRITE(a_clr, (1u << 4));
        ENTRY_SHIFT_WRITE(a_clr, (1u << 5));
        for (uint32_t d = 5u; d > 0u; d--) {
            __asm__ volatile("nop" :: "r"(d));
        }
    }
    ENTRY_SHIFT_WRITE(a_clr, (1u << 6));
}

#endif /* ENTRY_SHIFT_CORE_H */
