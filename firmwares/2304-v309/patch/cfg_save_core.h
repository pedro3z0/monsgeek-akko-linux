/* Shared decision for the deferred config save.
 *
 * A flash page erase takes tens of milliseconds with interrupts disabled, so
 * the save is postponed while the keyboard is in use. A burst of vendor SETs
 * keeps re-arming the delay; a held key does too. A USB host that is gone
 * (suspend or disconnect) is the exception: there is no keystroke for the
 * erase to swallow, so the pending record is flushed immediately.
 */
#ifndef CFG_SAVE_CORE_H
#define CFG_SAVE_CORE_H

#include <stdint.h>

/* Column passes to wait after the last SET (~71 ms at 28 kHz). Longer than
 * the vendor app's 30 ms inter-command gap, so one table write coalesces. */
#define CFG_SAVE_IDLE_RESCAN 2000u

typedef enum {
    CFG_SAVE_NONE = 0,   /* nothing pending */
    CFG_SAVE_DEFER,     /* keep waiting */
    CFG_SAVE_NOW,       /* caller should call save_config_to_flash() */
} cfg_save_action_t;

typedef struct {
    uint8_t dirty;
    uint32_t delay;
} cfg_save_state_t;

/* One scan tick. `host_gone` is USB suspend or disconnect, `pressed` is "any
 * key held". Returns the action and updates the state in place. */
static inline cfg_save_action_t cfg_save_step(
    cfg_save_state_t *st, uint8_t host_gone, uint8_t pressed)
{
    if (st->dirty == 0u) {
        return CFG_SAVE_NONE;
    }
    if (host_gone != 0u) {
        st->dirty = 0u;
        st->delay = 0u;
        return CFG_SAVE_NOW;
    }
    if (st->delay > 0u) {
        st->delay--;
    }
    if (st->delay != 0u) {
        return CFG_SAVE_DEFER;
    }
    if (pressed != 0u) {
        st->delay = CFG_SAVE_IDLE_RESCAN;
        return CFG_SAVE_DEFER;
    }
    st->dirty = 0u;
    return CFG_SAVE_NOW;
}

#endif /* CFG_SAVE_CORE_H */
