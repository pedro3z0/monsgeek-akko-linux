/* Host harness for the firmware WS2812 dim transform.
 *
 * stdin: one hex string per line (the DMA bit buffer).
 * stdout: the transformed buffer as hex.
 *
 * Build: clang -O2 -o led_dim_harness led_dim_harness.c
 */
#include <stdio.h>
#include <string.h>

#include "../firmwares/2304-v309/patch/led_dim_core.h"

static int nibble(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return 0;
}

int main(void)
{
    char hex[4096];
    while (scanf("%4095s", hex) == 1) {
        uint8_t buf[2048];
        size_t len = strlen(hex) / 2;
        if (len > sizeof buf) len = sizeof buf;
        for (size_t i = 0; i < len; i++) {
            buf[i] = (uint8_t)((nibble(hex[i * 2]) << 4) | nibble(hex[i * 2 + 1]));
        }
        led_dim_quarter(buf, (uint32_t)len);
        for (size_t i = 0; i < len; i++) {
            printf("%02x", buf[i]);
        }
        printf("\n");
    }
    return 0;
}
