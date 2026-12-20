/* Host harness for the combined Turbo latch + WS2812 dim path.
 *
 * stdin lines:
 *   A <mode>          apply Turbo mode
 *   F <usb> <seed>    one DMA-copy opportunity with a generated source frame
 *   U <active> <mode> USB state edge (relatches and re-applies on 0 -> 1)
 *   W                 LED effect/memset allowed?
 * stdout:
 *   A: "A mode latch wait"
 *   F: "F action latch wait hash"   (hash = FNV-1a of the persistent dst buffer)
 *   U: "U relatch mode latch wait"
 *   W: "W allowed"
 *
 * Build: clang -O2 -o turbo_led_harness turbo_led_harness.c
 */
#include <stdio.h>
#include <string.h>

#include "../firmwares/2304-v309/patch/led_dim_core.h"
#include "../firmwares/2304-v309/patch/turbo_core.h"

#define CHANNELS 8u
#define LEN      (CHANNELS * 8u)

static uint32_t fnv(const uint8_t *p, unsigned n)
{
    uint32_t h = 2166136261u;
    for (unsigned i = 0; i < n; i++) {
        h ^= p[i];
        h *= 16777619u;
    }
    return h;
}

static void make_src(uint8_t *src, unsigned seed)
{
    for (unsigned ch = 0; ch < CHANNELS; ch++) {
        uint8_t v = (uint8_t)((seed * (ch + 1u)) & 0xFFu);
        for (unsigned k = 0; k < 8u; k++) {
            src[ch * 8u + k] = ((v >> (7u - k)) & 1u)
                ? WS2812_BIT_ON : WS2812_BIT_OFF;
        }
    }
}

int main(void)
{
    turbo_state_t st = {0, 0, 0};
    turbo_usb_t usb = {0};
    uint8_t dst[LEN];
    memset(dst, WS2812_BIT_OFF, sizeof dst);
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        unsigned a, b;
        if (line[0] == 'A' && sscanf(line + 1, "%u", &a) == 1) {
            turbo_apply(&st, (uint8_t)a);
            printf("A %u %u %u\n", st.mode, st.latch, st.wait);
        } else if (line[0] == 'F' && sscanf(line + 1, "%u %u", &a, &b) == 2) {
            uint8_t src[LEN];
            make_src(src, b);
            uint8_t lit = 0;
            for (unsigned i = 0; i < LEN; i++) {
                if (src[i] != WS2812_BIT_OFF) {
                    lit = 1;
                    break;
                }
            }
            turbo_action_t act = turbo_dma_step(&st, (uint8_t)a, lit);
            if (act == TURBO_ACTION_COPY || act == TURBO_ACTION_COPY_DIM) {
                memcpy(dst, src, LEN);
            }
            if (act == TURBO_ACTION_COPY_DIM) {
                led_dim_quarter(dst, LEN);
            }
            printf("F %u %u %u %u\n", (unsigned)act, st.latch, st.wait,
                   fnv(dst, LEN));
        } else if (line[0] == 'U' && sscanf(line + 1, "%u %u", &a, &b) == 2) {
            uint8_t rel = turbo_usb_relatch(&usb, (uint8_t)a, (uint8_t)b);
            if (rel) {
                turbo_apply(&st, (uint8_t)b);
            }
            printf("U %u %u %u %u\n", rel, st.mode, st.latch, st.wait);
        } else if (line[0] == 'W') {
            printf("W %u\n", turbo_led_work_allowed(&st));
        }
    }
    return 0;
}
