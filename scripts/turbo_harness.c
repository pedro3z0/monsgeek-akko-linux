/* Host harness for the firmware Turbo LED latch state machine.
 *
 * stdin lines:
 *   A <mode>       apply turbo mode
 *   D <usb> <lit>  one DMA-copy opportunity
 *   W              LED effect/memset allowed?
 *   I              indicator overlay allowed?
 * stdout: "mode latch wait" for A/D, one value for W/I.
 *
 * Build: clang -O2 -o turbo_harness turbo_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/turbo_core.h"

int main(void)
{
    turbo_state_t st = {0, 0, 0};
    turbo_usb_t usb = {0};
    char line[128];
    while (fgets(line, sizeof line, stdin)) {
        unsigned a, b;
        if (line[0] == 'A' && sscanf(line + 1, "%u", &a) == 1) {
            turbo_apply(&st, (uint8_t)a);
            printf("%u %u %u\n", st.mode, st.latch, st.wait);
        } else if (line[0] == 'D' && sscanf(line + 1, "%u %u", &a, &b) == 2) {
            turbo_action_t act = turbo_dma_step(&st, (uint8_t)a, (uint8_t)b);
            printf("%u %u %u\n", (unsigned)act, st.latch, st.wait);
        } else if (line[0] == 'U' && sscanf(line + 1, "%u %u", &a, &b) == 2) {
            printf("%u\n", turbo_usb_relatch(&usb, (uint8_t)a, (uint8_t)b));
        } else if (line[0] == 'W') {
            printf("%u\n", turbo_led_work_allowed(&st));
        } else if (line[0] == 'I') {
            printf("%u\n", turbo_indicator_allowed(&st));
        }
    }
    return 0;
}
