/* Host harness for the post-scan suppression predicate.
 *
 * stdin lines: "enabled now pressed hold" (four unsigned values).
 * stdout: "suppress last_activity last_pressed" per line.
 *
 * Build: clang -O2 -o post_gate_harness post_gate_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/post_gate_core.h"

int main(void)
{
    post_gate_state_t st = {0u, 0u, 0u};
    unsigned enabled, now, pressed, hold;
    while (scanf("%u %u %u %u", &enabled, &now, &pressed, &hold) == 4) {
        uint8_t sup = post_gate_suppress(
            &st, (uint8_t)enabled, (uint32_t)now, (uint32_t)pressed, (uint32_t)hold);
        printf("%u %u %u %u\n", sup, st.last_activity, st.last_pressed,
               st.suppressed_last);
    }
    return 0;
}
