/* Host harness for the chained firmware pipeline.
 *
 * Includes adc_filter_core.h, rt_core.h and snaptap_core.h together - the same
 * headers handlers.c uses - and processes raw ADC samples from stdin.
 *
 * argv: <rt|snaptap|stock> <variant> <rtl> [top_dz]
 * stdout per sample:
 *   rt:       depth state action pressed
 *   snaptap:  depth release press clear active armed
 *   stock:    depth pressed peak   (the pass-through relative rule)
 * The first 100 samples are warm-up and print zeros, mirroring
 * scripts/rt_pipeline_sim.py.
 *
 * Build: clang -O2 -o rt_pipeline_harness rt_pipeline_harness.c
 */
#include <stdio.h>
#include <stdlib.h>

#include "../firmwares/2304-v309/patch/adc_filter_core.h"
#include "../firmwares/2304-v309/patch/rt_core.h"
#include "../firmwares/2304-v309/patch/snaptap_core.h"
#include "../firmwares/2304-v309/patch/topdz_core.h"

#define REST_RAW   2166
#define SPAN_RAW   1001
#define SPAN_DEPTH 350
#define ACT        80
#define REL        40
#define WARMUP     100

static uint16_t ring[4];
static unsigned n;
static int8_t vel;
static uint16_t prev_ema;
static uint16_t last_out;

static uint16_t depth_of(unsigned raw, uint8_t variant)
{
    ring[n & 3u] = (uint16_t)raw;
    uint16_t s0 = ring[n & 3u];
    uint16_t s1 = ring[(n - 1u) & 3u];
    uint16_t s2 = ring[(n - 2u) & 3u];
    uint16_t s3 = ring[(n - 3u) & 3u];
    uint16_t filt = adc_filter_step(s0, s1, s2, s3, &vel, &prev_ema, &last_out, variant);
    n++;
    int32_t v = ((int32_t)REST_RAW - (int32_t)filt) * (int32_t)SPAN_DEPTH;
    if (v <= 0) {
        return 0u;
    }
    return (uint16_t)((v + (int32_t)(SPAN_RAW / 2)) / (int32_t)SPAN_RAW);
}

int main(int argc, char **argv)
{
    const char *mode = (argc > 1) ? argv[1] : "rt";
    /* "snaptap" also starts with 's'; the stock mode is "stock". */
    int is_stock = (mode[0] == 's' && mode[1] == 't');
    uint8_t variant = (argc > 2) ? (uint8_t)atoi(argv[2]) : 1u;
    uint8_t rtl = (argc > 3) ? (uint8_t)atoi(argv[3]) : 20u;
    uint8_t top_dz = (argc > 4) ? (uint8_t)atoi(argv[4]) : 0u;
    uint8_t top_low = 0;

    unsigned warm = 0;
    uint8_t state = 0, pressed = 0, armed = 0, active = 0;
    uint16_t peak = 0;
    unsigned raw;
    while (scanf("%u", &raw) == 1) {
        uint16_t d = depth_of(raw, variant);
        d = topdz_clamp_depth(d, top_dz, &top_low);
        if (warm < WARMUP) {
            warm++;
            if (mode[0] == 'r') {
                printf("0 0 0 0\n");
            } else if (is_stock) {
                printf("0 0 0\n");
            } else {
                printf("0 0 0 0 0 0\n");
            }
            continue;
        }
        if (is_stock) {
            /* Same simplified pass-through relative rule as the Python model:
             * press at actuation, release after lifting rtl from the peak. */
            if (pressed != 0u) {
                if (peak >= d && (uint32_t)(peak - d) >= rtl) {
                    pressed = 0u;
                }
                if (d > peak) {
                    peak = d;
                }
            } else if (d >= ACT) {
                pressed = 1u;
                peak = d;
            }
            printf("%u %u %u\n", d, pressed, peak);
        } else if (mode[0] == 'r') {
            rt_step_action_t a = rt_state_step(&state, ACT, REL, rtl, d);
            if (a == RT_STEP_ARM) {
                pressed = 1u;
            } else if (a == RT_STEP_RELEASE) {
                pressed = 0u;
            }
            /* Stock's rest-release path (depth < 0.10 mm) still clears the
             * pressed bit even when a top deadzone hides the band. */
            if (d <= 10u) {
                pressed = 0u;
            }
            printf("%u %u %u %u\n", d, state, (unsigned)a, pressed);
        } else {
            if (d >= ACT) {
                pressed = 1u;
                armed = 1u;
            }
            snaptap_in_t in = {
                .armed = armed,
                .pressed = pressed,
                .d = d,
                .act = ACT,
                .rel = REL,
                .rtl = rtl,
                .top_dz = 0u,
                .partner_valid = 1u,
                .partner_pressed = 1u,
                .partner_active = active,
            };
            snaptap_out_t o = snaptap_step(&in);
            if (o.release_self != 0u) {
                pressed = 0u;
                armed = 0u;
            }
            active = o.partner_active;
            if (o.armed == 0u) {
                armed = 0u;
            }
            printf("%u %u %u %u %u %u\n", d, o.release_self, o.press_partner,
                   o.clear_latch, active, armed);
        }
    }
    return 0;
}
