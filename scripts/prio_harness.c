/* Host harness for the firmware priority-scan scheduler.
 *
 * stdin: "mask colDone every" per line, one persistent scheduler state.
 * stdout: "nextCol isPrio sweepDone" per line, using the exact prio_core.h
 * the firmware compiles.
 *
 * Build: clang -O2 -o prio_harness prio_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/prio_core.h"

int main(void)
{
    prio_sched_t st = {0, 0, 0, 0};
    unsigned mask, col, every;
    while (scanf("%u %u %u", &mask, &col, &every) == 3) {
        prio_decision_t d = prio_next(
            &st, (uint8_t)col, (uint16_t)mask, (uint8_t)every);
        printf("%u %u %u\n", d.next_col, d.is_prio, d.sweep_done);
    }
    return 0;
}
