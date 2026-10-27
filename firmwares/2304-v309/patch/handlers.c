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

/* RT state struct: ctx + 12 + key_idx * 44 (stride confirmed from 0x1FF4) */
#define RT_STATE_OFFSET   12u
#define RT_STATE_STRIDE   44u

#define RT_DEPTH_OFF      0x18u   /* u16: current travel depth d */
#define RT_ACTU_OFF       0x1Au   /* u16: actuation threshold */
#define RT_CUMUL_OFF      0x1Cu   /* u32: cumulative displacement */

/* Active pressed keys bitmask: state_base + 0x818 */
#define ACTIVE_MASK_OFF   0x818u

/* Armed bitmask: state_base + 0x834 */
#define ARMED_MASK_OFF    0x834u

/* Vendor command buffer in SRAM (confirmed from literal pool at 0x08011FF8) */
#define VENDOR_CMD_BUF    ((volatile uint8_t *)0x20006d14)

/* ── Per-Key Dynamic Rest Baseline Tracker ───────────────────────────────── *
 *                                                                             *
 * Hall-effect switches have a factory rest position ~0.3–0.5mm above the ADC *
 * zero. After a config wipe the per-key tare is lost and keys read this       *
 * offset at rest, causing false actuations at low thresholds.                 *
 *                                                                             *
 * This tracker learns each key's idle rest depth using a two-phase EMA:       *
 *   Fast phase  (first FAST_PHASE idle samples): alpha = 1/FAST_ALPHA         *
 *               → converges to true rest in < 200ms of idle time per key      *
 *   Settled phase (samples >= FAST_PHASE):       alpha = 1/SLOW_ALPHA         *
 *               → tracks slow thermal drift without chasing presses           *
 *                                                                             *
 * A guard band of REST_GUARD_RAW units prevents partial presses from          *
 * contaminating the baseline (samples above ema + guard are rejected).        *
 *                                                                             *
 * The calibrated depth d_cal = raw_d - rest_ema is written back to            *
 * RT_DEPTH_OFF so that both our Standard RT hook and the stock CRT logic      *
 * operate on physical travel from true rest, not from ADC zero.               */

/* Pad to 64 (FUN60 Pro has 61 HE keys; extra slots cost 3×3 = 9 bytes SRAM) */
#define MAX_KEYS         64u

/* EMA rest baseline per key (raw depth units, same precision as RT_DEPTH_OFF) */
static uint16_t g_rest_ema[MAX_KEYS];

/* Idle sample counter per key:
 *   0          → not yet bootstrapped (seed EMA on first idle sample)
 *   1..254     → fast or settled phase
 *   255        → saturated (stays in settled phase)
 */
static uint8_t g_rest_n[MAX_KEYS];

#define FAST_PHASE      16u    /* samples before switching to slow drift tracking */
#define FAST_ALPHA       4u    /* fast convergence:  EMA weight = 1/4            */
#define SLOW_ALPHA      32u    /* settled drift tack: EMA weight = 1/32          */
#define REST_GUARD_RAW  20u    /* 0.20mm above EMA → treat as press, skip update */

/* ── Rapid Trigger Evaluation Hook ───────────────────────────────────────── */

static inline void clear_armed(uint32_t state_base, uint32_t key_idx) {
    volatile uint32_t *mask = (volatile uint32_t *)(state_base + ARMED_MASK_OFF);
    *mask &= ~(1u << key_idx);
}

static inline void clear_active(uint32_t state_base, uint32_t key_idx) {
    volatile uint32_t *mask = (volatile uint32_t *)(state_base + ACTIVE_MASK_OFF);
    *mask &= ~(1u << key_idx);
}

