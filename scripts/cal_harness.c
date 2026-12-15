/* Host harness for the firmware calibration-latch sampler.
 *
 * stdin lines:
 *   S <col> <v0> <v1> <v2> <v3> <v4> <v5>   sample one column
 *   P <page>                               read one 32-entry GET page
 * stdout:
 *   S: the six latched peaks for that column
 *   P: 32 latched values (zero past the 84-entry table)
 *
 * Build: clang -O2 -o cal_harness cal_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/cal_latch_core.h"

int main(void)
{
    cal_latch_t st = {{0}, 0};
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        unsigned col, v[6], page;
        if (line[0] == 'S'
            && sscanf(line + 1, "%u %u %u %u %u %u %u",
                      &col, &v[0], &v[1], &v[2], &v[3], &v[4], &v[5]) == 7) {
            uint16_t table[CAL_KEY_COUNT] = {0};
            for (unsigned r = 0; r < 6; r++) {
                table[col * 6u + r] = (uint16_t)v[r];
            }
            cal_latch_sample(&st, table, (uint8_t)col);
            for (unsigned r = 0; r < 6; r++) {
                printf("%u%s", st.peak[col * 6u + r], r == 5 ? "\n" : " ");
            }
        } else if (line[0] == 'P' && sscanf(line + 1, "%u", &page) == 1) {
            uint16_t out[32];
            cal_latch_fill_page(&st, (uint8_t)page, out, 32);
            for (unsigned i = 0; i < 32; i++) {
                printf("%u%s", out[i], i == 31 ? "\n" : " ");
            }
        }
    }
    return 0;
}
