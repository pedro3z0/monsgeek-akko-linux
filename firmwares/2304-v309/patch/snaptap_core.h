/* Shared SnapTap partner/latch decision for the FUN60 patch.
 *
 * SnapTap (SOCD) suppresses a key while its partner is held. When the
 * suppressed key is released, the partner may need a synthetic press, and a
 * latch prevents that press from repeating until the partner is observed up.
 */
#ifndef SNAPTAP_CORE_H
#define SNAPTAP_CORE_H

#include <stdint.h>

#include "rt_core.h"

typedef struct {
    uint8_t armed;
    uint8_t pressed;
    uint16_t d;
    uint16_t act;
    uint16_t rel;
    uint16_t rtl;
    uint16_t top_dz;
    uint8_t partner_valid;
    uint8_t partner_pressed;
    uint8_t partner_active;
} snaptap_in_t;

typedef struct {
    uint8_t release_self;
    uint8_t press_partner;
    uint8_t clear_latch;
    uint8_t partner_active;
    uint8_t armed;
} snaptap_out_t;

static inline snaptap_out_t snaptap_step(const snaptap_in_t *in)
{
    snaptap_out_t out = {
        0u, 0u, 0u, in->partner_active, in->armed,
    };
    if (in->armed == 0u) {
        return out;
    }

    uint32_t d = in->d;
    if (d <= in->top_dz) {
        d = 0u;
    }
    uint32_t h = std_rt_hysteresis(in->act, in->rel, in->rtl);
    uint32_t floor = (in->act > h) ? (in->act - h) : 1u;
    if (d > floor) {
        return out;
    }

    if (in->pressed != 0u) {
        out.release_self = 1u;
        out.clear_latch = 1u;
        if (in->partner_valid != 0u) {
            if (in->partner_pressed != 0u) {
                if (in->partner_active == 0u) {
                    out.press_partner = 1u;
                    out.partner_active = 1u;
                }
            } else {
                /* Partner is up: clear the latch so the next suppression
                 * cycle can re-engage it. */
                out.partner_active = 0u;
            }
        }
    }
    out.armed = 0u;
    return out;
}

#endif /* SNAPTAP_CORE_H */
