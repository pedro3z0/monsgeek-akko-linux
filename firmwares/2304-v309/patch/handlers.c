/*
 * handlers.c — Standard RT & Extension patch for MonsGeek FUN60 Pro (dev_id 2304, fw v309)
 *
 * Provides two hooks:
 *   1. handle_rt_eval (filter on rt_eval_per_key @ 0x08001FE8):
 *      When g_rt_flavour == 0 (traditional / standard RT):
 *        Checks if current travel depth d has risen above the actuation threshold act.
 *        If d < act: disarms RT by clearing bit key_idx in [state_base + 0x834],
 *        resets cumulative displacement tracker, and returns 1 (skip original CRT logic).
 *        If d >= act: returns 0 (let original firmware handle downward firing).
 *      When g_rt_flavour == 1 (continuous RT / CRT):
 *        Returns 0 (passes through to original firmware CRT logic unmodified).
 *
 *   2. handle_vendor_cmd (filter on vendor_command_dispatch @ 0x08011BF8):
 *      Intercepts vendor commands before the stock switch table:
 *        - 0xE7: GET_PATCH_INFO — returns magic 0xCAFE, version 1, capability standard_rt
 *        - 0x1F: SET_RTMODE     — sets g_rt_flavour (0 = traditional, 1 = continuous)
 *        - 0x9F: GET_RTMODE     — returns current g_rt_flavour in byte 1 of response payload
 *      All other commands return 0 (passthrough to original firmware dispatch).
 */

#include <stdint.h>

/* ── Linker-provided BSS boundaries ─────────────────────────────────────── */

extern uint8_t __patch_bss_start[];
extern uint8_t __patch_bss_end[];

static void zero_patch_bss(void) {
    for (uint8_t *p = __patch_bss_start; p < __patch_bss_end; p++)
        *p = 0;
}

/* ── Patch State (stored in PATCH_SRAM .bss) ─────────────────────────────── */

static uint8_t patch_initialized;

/* Rapid Trigger flavor:
 *   0 = traditional / standard RT (disarm when travel rises above actuation) [DEFAULT]
 *   1 = continuous RT (CRT: stock behavior)
 */
static uint8_t g_rt_flavour;

/* ── Firmware Constants ─────────────────────────────────────────────────── */

/* Real FUN60 Pro v309 Mode 0 / Rapid Trigger engine (confirmed at 0x0800E26C / 0x0800E560):
 *   0x200028BC (u8):  current key mode byte (0x80 bit = RT enabled, low 3 bits = base mode)
 *   0x200028C0 (u32): current key actuation (press) threshold
 *   0x200028C4 (u32): current key release threshold
 *   0x200047B8 (u32): current key travel depth d (0..400, 0.01mm/unit)
 *   0x2000201C + col*12 + row*2 + 0x2B4 (u16): per-key RT armed state (0=disarmed, 1=armed)
 *   0x20005E3C[col] & (1 << row): per-key active pressed state
 */
#define KEY_MODE_ADDR       ((volatile uint8_t  *)0x200028BCu)
#define KEY_ACT_ADDR        ((volatile uint32_t *)0x200028C0u)
#define KEY_REL_ADDR        ((volatile uint32_t *)0x200028C4u)
#define KEY_DEPTH_ADDR      ((volatile uint32_t *)0x200047B8u)
#define RT_SLOT_BASE        0x2000201Cu
#define RT_ARMED_OFF        0x2B4u
#define KEY_PRESSED_BITMAP  ((volatile uint8_t  *)0x20005E3Cu)

typedef void (*fn_key_event_t)(uint8_t col, uint32_t row, uint32_t zero, uint32_t pressed);
#define FN_KEY_EVENT        ((fn_key_event_t)0x08010A45u)   /* +1 = Thumb bit */

/* Anti-chatter hysteresis below actuation when release >= actuation (0.05mm = 5 counts) */
#define STD_RT_HYST_COUNTS  5u
#define STD_RT_MIN_FLOOR    10u

/* Vendor command buffer in SRAM (confirmed from literal pool at 0x08011FF8) */
#define VENDOR_CMD_BUF      ((volatile uint8_t *)0x20006d14)

/* ── Rapid Trigger Evaluation Hook ───────────────────────────────────────── */

