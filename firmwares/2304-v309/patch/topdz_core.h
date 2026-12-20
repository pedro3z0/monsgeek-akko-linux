/* Shared top-deadzone table access for the FUN60 patch.
 *
 * Stock v309 indexes this table out of bounds for magnetism sub-command 0xFB;
 * the patch keeps its own table and serves it on 0x65/0xE5.
 */
#ifndef TOPDZ_CORE_H
#define TOPDZ_CORE_H

#include <stdint.h>

#define TOPDZ_KEY_COUNT   84u
#define TOPDZ_PAGE_BYTES  28u   /* u16 entries per paged SET page */
#define TOPDZ_GET_KEYS    32u   /* u16 entries per GET page */

/* Apply a SET form. `flag` 0 is the per-key form (page = key index, 2-byte
 * payload); any other value is the paged form (56-byte payload). */
static inline void topdz_apply(
    uint16_t *table, uint8_t flag, uint8_t page, const uint8_t *payload)
{
    if (flag == 0u) {
        if (page < TOPDZ_KEY_COUNT) {
            table[page] = (uint16_t)payload[0] | ((uint16_t)payload[1] << 8);
        }
        return;
    }
    for (uint32_t i = 0u; i < TOPDZ_PAGE_BYTES; i++) {
        uint32_t idx = ((uint32_t)page * TOPDZ_PAGE_BYTES) + i;
        if (idx >= TOPDZ_KEY_COUNT) {
            break;
        }
        table[idx] = (uint16_t)payload[i * 2u]
                   | ((uint16_t)payload[i * 2u + 1u] << 8);
    }
}

/* One u16 of a GET page; positions past the table read zero. */
static inline uint16_t topdz_page_value(const uint16_t *table, uint8_t page, uint8_t i)
{
    uint32_t idx = ((uint32_t)page * TOPDZ_GET_KEYS) + i;
    return (idx < TOPDZ_KEY_COUNT) ? table[idx] : 0u;
}

/* One entry of a GET reply, honouring the same `flag` the SET form uses:
 * flag 0 is the per-key form (`page` is the key index, `i` is ignored), any
 * other value is a 32-entry page. Before this, a per-key GET returned page
 * `key_index`, i.e. keys 32..63 for key 1. */
static inline uint16_t topdz_get_value(
    const uint16_t *table, uint8_t flag, uint8_t page, uint8_t i)
{
    if (flag == 0u) {
        return (page < TOPDZ_KEY_COUNT) ? table[page] : 0u;
    }
    return topdz_page_value(table, page, i);
}

/* Clamp a travel depth (0.01 mm units) to zero below the top deadzone, with
 * Schmitt hysteresis so +/-1 boundary noise cannot toggle the output:
 * enter the deadzone at d <= dz, leave it only above dz + 2.
 *
 * `low` is the per-key Schmitt state (0 = outside, 1 = inside). A zero
 * deadzone is the documented "no top deadzone" setting and is the identity,
 * without leaving a 2-count notch at rest. */
static inline uint16_t topdz_clamp_depth(uint16_t d, uint16_t dz, uint8_t *low)
{
    if (dz == 0u) {
        *low = 0u;
        return d;
    }
    if (*low != 0u) {
        if ((uint32_t)d > (uint32_t)dz + 2u) {
            *low = 0u;
        }
    } else if ((uint32_t)d <= dz) {
        *low = 1u;
    }
    return (*low != 0u) ? 0u : d;
}

#endif /* TOPDZ_CORE_H */
