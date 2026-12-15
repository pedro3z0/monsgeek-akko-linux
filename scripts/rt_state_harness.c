/* Host harness for the firmware bounded-RT state machine.
 *
 * stdin: "act rel rtl depth" per line, one persistent key state.
 * stdout: "state action" per line, using the exact rt_core.h the firmware
 * compiles (action 0 none, 1 arm, 2 disarm, 3 release).
 *
 * Build: clang -O2 -o rt_state_harness rt_state_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/rt_core.h"

int main(void)
{
    uint8_t state = 0;
    unsigned act, rel, rtl, depth;
    while (scanf("%u %u %u %u", &act, &rel, &rtl, &depth) == 4) {
        rt_step_action_t action =
            rt_state_step(&state, act, rel, rtl, depth);
        printf("%u %u\n", state, (unsigned)action);
    }
    return 0;
}
