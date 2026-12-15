/* Host harness for the firmware GET_PATCH_INFO payload.
 *
 * stdin: "version caps" per line. stdout: 13 payload bytes as hex.
 *
 * Build: clang -O2 -o patch_info_harness patch_info_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/patch_info_core.h"

int main(void)
{
    unsigned version, caps;
    while (scanf("%u %u", &version, &caps) == 2) {
        uint8_t out[PATCH_INFO_LEN];
        patch_info_encode(out, (uint8_t)version, (uint16_t)caps);
        for (unsigned i = 0; i < PATCH_INFO_LEN; i++) {
            printf("%02x", out[i]);
        }
        printf("\n");
    }
    return 0;
}
