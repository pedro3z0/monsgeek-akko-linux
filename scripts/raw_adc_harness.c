/* Host harness for the firmware raw ADC ring copy.
 *
 * stdin: "cbc v0 v1 v2 v3 v4 v5 v6 v7" per line.
 * stdout: the eight samples newest-first.
 *
 * Build: clang -O2 -o raw_adc_harness raw_adc_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/raw_adc_core.h"

int main(void)
{
    unsigned cbc, v[RAW_ADC_SAMPLES];
    while (scanf("%u %u %u %u %u %u %u %u %u",
                 &cbc, &v[0], &v[1], &v[2], &v[3], &v[4], &v[5], &v[6], &v[7]) == 9) {
        uint16_t ring[RAW_ADC_SAMPLES];
        uint16_t out[RAW_ADC_SAMPLES];
        for (unsigned i = 0; i < RAW_ADC_SAMPLES; i++) {
            ring[i] = (uint16_t)v[i];
        }
        raw_adc_copy(out, ring, cbc);
        for (unsigned i = 0; i < RAW_ADC_SAMPLES; i++) {
            printf("%u%s", out[i], i == RAW_ADC_SAMPLES - 1 ? "\n" : " ");
        }
    }
    return 0;
}
