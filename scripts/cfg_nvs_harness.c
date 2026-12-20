/* Host harness for the firmware config NVS parser/writer.
 *
 * stdin: repeated "<count>" followed by <count> hex words.
 * stdout: "turbo rt prio lo hi topHash slot erase rtFlavour" per case.
 *
 * The append length alternates with the case length so both the short and the
 * top-deadzone-extended record sizes are exercised.
 *
 * Build: clang -O2 -o cfg_nvs_harness cfg_nvs_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/cfg_nvs_core.h"

#define MAX_WORDS 512

static uint32_t top_hash(const cfg_nvs_t *cfg)
{
    uint32_t h = 2166136261u;
    for (uint32_t i = 0; i < CFG_NVS_TOPDZ_KEYS; i++) {
        h ^= cfg->top_dz[i];
        h *= 16777619u;
    }
    return h;
}

int main(void)
{
    uint32_t words[MAX_WORDS];
    unsigned count;
    while (scanf("%u", &count) == 1) {
        if (count > MAX_WORDS) count = MAX_WORDS;
        for (unsigned i = 0; i < count; i++) {
            unsigned v;
            if (scanf("%x", &v) != 1) return 1;
            words[i] = (uint32_t)v;
        }
        cfg_nvs_t defaults = {2u, 0u, 0u, 0u, 0u};
        cfg_nvs_t cfg = cfg_nvs_parse(words, count, defaults);
        uint32_t need = 3u + ((count & 1u) ? CFG_NVS_TOPDZ_WORDS : 0u);
        cfg_nvs_slot_t slot = cfg_nvs_next_slot(words, count, need);
        printf("%u %u %u %u %u %u %u %u %u\n", cfg.turbo, cfg.rt, cfg.prio_mode,
               cfg.lo, cfg.hi, top_hash(&cfg), slot.slot, slot.erase,
               cfg_nvs_rt_flavour(cfg.rt));
    }
    /* Exhaustive normalisation table, checked against the Python mirror. */
    for (unsigned v = 0; v < 256; v++) {
        printf("%u%c", cfg_nvs_rt_flavour((uint8_t)v), v == 255 ? '\n' : ' ');
    }
    return 0;
}
