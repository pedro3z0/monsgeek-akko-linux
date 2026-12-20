/* Host harness for the firmware top-deadzone table access.
 *
 * stdin lines:
 *   S <flag> <page> <hex payload up to 56 bytes>   apply SET
 *   G <flag> <page> <index>                        read one GET entry
 *   C <dz> <low> <depth>                           one Schmitt clamp step
 * stdout: "OK" per SET, the u16 value per GET, "out low" per C.
 *
 * Build: clang -O2 -o topdz_harness topdz_harness.c
 */
#include <stdio.h>
#include <string.h>

#include "../firmwares/2304-v309/patch/topdz_core.h"

static int hex_nibble(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return 0;
}

int main(void)
{
    uint16_t table[TOPDZ_KEY_COUNT] = {0};
    char line[512];
    while (fgets(line, sizeof line, stdin)) {
        unsigned flag, page, index;
        char hex[256];
        if (sscanf(line, "S %u %u %255s", &flag, &page, hex) == 3) {
            uint8_t payload[TOPDZ_PAGE_BYTES * 2] = {0};
            size_t len = strlen(hex) / 2;
            if (len > sizeof payload) len = sizeof payload;
            for (size_t i = 0; i < len; i++) {
                payload[i] = (uint8_t)((hex_nibble(hex[i * 2]) << 4)
                                       | hex_nibble(hex[i * 2 + 1]));
            }
            topdz_apply(table, (uint8_t)flag, (uint8_t)page, payload);
            printf("OK\n");
        } else if (sscanf(line, "G %u %u %u", &flag, &page, &index) == 3) {
            printf("%u\n", topdz_get_value(
                table, (uint8_t)flag, (uint8_t)page, (uint8_t)index));
        } else if (sscanf(line, "C %u %u %u", &page, &index, &flag) == 3) {
            uint8_t low = (uint8_t)index;
            uint16_t out = topdz_clamp_depth((uint16_t)flag, (uint16_t)page, &low);
            printf("%u %u\n", out, low);
        }
    }
    return 0;
}
