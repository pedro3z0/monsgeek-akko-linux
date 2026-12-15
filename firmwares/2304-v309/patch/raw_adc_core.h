/* Shared raw ADC ring copy for the FUN60 patch.
 *
 * The per-key ring has eight u16 slots and a rotating index. Diagnostics want
 * the newest sample first, so the copy walks backwards with wrap.
 */
#ifndef RAW_ADC_CORE_H
#define RAW_ADC_CORE_H

#include <stdint.h>

#define RAW_ADC_SAMPLES 8u

static inline void raw_adc_copy(
    volatile uint16_t *out, const volatile uint16_t *ring, uint32_t cbc)
{
    for (uint32_t i = 0u; i < RAW_ADC_SAMPLES; i++) {
        out[i] = ring[(cbc - i) & (RAW_ADC_SAMPLES - 1u)];
    }
}

#endif /* RAW_ADC_CORE_H */
