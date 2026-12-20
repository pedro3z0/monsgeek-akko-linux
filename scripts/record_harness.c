/* Host harness for the on-device recording core.
 *
 * stdin lines:
 *   D <now> <last> <clock>          -> delay in ms
 *   R                              -> reset the event buffer
 *   P <key> <down> <delay>          -> push, print count and the last event
 *   E <max> <prevHex28> <curHex28>  -> edges, print count/edges/new prev
 *   X <count> <idx>                -> one byte of the event stream (0 past count)
 *
 * Build: clang -O2 -o record_harness record_harness.c
 */
#include <stdio.h>
#include <string.h>

#include "../firmwares/2304-v309/patch/record_core.h"

static int nibble(char c)
{
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return 0;
}

static void parse_hex(const char *hex, uint8_t *out, unsigned n)
{
    for (unsigned i = 0; i < n; i++) {
        out[i] = (uint8_t)((nibble(hex[i * 2]) << 4) | nibble(hex[i * 2 + 1]));
    }
}

int main(void)
{
    rec_event_t buf[8];
    uint16_t count = 0;
    rec_edge_state_t edges = {{0}};
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        unsigned now, last, clock, key, down, delay, max;
        char prev_hex[64], cur_hex[64];
        if (line[0] == 'D' && sscanf(line + 1, "%u %u %u", &now, &last, &clock) == 3) {
            printf("%u\n", rec_ms_delta(now, last, clock));
        } else if (line[0] == 'R') {
            count = 0;
            printf("R\n");
        } else if (line[0] == 'P'
                   && sscanf(line + 1, "%u %u %u", &key, &down, &delay) == 3) {
            rec_push(buf, &count, 8, (uint8_t)key, (uint8_t)down, (uint16_t)delay);
            printf("%u", count);
            if (count) {
                printf(" %u %u %u", buf[count - 1].key, buf[count - 1].down,
                       buf[count - 1].delay_ms);
            }
            printf("\n");
        } else if (line[0] == 'E'
                   && sscanf(line + 1, "%u %63s %63s", &max, prev_hex, cur_hex) == 3) {
            uint8_t cur[REC_COLUMNS];
            parse_hex(prev_hex, edges.prev, REC_COLUMNS);
            parse_hex(cur_hex, cur, REC_COLUMNS);
            rec_event_t out[REC_ROWS * REC_COLUMNS];
            uint32_t n = rec_edges(&edges, cur, out, max);
            printf("%u", n);
            for (uint32_t i = 0; i < n; i++) {
                printf(" %u %u %u", out[i].key, out[i].down, out[i].delay_ms);
            }
            printf(" |");
            for (unsigned i = 0; i < REC_COLUMNS; i++) {
                printf("%02x", edges.prev[i]);
            }
            printf("\n");
        } else if (line[0] == 'X'
                   && sscanf(line + 1, "%u %u", &max, &key) == 2) {
            printf("%u\n", rec_read_byte(buf, (uint16_t)max, (uint32_t)key));
        }
    }
    return 0;
}
