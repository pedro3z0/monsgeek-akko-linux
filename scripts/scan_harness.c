/* Host harness for the firmware matrix-scan decisions.
 *
 * stdin lines:
 *   G <col> <row> <disabled> <isPrio> <rowMask>   -> print should_scan
 *   A <col> <scannedMask>                        -> advance ring, print 6 cbc values
 *
 * Build: clang -O2 -o scan_harness scan_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/scan_core.h"

int main(void)
{
    uint8_t cbc[SCAN_KEYS] = {0};
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        unsigned col, row, disabled, is_prio, mask;
        if (line[0] == 'G'
            && sscanf(line + 1, "%u %u %u %u %u",
                      &col, &row, &disabled, &is_prio, &mask) == 5) {
            uint8_t dis[SCAN_KEYS] = {0};
            uint8_t row_mask[SCAN_COLUMNS] = {0};
            if (col * SCAN_ROWS + row < SCAN_KEYS) {
                dis[col * SCAN_ROWS + row] = (uint8_t)disabled;
                row_mask[col] = (uint8_t)mask;
            }
            printf("%u\n", scan_row_should_scan(
                (uint8_t)col, (uint8_t)row, dis, (uint8_t)is_prio, row_mask));
        } else if (line[0] == 'A'
                   && sscanf(line + 1, "%u %u", &col, &mask) == 2) {
            scan_advance_ring(cbc, (uint8_t)col, (uint8_t)mask);
            for (unsigned r = 0; r < SCAN_ROWS; r++) {
                printf("%u%s", cbc[col * SCAN_ROWS + r], r == SCAN_ROWS - 1 ? "\n" : " ");
            }
        }
    }
    return 0;
}
