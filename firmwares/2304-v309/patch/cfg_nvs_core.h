/* Shared append-only config NVS logic for the FUN60 patch.
 *
 * Records are [header, priorityLo, priorityHi] and, when the header's HAS_TOPDZ
 * bit is set, 42 more words holding the 84 u16 top-deadzone table. The log is
 * scanned from the start; the first 0xFFFFFFFF word ends it.
 */
#ifndef CFG_NVS_CORE_H
#define CFG_NVS_CORE_H

#include <stdint.h>

#define CFG_NVS_MAGIC 0xCA5E0000u

/* Payload words are stored XORed so a legitimate value can never equal the
 * erased-flash sentinel 0xFFFFFFFF. The priority key list is padded with 0xFF,
 * so e.g. a mode-3 list with fewer than five keys has hi == 0xFFFFFFFF; written
 * verbatim, that word stays erased and the record looks torn on the next boot.
 * The canonical priority payload only contains key indices (< 84) or 0xFF
 * padding / sparse mask bits, so XORing it can never produce 0xFFFFFFFF. */
#define CFG_NVS_XOR   0xA5A5A5A5u
#define CFG_NVS_ENC   (1u << 2)   /* bit 2 of the header word: payload is XORed */
/* Bit 3 extends the record with the top-deadzone table. Old records have it
 * clear and stay exactly three words, so an existing log still parses. */
#define CFG_NVS_HAS_TOPDZ (1u << 3)

#define CFG_NVS_TOPDZ_KEYS  84u
#define CFG_NVS_TOPDZ_WORDS ((CFG_NVS_TOPDZ_KEYS + 1u) / 2u)

typedef struct {
    uint8_t turbo;
    uint8_t rt;
    uint8_t prio_mode;
    uint32_t lo;
    uint32_t hi;
    uint16_t top_dz[CFG_NVS_TOPDZ_KEYS];
} cfg_nvs_t;

typedef struct {
    uint32_t slot;
    uint8_t erase;   /* the tail cannot hold a record: erase and reuse 0 */
} cfg_nvs_slot_t;

static inline uint32_t cfg_nvs_pack(uint8_t turbo, uint8_t rt, uint8_t prio_mode)
{
    return CFG_NVS_MAGIC | CFG_NVS_ENC
         | (((uint32_t)prio_mode & 0xFFu) << 8)
         | (((uint32_t)(rt & 3u)) << 4)
         | (uint32_t)(turbo & 3u);
}

static inline uint32_t cfg_nvs_pack_top(
    uint8_t turbo, uint8_t rt, uint8_t prio_mode, uint8_t has_top)
{
    return cfg_nvs_pack(turbo, rt, prio_mode)
         | (has_top != 0u ? CFG_NVS_HAS_TOPDZ : 0u);
}

static inline uint32_t cfg_nvs_encode_payload(uint32_t v)
{
    return v ^ CFG_NVS_XOR;
}

/* Header word -> record length in words (header + payload). */
static inline uint32_t cfg_nvs_record_words(uint32_t header)
{
    return 3u + (((header & CFG_NVS_HAS_TOPDZ) != 0u) ? CFG_NVS_TOPDZ_WORDS : 0u);
}

/* A record is complete only when every payload word is programmed. Encoded
 * payloads never equal 0xFFFFFFFF, so an erased word means a torn write. */
static inline uint8_t cfg_nvs_record_complete(
    const uint32_t *words, uint32_t count, uint32_t i)
{
    uint32_t n = cfg_nvs_record_words(words[i]);
    if ((i + n) > count) {
        return 0u;
    }
    for (uint32_t k = 1u; k < n; k++) {
        if (words[i + k] == 0xFFFFFFFFu) {
            return 0u;
        }
    }
    return 1u;
}

/* The RT flavour is a 2-bit wire field but only 0..2 are engines. Normalise it
 * in one place: masking with one bit turned a stored 2 (relative) into 0
 * (bounded) on the next boot, silently changing the engine after a power cycle. */
static inline uint8_t cfg_nvs_rt_flavour(uint8_t rt)
{
    return (rt <= 2u) ? rt : 0u;
}

/* Parse the log. A record with an erased trailing word is a torn write from a
 * power loss and is ignored rather than accepted as valid data. A record
 * without HAS_TOPDZ resets the top-deadzone table to zero, so a later "clear"
 * record wins over an earlier table. */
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
            && cfg_nvs_record_complete(words, count, i)) {
            uint8_t tv = (uint8_t)(w & 3u);
            out.turbo = (tv <= 2u) ? tv : 2u;
            uint8_t rtv = (uint8_t)((w >> 4) & 3u);
            out.rt = (rtv > 2u) ? 0u : rtv;
            out.prio_mode = (uint8_t)((w >> 8) & 0xFFu);
            uint32_t lo = words[i + 1u];
            uint32_t hi = words[i + 2u];
            if ((w & CFG_NVS_ENC) != 0u) {
                lo ^= CFG_NVS_XOR;
                hi ^= CFG_NVS_XOR;
            }
            out.lo = lo;
            out.hi = hi;
            for (uint32_t k = 0u; k < CFG_NVS_TOPDZ_KEYS; k++) {
                out.top_dz[k] = 0u;
            }
            if ((w & CFG_NVS_HAS_TOPDZ) != 0u) {
                for (uint32_t j = 0u; j < CFG_NVS_TOPDZ_WORDS; j++) {
                    uint32_t v = words[i + 3u + j];
                    if ((w & CFG_NVS_ENC) != 0u) {
                        v ^= CFG_NVS_XOR;
                    }
                    out.top_dz[j * 2u] = (uint16_t)v;
                    out.top_dz[(j * 2u) + 1u] = (uint16_t)(v >> 16);
                }
            }
            i += cfg_nvs_record_words(w);
        } else {
            i += 1u;
        }
    }
    return out;
}

/* Next append position for a record of `need` words, or slot 0 with erase=1
 * when the tail is torn or has fewer than `need` free words.
 *
 * Appending at the erased third word of a torn record would make that record
 * look complete (its hi word becomes the new magic), so a torn record forces
 * an erase instead. */
static inline cfg_nvs_slot_t cfg_nvs_next_slot(
    const uint32_t *words, uint32_t count, uint32_t need)
{
    for (uint32_t i = 0u; i < count; ) {
        if (words[i] == 0xFFFFFFFFu) {
            if ((i + need) > count) {
                break;
            }
            /* A power loss during the page erase can leave an erased hole in
             * front of still-programmed old words. Appending at the hole would
             * make the parser walk past the new record into those stale
             * records, which would then override it on the next boot. Only
             * append when the whole tail is really erased; otherwise erase. */
            for (uint32_t k = i; k < count; k++) {
                if (words[k] != 0xFFFFFFFFu) {
                    cfg_nvs_slot_t dirty_tail = {0u, 1u};
                    return dirty_tail;
                }
            }
            cfg_nvs_slot_t free_slot = {i, 0u};
            return free_slot;
        }
        if ((words[i] & 0xFFFF0000u) == CFG_NVS_MAGIC) {
            if (!cfg_nvs_record_complete(words, count, i)) {
                cfg_nvs_slot_t torn = {0u, 1u};
                return torn;
            }
            i += cfg_nvs_record_words(words[i]);
        } else {
            i += 1u;
        }
    }
    cfg_nvs_slot_t full = {0u, 1u};
    return full;
}

#endif /* CFG_NVS_CORE_H */