int handle_rt_eval(uint32_t row, uint32_t col) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    if (g_rt_flavour != 0u) {
        return 0;   /* Continuous RT: stock firmware CRT behavior unmodified */
    }

    if (row >= 8u || col >= 16u) {
        return 0;
    }

    /* Only apply Standard RT disarm to Normal base mode with RT flag (0x80) enabled */
    uint8_t mode = *KEY_MODE_ADDR;
    if ((mode & 0x87u) != 0x80u) {
        return 0;
    }

    uint32_t slot_off = (col * 12u) + (row * 2u);
    volatile uint16_t *rt_armed_ptr =
        (volatile uint16_t *)(RT_SLOT_BASE + slot_off + RT_ARMED_OFF);

    if (*rt_armed_ptr == 0u) {
        return 0;
    }

    uint32_t d   = *KEY_DEPTH_ADDR;
    uint32_t act = *KEY_ACT_ADDR;
    uint32_t rel = *KEY_REL_ADDR;

    uint32_t disarm_floor;
    if (rel > 0u && rel < act) {
        disarm_floor = rel;
    } else {
        disarm_floor = (act > (STD_RT_MIN_FLOOR + STD_RT_HYST_COUNTS))
                           ? (act - STD_RT_HYST_COUNTS)
                           : STD_RT_MIN_FLOOR;
    }

    /* Once travel rises above disarm_floor, immediately release the key if still
     * active (fixing shallow taps whose lift < rt_release) and disarm RT. */
    if (d < disarm_floor) {
        uint8_t is_pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
        if (is_pressed != 0u) {
            KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
            FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
        }
        *rt_armed_ptr = 0u;
    }

    return 0;   /* Always continue into original 0x0800E26C with registers intact */
}

/* Turbo Mode state:
 *   0 = Normal (housekeeping, Caps Lock, and RGB tick active) [DEFAULT]
 *   1 = Turbo / Blackout (Caps Lock blocked, LED blanked 0xC0, DMA copy gated)
 *   2 = Turbo / Dim (static 1/4 brightness RGB, Caps Lock blocked, DMA copy gated)
 */
static uint8_t g_turbo_mode;
static uint8_t g_turbo_latch_frames;

/* ── Benchmark / Telemetry Profiler (Disabled by default) ─────────────────── */
/* DWT (Data Watchpoint and Trace) Cycle Counter Registers */
#define DWT_CTRL          (*(volatile uint32_t *)0xE0001000)
#define DWT_CYCCNT        (*(volatile uint32_t *)0xE0001004)
#define DEM_CR            (*(volatile uint32_t *)0xE000EDFC)
#define DEM_CR_TRCENA     (1u << 24)
#define DWT_CTRL_CYCCNTENA (1u << 0)

/* Telemetry state */
static uint8_t g_bench_enabled;     /* 0 = disabled (ZERO overhead), 1 = active profiling */
static uint32_t g_last_scan_start;
static uint32_t g_scan_cycles_acc;
static uint32_t g_loop_time_min;
static uint32_t g_loop_time_max;
static uint32_t g_loop_time_last;
static uint32_t g_sample_count;

static void dwt_init(void) {
    DEM_CR |= DEM_CR_TRCENA;
    DWT_CYCCNT = 0;
    DWT_CTRL |= DWT_CTRL_CYCCNTENA;
}

static void bench_reset(void) {
    g_scan_cycles_acc = 0;
    g_loop_time_min = 0xFFFFFFFFu;
    g_loop_time_max = 0;
    g_loop_time_last = 0;
    g_sample_count = 0;
    g_last_scan_start = DWT_CYCCNT;
}

/* ── Matrix Scan Hook ─────────────────────────────────────────────────────── */

int handle_matrix_scan(void) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    if (!g_bench_enabled) {
        return 0;   /* Proceed with zero profiling overhead when telemetry is disabled */
    }

    uint32_t now = DWT_CYCCNT;

    /* Measure loop time (interval between scan starts) */
    if (g_last_scan_start != 0) {
        uint32_t loop_cycles = now - g_last_scan_start;
        g_loop_time_last = loop_cycles;
        if (loop_cycles < g_loop_time_min) g_loop_time_min = loop_cycles;
        if (loop_cycles > g_loop_time_max) g_loop_time_max = loop_cycles;

        g_scan_cycles_acc += loop_cycles;
        g_sample_count++;
    }

    g_last_scan_start = now;
    return 0;
}

/* ── Indicator LED Wrapper ────────────────────────────────────────────────────
 *
 * Replaces the call site at 0x0801429A (bl fn_08014880) in the main LED loop.
 * fn_08014880 overlays the Caps Lock and Win Lock indicator colours onto the
 * LED render buffer regardless of the global LED-disable flag, so it bleeds
 * through even when Turbo mode is active (which blanks the buffer with 0xC0).
 *
 * When Turbo mode is ON  → skip fn_08014880 (LED buffer stays blanked)
 * When Turbo mode is OFF → call fn_08014880 normally (stock indicator behavior)
 *
 * This function is referenced via BinaryPatch bl_symbol so the linker will
 * encode a BL from 0x0801429A to the address of this function in the patch zone.
 */
