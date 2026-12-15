/* Host harness for the firmware SnapTap partner/latch decision.
 *
 * stdin: "armed pressed d act rel rtl topDz partnerValid partnerPressed partnerActive"
 * stdout: "release press clear partnerActive armed"
 *
 * Build: clang -O2 -o snaptap_harness snaptap_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/snaptap_core.h"

int main(void)
{
    unsigned armed, pressed, d, act, rel, rtl, top_dz;
    unsigned partner_valid, partner_pressed, partner_active;
    while (scanf("%u %u %u %u %u %u %u %u %u %u",
                 &armed, &pressed, &d, &act, &rel, &rtl, &top_dz,
                 &partner_valid, &partner_pressed, &partner_active) == 10) {
        snaptap_in_t in = {
            .armed = (uint8_t)armed,
            .pressed = (uint8_t)pressed,
            .d = (uint16_t)d,
            .act = (uint16_t)act,
            .rel = (uint16_t)rel,
            .rtl = (uint16_t)rtl,
            .top_dz = (uint16_t)top_dz,
            .partner_valid = (uint8_t)partner_valid,
            .partner_pressed = (uint8_t)partner_pressed,
            .partner_active = (uint8_t)partner_active,
        };
        snaptap_out_t o = snaptap_step(&in);
        printf("%u %u %u %u %u\n", o.release_self, o.press_partner,
               o.clear_latch, o.partner_active, o.armed);
    }
    return 0;
}
