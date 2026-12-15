/* Shared GET_PATCH_INFO (0xE7) payload encoding for the FUN60 patch.
 *
 * Layout from cmd_buf[3]:
 *   [0]=0xCA [1]=0xFE [2]=version [3]=capsLo [4]=capsHi
 *   [5..8]="MONS" [9..12]="MOD\0"
 */
#ifndef PATCH_INFO_CORE_H
#define PATCH_INFO_CORE_H

#include <stdint.h>

#define PATCH_INFO_MAGIC_HI 0xCAu
#define PATCH_INFO_MAGIC_LO 0xFEu
#define PATCH_INFO_NAME     "MONSMOD"
#define PATCH_INFO_LEN      (5u + 8u)

static inline void patch_info_encode(
    uint8_t *out, uint8_t version, uint16_t capabilities)
{
    out[0] = PATCH_INFO_MAGIC_HI;
    out[1] = PATCH_INFO_MAGIC_LO;
    out[2] = version;
    out[3] = (uint8_t)(capabilities & 0xFFu);
    out[4] = (uint8_t)((capabilities >> 8) & 0xFFu);
    for (uint32_t i = 0u; i < 8u; i++) {
        out[5u + i] = (uint8_t)PATCH_INFO_NAME[i]; /* includes the NUL */
    }
}

#endif /* PATCH_INFO_CORE_H */
