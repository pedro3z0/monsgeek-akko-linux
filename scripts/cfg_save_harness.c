/* Host harness for the deferred config-save decision.
 *
 * stdin lines: "dirty delay host_gone pressed" (four unsigned values).
 * stdout: "action dirty delay" per line.
 *
 * Build: clang -O2 -o cfg_save_harness cfg_save_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/cfg_save_core.h"

int main(void)
{
    unsigned dirty, delay, suspended, pressed;
    while (scanf("%u %u %u %u", &dirty, &delay, &suspended, &pressed) == 4) {
        cfg_save_state_t st = {
            (uint8_t)(dirty != 0u), (uint32_t)delay,
        };
        cfg_save_action_t action = cfg_save_step(
            &st, (uint8_t)(suspended != 0u), (uint8_t)(pressed != 0u));
        printf("%u %u %u\n", (unsigned)action, st.dirty, st.delay);
    }
    return 0;
}