typedef void (*fn_void_t)(void);
typedef void (*fn_memset_t)(void *, uint32_t, uint32_t);
typedef void (*fn_memcpy_t)(void *, const void *, uint32_t);
#define FN_08014880  ((fn_void_t)0x08014881)     /* +1 = Thumb bit */
#define FN_MEMSET    ((fn_memset_t)0x08005667)   /* __aeabi_memset(dst, len, val) */
#define FN_MEMCPY    ((fn_memcpy_t)0x08005579)   /* memcpy(dst, src, len) */

void handle_led_memset(void *dst, uint32_t len, uint32_t val) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    if (g_turbo_mode != 0u && g_turbo_latch_frames == 0u)
        return;

    FN_MEMSET(dst, len, val);
}

void handle_led_dma_copy(void *dst, const void *src, uint32_t len) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    if (g_turbo_mode != 0u) {
        if (g_turbo_latch_frames == 0u)
            return;
        g_turbo_latch_frames--;
    }

    FN_MEMCPY(dst, src, len);
}

void handle_indicator_led(void) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    /* When Turbo is ON the LED buffer is already blanked with 0xC0 (black).
     * Skip the indicator overlay so the turbo dark state remains clean. */
    if (g_turbo_mode != 0)
        return;

    /* Pass through to original Caps Lock / Win Lock indicator function */
    FN_08014880();
}

int handle_press_hid_key(uint32_t keycode) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    /* While Turbo mode is active, prevent accidental Caps Lock activation
     * (HID usage 0x39). Releases still run through fn_08007840 cleanly. */
    if (g_turbo_mode != 0u && (keycode & 0xFFu) == 0x39u) {
        return 1;
    }

    return 0;
}

/* ── Vendor Command Hook ─────────────────────────────────────────────────── */

/* Capabilities:
 *   bit 7: standard_rt
 *   bit 9: turbo (zero-jitter tight loop)
 *   (fast_scan intentionally omitted: stock 8-sample boxcar + 2-sample EMA kept active)
 */
#define CAP_STANDARD_RT   (1u << 7)
#define CAP_TURBO         (1u << 9)
#define CAPABILITIES      (CAP_STANDARD_RT | CAP_TURBO)

