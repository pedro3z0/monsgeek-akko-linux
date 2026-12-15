/* Host harness for the firmware stuck-key watchdog logic.
 *
 * stdin: one event per line, "pressed raw depth" (depth is the stock table
 * value after its documented <0.20 mm zeroing). stdout: 0/1 release decision
 * per line, using the exact watchdog_core.h the firmware compiles.
 *
 * Build: clang -O2 -o watchdog_harness watchdog_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/watchdog_core.h"

int main(void)
{
    watchdog_state_t st = {0, 0, 0};
    unsigned pressed, raw, depth;
    while (scanf("%u %u %u", &pressed, &raw, &depth) == 3) {
        if (!pressed) {
            wd_learn(&st, (uint16_t)raw, (uint16_t)depth);
            printf("0\n");
        } else {
            printf("%u\n", wd_pressed(&st, (uint16_t)depth, (uint16_t)raw));
        }
    }
    return 0;
}
