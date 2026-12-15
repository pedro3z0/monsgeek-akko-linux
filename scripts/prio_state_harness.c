/* Host harness for the firmware Priority Scan canonicalisation.
 *
 * stdin: "mode lo hi" per line (decimal u32 values).
 * stdout: "mode lo hi count k0 k1 ...".
 *
 * Build: clang -O2 -o prio_state_harness prio_state_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/prio_core.h"

int main(void)
{
    unsigned mode, lo, hi;
    while (scanf("%u %u %u", &mode, &lo, &hi) == 3) {
        prio_state_t st = prio_canonicalize((uint8_t)mode, lo, hi);
        printf("%u %u %u %u", st.mode, st.lo, st.hi, st.count);
        for (unsigned i = 0; i < st.count; i++) {
            printf(" %u", st.keys[i]);
        }
        printf("\n");
    }
    return 0;
}