int handle_vendor_cmd(void) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    volatile uint8_t *cmd_buf = VENDOR_CMD_BUF;

    /* cmd_buf[0] is set non-zero when a new command is received */
    if (cmd_buf[0] == 0)
        return 0;

    uint8_t cmd = cmd_buf[2];

    switch (cmd) {
    case 0xE7: {
        /* GET_PATCH_INFO
         * Response payload layout:
         *   cmd_buf[3] = 0xCA (MAGIC_HI)
         *   cmd_buf[4] = 0xFE (MAGIC_LO)
         *   cmd_buf[5] = 1    (patch version)
         *   cmd_buf[6] = 0x80 (capabilities lo: bit 7 = standard_rt)
         *   cmd_buf[7] = 0x03 (capabilities hi: bit 8 = fast_scan, bit 9 = turbo)
         *   cmd_buf[8..15] = "MONSMOD\0"
         */
        cmd_buf[3]  = 0xCA;
        cmd_buf[4]  = 0xFE;
        cmd_buf[5]  = 1;
        cmd_buf[6]  = (uint8_t)(CAPABILITIES & 0xFF);
        cmd_buf[7]  = (uint8_t)((CAPABILITIES >> 8) & 0xFF);
        cmd_buf[8]  = 'M';
        cmd_buf[9]  = 'O';
        cmd_buf[10] = 'N';
        cmd_buf[11] = 'S';
        cmd_buf[12] = 'M';
        cmd_buf[13] = 'O';
        cmd_buf[14] = 'D';
        cmd_buf[15] = '\0';
        cmd_buf[0]  = 0;   /* mark command handled */
        return 1;          /* intercepted */
    }

    case 0x1F: {
        /* SET_RTMODE
         * Request: cmd_buf[3] = mode (0 = traditional, 1 = continuous)
         */
        g_rt_flavour = cmd_buf[3] & 1;
        cmd_buf[0]   = 0;  /* mark command handled */
        return 1;          /* intercepted */
    }

    case 0x9F: {
        /* GET_RTMODE
         * Response: cmd_buf[3] = mode (0 = traditional, 1 = continuous)
         */
        cmd_buf[3] = g_rt_flavour;
        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

#define LED_CONFIG_FLAGS  ((volatile uint8_t *)0x20005EAC)
#define LED_FLAG_DISABLE  (1u << 4)

    case 0x20: {
        /* SET_TURBO (global zero-jitter toggle)
         * Request: cmd_buf[3] = mode (0 = off, 1 = blackout, 2 = dim static)
         */
        uint8_t mode = cmd_buf[3];
        g_turbo_mode = (mode <= 2u) ? mode : 1u;
        if (g_turbo_mode == 1u) {
            /* Latch blanked 0xC0 frame through DMA for 4 passes before gating copies,
             * and set backlight disable flag (bit 4 of 0x20005EAC). */
            g_turbo_latch_frames = 4u;
            *LED_CONFIG_FLAGS |= LED_FLAG_DISABLE;
        } else if (g_turbo_mode == 2u) {
            /* Static dim mode: allow host-configured 1/4 brightness RGB to
             * latch through DMA for 4 passes, then freeze copies/indicator/Caps Lock. */
            g_turbo_latch_frames = 4u;
            *LED_CONFIG_FLAGS &= ~LED_FLAG_DISABLE;
        } else {
            /* Restore backlight when Turbo is disabled */
            g_turbo_latch_frames = 0u;
            *LED_CONFIG_FLAGS &= ~LED_FLAG_DISABLE;
        }
        cmd_buf[0]   = 0;  /* mark command handled */
        return 1;          /* intercepted */
    }

    case 0xA0: {
        /* GET_TURBO
         * Response: cmd_buf[3] = mode (0 = off, 1 = on)
         */
        cmd_buf[3] = g_turbo_mode;
        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

    case 0x22: {
        /* SET_BENCH (enable/disable hardware cycle profiling)
         * Request: cmd_buf[3] = mode (0 = disable, 1 = enable & reset counters)
         */
        uint8_t mode = cmd_buf[3] & 1;
        if (mode != 0) {
            dwt_init();
            bench_reset();
            g_bench_enabled = 1;
        } else {
            g_bench_enabled = 0;
        }
        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

    case 0xA2: {
        /* GET_BENCH (read hardware cycle profiling telemetry)
         * Response:
         *   cmd_buf[3] = g_bench_enabled
         *   cmd_buf[4..7]   = g_loop_time_min (cycles, little-endian)
         *   cmd_buf[8..11]  = g_loop_time_max (cycles, little-endian)
         *   cmd_buf[12..15] = g_loop_time_last (cycles, little-endian)
         *   cmd_buf[16..19] = g_scan_cycles_acc / g_sample_count (avg cycles, LE)
         *   cmd_buf[20..23] = g_sample_count (LE32)
         */
        cmd_buf[3] = g_bench_enabled;

        uint32_t avg = 0;
        if (g_sample_count > 0) {
            avg = g_scan_cycles_acc / g_sample_count;
        }

        uint32_t min = (g_loop_time_min == 0xFFFFFFFFu) ? 0 : g_loop_time_min;
        uint32_t max = g_loop_time_max;
        uint32_t last = g_loop_time_last;
        uint32_t count = g_sample_count;

        for (int i = 0; i < 4; i++) {
            cmd_buf[4 + i]  = (uint8_t)((min >> (i * 8)) & 0xFF);
            cmd_buf[8 + i]  = (uint8_t)((max >> (i * 8)) & 0xFF);
            cmd_buf[12 + i] = (uint8_t)((last >> (i * 8)) & 0xFF);
            cmd_buf[16 + i] = (uint8_t)((avg >> (i * 8)) & 0xFF);
            cmd_buf[20 + i] = (uint8_t)((count >> (i * 8)) & 0xFF);
        }

        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

    case 0x65: {
        /* SET_MULTI_MAGNETISM
         * Sub-command 0xFB (TOP_DEADZONE) causes out-of-bounds table indexing in stock v309.
         * Intercept it here to absorb safely and prevent RAM corruption.
         */
        if (cmd_buf[3] == 0xFBu) {
            cmd_buf[0] = 0;   /* mark command handled */
            return 1;         /* intercepted */
        }
        return 0;             /* passthrough to stock handler for other sub-commands */
    }

    case 0xE5: {
        /* GET_MULTI_MAGNETISM
         * Sub-command 0xFB (TOP_DEADZONE) reads out-of-bounds garbage in stock v309.
         * Return clean zero (0.00mm) top deadzone across all keys.
         */
        if (cmd_buf[3] == 0xFBu) {
            for (int i = 0; i < 56; i++) {
                cmd_buf[4 + i] = 0;
            }
            cmd_buf[0] = 0;   /* mark command handled */
            return 1;         /* intercepted */
        }
        return 0;             /* passthrough to stock handler for other sub-commands */
    }

    default:
        return 0;   /* passthrough to stock firmware */
    }
}
