/* Shared WS2812 quarter-brightness transform for the FUN60 patch.
 *
 * The LED DMA buffer stores one byte per WS2812 bit: 0xF0 = 1, 0xC0 = 0, in
 * eight-byte channels (MSB first). Dimming shifts each channel right by two
 * bits and keeps a one-bit floor so a lit channel never becomes fully dark.
 */
#ifndef LED_DIM_CORE_H
#define LED_DIM_CORE_H

#include <stdint.h>

#define WS2812_BIT_ON  0xF0u
#define WS2812_BIT_OFF 0xC0u

static inline void led_dim_quarter(uint8_t *buf, uint32_t len)
{
    for (uint32_t ch = 0u; ch + 8u <= len; ch += 8u) {
        uint8_t *c = buf + ch;
        uint8_t any_lit = 0u;
        for (int i = 0; i < 8; i++) {
            if (c[i] != WS2812_BIT_OFF) {
                any_lit = 1u;
                break;
            }
        }
        for (int i = 7; i >= 2; i--) {
            c[i] = c[i - 2];
        }
        c[0] = WS2812_BIT_OFF;
        c[1] = WS2812_BIT_OFF;
        /* Floor at value 1 only when the shifted value is fully dark. The old
         * check looked at just the low two bits, so e.g. 16 -> 5 instead of 4,
         * and its bit-1 floor made the dimmest levels non-monotonic. */
        uint8_t still_lit = 0u;
        for (int i = 0; i < 8; i++) {
            if (c[i] != WS2812_BIT_OFF) {
                still_lit = 1u;
                break;
            }
        }
        if (any_lit != 0u && still_lit == 0u) {
            c[7] = WS2812_BIT_ON;
        }
    }
}

#endif /* LED_DIM_CORE_H */
