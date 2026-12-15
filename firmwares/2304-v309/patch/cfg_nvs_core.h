/* Shared append-only config NVS logic for the FUN60 patch.
 *
 * Three-word records: [magic|prio|rt|turbo, priorityLo, priorityHi].
 * The log is scanned from the start; the first 0xFFFFFFFF word ends it.
 */
#ifndef CFG_NVS_CORE_H
#define CFG_NVS_CORE_H

#include <stdint.h>

#define CFG_NVS_MAGIC 0xCA5E0000u

typedef struct {
    uint8_t turbo;
    uint8_t rt;
    uint8_t prio_mode;
    uint32_t lo;
    uint32_t hi;
} cfg_nvs_t;

typedef struct {
    uint32_t slot;
    uint8_t erase;   /* the tail cannot hold a record: erase and reuse 0 */
} cfg_nvs_slot_t;

static inline uint32_t cfg_nvs_pack(uint8_t turbo, uint8_t rt, uint8_t prio_mode)
{
    return CFG_NVS_MAGIC
         | (((uint32_t)prio_mode & 0xFFu) << 8)
         | (((uint32_t)(rt & 3u)) << 4)
         | (uint32_t)(turbo & 3u);
}

/* The RT flavour is a 2-bit wire field but only 0..2 are engines. Normalise it
 * in one place: masking with one bit turned a stored 2 (relative) into 0
 * (bounded) on the next boot, silently changing the engine after a power cycle. */
static inline uint8_t cfg_nvs_rt_flavour(uint8_t rt)
{
    return (rt <= 2u) ? rt : 0u;
}

/* Parse the log. A record with an erased trailing word is a torn write from a
 * power loss and is ignored rather than accepted as valid data. */
static inline cfg_nvs_t cfg_nvs_parse(
    const uint32_t *words, uint32_t count, cfg_nvs_t defaults)
{
    cfg_nvs_t out = defaults;
    for (uint32_t i = 0u; i < count; ) {
        uint32_t w = words[i];
        if (w == 0xFFFFFFFFu) {
            break;
        }
        if ((w & 0xFFFF0000u) == CFG_NVS_MAGIC
            && (i + 2u) < count
            && words[i + 1u] != 0xFFFFFFFFu
            && words[i + 2u] != 0xFFFFFFFFu) {
            uint8_t tv = (uint8_t)(w & 3u);
            out.turbo = (tv <= 2u) ? tv : 2u;
            uint8_t rtv = (uint8_t)((w >> 4) & 3u);
            out.rt = (rtv > 2u) ? 0u : rtv;
            out.prio_mode = (uint8_t)((w >> 8) & 0xFFu);
            out.lo = words[i + 1u];
            out.hi = words[i + 2u];
            i += 3u;
        } else {
            i += 1u;
        }
    }
    return out;
}

/* Next append position, or slot 0 with erase=1 when the tail is torn or has
 * fewer than three free words.
 *
 * Appending at the erased third word of a torn record would make that record
 * look complete (its hi word becomes the new magic), so a torn record forces
 * an erase instead. */
static inline cfg_nvs_slot_t cfg_nvs_next_slot(const uint32_t *words, uint32_t count)
{
    for (uint32_t i = 0u; i < count; ) {
        if (words[i] == 0xFFFFFFFFu) {
            if ((i + 3u) > count) {
                break;
            }
            cfg_nvs_slot_t free_slot = {i, 0u};
            return free_slot;
        }
        if ((words[i] & 0xFFFF0000u) == CFG_NVS_MAGIC) {
            if ((i + 2u) >= count
                || words[i + 1u] == 0xFFFFFFFFu
                || words[i + 2u] == 0xFFFFFFFFu) {
                cfg_nvs_slot_t torn = {0u, 1u};
                return torn;
            }
            i += 3u;
        } else {
            i += 1u;
        }
    }
    cfg_nvs_slot_t full = {0u, 1u};
    return full;
}

#endif /* CFG_NVS_CORE_H */
