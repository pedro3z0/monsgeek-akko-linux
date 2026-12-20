/* Host harness for the firmware ADC filter math.
 *
 * Feeds raw ADC samples (one per line on stdin) through the exact header the
 * firmware uses and prints the filtered/reported value per line. The Python
 * model in adc_filter_sim.py should produce identical output for the same
 * stream; scripts/check_adc_model.py does that comparison.
 *
 * argv[1] selects the filter variant (0 shipped, 1 candidate), default 0.
 *
 * Build: clang -O2 -o adc_filter_harness adc_filter_harness.c
 */
#include <stdio.h>
#include <stdlib.h>

#include "../firmwares/2304-v309/patch/adc_filter_core.h"

int main(int argc, char **argv)
{
    uint8_t variant = (argc > 1) ? (uint8_t)atoi(argv[1]) : 0u;
    uint16_t ring[4] = {0, 0, 0, 0};
    int8_t vel = 0;
    uint16_t prev_ema = 0;
    uint16_t last_out = 0;
    unsigned n = 0;
    unsigned sample;
    while (scanf("%u", &sample) == 1) {
        ring[n & 3u] = (uint16_t)sample;
        uint16_t s0 = ring[n & 3u];
        uint16_t s1 = ring[(n - 1u) & 3u];
        uint16_t s2 = ring[(n - 2u) & 3u];
        uint16_t s3 = ring[(n - 3u) & 3u];
        uint16_t shown = adc_filter_step(
            s0, s1, s2, s3, &vel, &prev_ema, &last_out, variant);
        if (getenv("ADC_DEBUG")) {
            fprintf(stderr,
                    "n=%u s=%u,%u,%u,%u vel=%d prev=%u last=%u shown=%u\n",
                    n, s0, s1, s2, s3, vel, prev_ema, last_out, shown);
        }
        printf("%u\n", shown);
        n++;
    }
    return 0;
}
