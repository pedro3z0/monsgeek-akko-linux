/* Host harness for the firmware entry column shift sequence.
 *
 * Records every GPIO write instead of touching hardware, then replays them as
 * PA4=data, PA5=clock, PA6=latch and checks that col+1 clocks leave exactly
 * bit `col` set, with the latch pulsed.
 *
 * Build: clang -O2 -o entry_shift_harness entry_shift_harness.c
 */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

static uint32_t regs[3];
static unsigned log_reg[4096];
static uint32_t log_val[4096];
static int log_n;

static void record(volatile uint32_t *reg, uint32_t value)
{
    log_reg[log_n] = (unsigned)(reg - regs);
    log_val[log_n] = value;
    log_n++;
}

#define ENTRY_SHIFT_WRITE(ptr, val) record((ptr), (val))
#include "../firmwares/2304-v309/patch/entry_shift_core.h"
#undef ENTRY_SHIFT_WRITE

int main(void)
{
    for (uint32_t col = 0; col < 14; col++) {
        log_n = 0;
        entry_shift_bits(&regs[0], &regs[1], &regs[2], col);

        uint32_t level = 0;
        uint32_t sr = 0;
        int clock = 0;
        int latch_seen = 0;
        for (int i = 0; i < log_n; i++) {
            if (log_reg[i] == 0) {
                level |= log_val[i];
            } else if (log_reg[i] == 1) {
                level &= ~log_val[i];
            }
            int new_clock = (int)((level >> 5) & 1u);
            if (!clock && new_clock) {
                sr = (sr << 1) | ((level >> 4) & 1u);
            }
            clock = new_clock;
            if (((level >> 6) & 1u) != 0u) {
                latch_seen = 1;
            }
        }
        printf("col %2u -> shift 0x%04x latch %d/%u\n",
               col, sr, latch_seen, (level >> 6) & 1u);
        assert(sr == (1u << col));
        assert(latch_seen != 0);
        assert(((level >> 6) & 1u) == 0u);
    }
    printf("entry shift model check: OK (14 columns, one-hot shift register)\n");
    return 0;
}
