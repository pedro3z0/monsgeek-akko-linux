/* Host harness for the firmware benchmark accumulator.
 *
 * stdin lines: "R" to reset, or a u32 cycle value.
 * stdout: "R" on reset, else "last min max acc samples".
 *
 * Build: clang -O2 -o bench_harness bench_harness.c
 */
#include <stdio.h>

#include "../firmwares/2304-v309/patch/bench_core.h"

int main(void)
{
    bench_state_t st;
    bench_state_reset(&st);
    char line[64];
    while (fgets(line, sizeof line, stdin)) {
        if (line[0] == 'R') {
            bench_state_reset(&st);
            printf("R\n");
            continue;
        }
        unsigned now;
        if (sscanf(line, "%u", &now) == 1) {
            bench_state_sample(&st, (uint32_t)now);
            printf("%u %u %u %u %u", st.last, st.min, st.max,
                   st.cycles_acc, st.samples);
            for (unsigned i = 0; i < BENCH_HIST_BUCKETS; i++) {
                printf(" %u", st.hist[i]);
            }
            printf("\n");
        }
    }
    return 0;
}
