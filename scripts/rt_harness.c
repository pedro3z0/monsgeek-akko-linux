/* Host harness for the firmware RT band math.
 *
 * stdin: "act rel rtl" per line (0.01 mm counts). stdout: the computed
 * hysteresis band, using the exact rt_core.h the firmware compiles.
 *
 * Build: clang -O2 -o rt_harness rt_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/rt_core.h"

int main(void)
{
    unsigned act, rel, rtl;
    while (scanf("%u %u %u", &act, &rel, &rtl) == 3) {
        printf("%u\n", std_rt_hysteresis(act, rel, rtl));
    }
    return 0;
}