int handle_rt_eval(uint32_t ctx, uint32_t key_idx) {
    if (!patch_initialized) {
        zero_patch_bss();
        patch_initialized = 1;
    }

    if (key_idx >= MAX_KEYS) return 0;  /* safety bound */

    uint32_t state_base = *(volatile uint32_t *)ctx;
    uint8_t *s = (uint8_t *)(ctx + RT_STATE_OFFSET + key_idx * RT_STATE_STRIDE);

    uint16_t d   = *(uint16_t *)(s + RT_DEPTH_OFF);
    uint16_t act = *(uint16_t *)(s + RT_ACTU_OFF);

    /* ── Dynamic Rest Baseline: EMA update when key is idle ─────────────── *
     * Only update while the key is not armed (not in active RT zone).        *
     * Reject samples too far above the current baseline to avoid presses     *
     * shifting the rest estimate.                                             */
    volatile uint32_t *armed_ptr = (volatile uint32_t *)(state_base + ARMED_MASK_OFF);
    uint8_t is_armed = (uint8_t)((*armed_ptr >> key_idx) & 1u);

    if (!is_armed) {
        uint8_t  n   = g_rest_n[key_idx];
        uint16_t ema = g_rest_ema[key_idx];

        if (n == 0u || d <= ema + REST_GUARD_RAW) {
            if (n == 0u) {
                /* Bootstrap: seed directly from first observed idle depth. */
                g_rest_ema[key_idx] = d;
                g_rest_n[key_idx]   = 1u;
            } else {
                uint16_t alpha = (n < FAST_PHASE) ? FAST_ALPHA : SLOW_ALPHA;
                /* Integer EMA: new_ema = (ema * (alpha-1) + d) / alpha */
                g_rest_ema[key_idx] = (uint16_t)(
                    ((uint32_t)ema * (alpha - 1u) + d) / alpha);
                if (n < 255u) g_rest_n[key_idx] = n + 1u;
            }
        }
    }

    /* ── Apply Rest Calibration ──────────────────────────────────────────── *
     * d_cal = physical travel above true rest position.                      *
     * Written back to RT_DEPTH_OFF so the stock CRT path also benefits.      *
     * The delta between successive d values is preserved, so the stock        *
     * cumulative-displacement tracker is unaffected by this constant offset.  */
    uint16_t rest  = g_rest_ema[key_idx];
    uint16_t d_cal = (d > rest) ? (uint16_t)(d - rest) : 0u;
    *(uint16_t *)(s + RT_DEPTH_OFF) = d_cal;

    /* ── Adaptive Rest Baseline Stabilizer ──────────────────────────────── *
     * After rest-offset subtraction, residual idle jitter is typically       *
     * < 4 raw units (0.04mm). Clamp it to exact zero.                        */
    if (d_cal < 4u) {
        d_cal = 0u;
        *(uint16_t *)(s + RT_DEPTH_OFF) = 0u;
    }

    /* ── Standard RT / Strict Actuation Range ────────────────────────────── *
     * Disarm immediately when key travel rises above actuation setpoint.     */
    if (g_rt_flavour == 0) {
        if (d_cal < act) {
            clear_armed(state_base, key_idx);
            clear_active(state_base, key_idx);
            *(uint32_t *)(s + RT_CUMUL_OFF) = 0;
            return 1;   /* Intercepted: skip stock CRT re-fire logic */
        }
    }

    return 0;   /* Pass through to stock for normal downward movement */
}

/* Turbo Mode state:
 *   0 = Normal (housekeeping and RGB tick active) [DEFAULT]
 *   1 = Turbo / Zero-Jitter (firmware-level RGB blanking & locked tick)
 */
static uint8_t g_turbo_mode;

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
#define FN_08014880  ((fn_void_t)0x08014881)   /* +1 = Thumb bit */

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

/* ── Vendor Command Hook ─────────────────────────────────────────────────── */

/* Capabilities:
 *   bit 7: standard_rt
 *   bit 8: fast_scan (raw 1-sample 0.25ms ADC scan)
 *   bit 9: turbo (zero-jitter tight loop)
 */
#define CAP_STANDARD_RT   (1u << 7)
#define CAP_FAST_SCAN     (1u << 8)
#define CAP_TURBO         (1u << 9)
#define CAPABILITIES      (CAP_STANDARD_RT | CAP_FAST_SCAN | CAP_TURBO)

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
         * Request: cmd_buf[3] = mode (0 = off, 1 = on)
         */
        g_turbo_mode = cmd_buf[3] & 1;
        if (g_turbo_mode != 0) {
            /* Firmware-level RGB disable: set backlight disable flag (bit 4 of 0x20005EAC).
             * This immediately blanks the LED frame buffer with 0xC0 (black) and suppresses
             * SPI DMA transmissions, eliminating all LED latency and jitter.
             */
            *LED_CONFIG_FLAGS |= LED_FLAG_DISABLE;
        } else {
            /* Restore backlight when Turbo is disabled */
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
