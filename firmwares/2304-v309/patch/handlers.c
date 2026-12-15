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
 *        - 0xE7: GET_PATCH_INFO — magic 0xCAFE, version 1, capability bitmask
 *          (standard_rt | turbo | priority_scan | cal_latch)
 *        - 0x1F: SET_RTMODE     — sets g_rt_flavour (0 = traditional, 1 = continuous)
 *        - 0x9F: GET_RTMODE     — returns current g_rt_flavour in byte 1 of response payload
 *        - 0x20: SET_TURBO      — persistent LED/turbo mode (0=off, 1=blackout, 2=dim)
 *        - 0xA0: GET_TURBO      — returns g_turbo_mode
 *        - 0x21: SET_PRIORITY_MASK — mode byte + 8-byte LE key list/mask (persisted)
 *        - 0xA1: GET_PRIORITY_MASK — canonicalised mode + 8-byte LE payload
 *        - 0x22: SET_BENCH      — DWT cycle profiler arm/disarm
 *        - 0xA2: GET_BENCH      — min/max/last/avg cycles + sample count
 *        - 0x1E: SET_MAGNETISM_MAX_CAL — passthrough, but resets the cal latch
 *        - 0xA3: GET_CAL_LATCH  - paged latched max-travel table (32 keys/page)
 *        - 0xA4: GET_RAW_ADC    - newest 8 raw ADC ring samples for one key
 *        - 0x65 / 0xE5 sub 0xFB — absorb the stock out-of-bounds top-deadzone
 *      Stock v309 has no handler for the extension opcodes (0x1F, 0x9F, 0x20,
 *      0xA0, 0x21, 0xA1, 0x22, 0xA2, 0xA3), so they cannot collide with the
 *      vendor app's own command set; 0x1E and 0x65/0xE5 exist in stock and are
 *      only observed/absorbed here.
 *      All other commands return 0 (passthrough to original firmware dispatch).
 */

#include <stdint.h>

#include "adc_filter_core.h"
#include "cal_latch_core.h"
#include "bench_core.h"
#include "cfg_nvs_core.h"
#include "entry_shift_core.h"
#include "led_dim_core.h"
#include "patch_info_core.h"
#include "prio_core.h"
#include "raw_adc_core.h"
#include "record_core.h"
#include "rt_core.h"
#include "scan_core.h"
#include "snaptap_core.h"
#include "topdz_core.h"
#include "turbo_core.h"
#include "watchdog_core.h"

/* ── Linker-provided BSS boundaries ─────────────────────────────────────── */

extern uint8_t __patch_bss_start[];
extern uint8_t __patch_bss_end[];

#define PATCH_INIT_MAGIC  0x5A3C96A5u
static volatile uint32_t patch_magic;

/* Rapid Trigger flavor:
 *   0 = traditional / standard RT (disarm when travel rises above actuation) [DEFAULT]
 *   1 = continuous RT (CRT: stock behavior)
 */
static uint8_t g_rt_flavour;

/* Turbo Mode state:
 *   0 = Normal (housekeeping, RGB tick active)
 *   1 = Turbo / Blackout (LED blanked 0xC0, DMA copy gated; all keys/modifiers active)
 *   2 = Turbo / Dim (static 1/4 brightness RGB, DMA copy gated; all keys/modifiers active) [DEFAULT]
 */
static turbo_state_t g_turbo;
#define g_turbo_mode         (g_turbo.mode)
#define g_turbo_latch_frames (g_turbo.latch)
#define g_turbo_wait_frames  (g_turbo.wait)
static turbo_usb_t g_usb_relatch;

/* On-device macro recording (0xEB vendor command). */
#define REC_CORE_CLOCK_HZ 216000000u  /* measured HCLK */
static rec_event_t g_rec_events[REC_MAX_EVENTS];
static uint16_t g_rec_count;
static uint8_t g_rec_active;
static rec_edge_state_t g_rec_edges;
static uint32_t g_rec_last_cycles;

/* Deferred NVS save: a 2KB page erase takes tens of milliseconds and runs with
 * interrupts disabled, so doing it inside the SET command stalls the scan loop
 * at the exact moment the user is configuring. Mark dirty instead and save from
 * the scan loop once the keyboard has been idle for a moment. */
static uint8_t  g_cfg_dirty;
static uint32_t g_cfg_delay;

/* Priority Scan state (2:1 interleave + row-filtered slots + per-key ring index):
 *   0 = off (sequential 14-col full-matrix scan)
 *   1 = FPS/WASD preset (W,A,S,D)
 *   2 = MOBA preset (Q,W,E,R,Space)
 *   3 = Custom per-key list (payload bytes 0..4 hold up to 5 key_idx values < 84, 0xFF = empty)
 *   0xFF = legacy 64-bit key_idx bitmask (capped to first 5 keys)
 */
#define PRIO_MAX_KEYS      5u
static uint8_t  g_prio_mode;
static uint32_t g_prio_lo;         /* wire/NVS payload bytes 0..3 */
static uint32_t g_prio_hi;         /* wire/NVS payload bytes 4..7 */
static uint16_t g_prio_col_mask;   /* bits 0..13: columns with >= 1 priority key */
static uint8_t  g_prio_row_mask[14]; /* per-col bitmask of prioritized rows 0..5 */
static uint8_t  g_prio_keys[PRIO_MAX_KEYS];
static uint8_t  g_prio_key_count;
static prio_sched_t g_prio_sched;
static uint8_t  g_scanned_rows_mask;
static uint8_t  g_key_cbc[84];     /* per-key 8-sample ring index 0..7 */
static int8_t   g_adc_vel[84];     /* per-key movement accumulator for filter tier */
static uint16_t g_adc_out[84];     /* per-key last reported value (Schmitt) */
/* Top deadzone (vendor 0xFB) per key, in 0.01mm counts. Stock v309 reads and
 * writes this table out of bounds; we keep our own copy and subtract it from
 * the reported depth, so press, release and RT all see the same value. */
static uint16_t g_top_dz[84];
/* Schmitt state for the depth-unit top-deadzone clamp (topdz_clamp_depth),
 * shared by the RT and SnapTap hooks: 1 = currently inside the deadzone.
 * Keeps ±1 boundary noise from toggling the clamped depth. */
static uint8_t g_top_dz_low[84];

/* ── Max-calibration progress latch ──────────────────────────────────────────
 * Stock v309 exposes per-key travel depth through GET_MULTI_MAGNETISM sub-cmd
 * 0xFE, but the table it reads (0x200020D8 + key*2) is cleared as soon as the
 * key is released, so a calibration UI can only ever see keys that are held
 * down at the exact poll instant.  We mirror the same table into patch SRAM
 * while max-calibration is active and expose it with GET_CAL_LATCH (0xA3), so
 * released keys keep their peak travel.
 *
 * The stock 0xFE path is deliberately left untouched: first-party software
 * keeps seeing exactly the values it expects.
 */
#define CAL_PROGRESS_TABLE  ((const volatile uint16_t *)0x200020D8u)
#define CAL_MAX_ACTIVE_ADDR ((volatile uint8_t *)0x20002919u)

static cal_latch_t g_cal;

static void cal_latch_reset(void) {
    cal_latch_begin(&g_cal);
    /* Keep the stock progress table reset that the original latch relied on.
     * It is a live stock table; whether zeroing it is necessary is still an
     * open question (it is not covered by the pure latch model). */
    volatile uint16_t *prog = (volatile uint16_t *)CAL_PROGRESS_TABLE;
    for (uint32_t i = 0u; i < CAL_KEY_COUNT; i++) {
        prog[i] = 0u;
    }
}


#define LED_CONFIG_FLAGS    ((volatile uint8_t *)0x20005EACu)
#define LED_FLAG_DISABLE    (1u << 4)
#define USB_SUSPENDED_ADDR  ((volatile uint8_t *)0x20004342u)
#define USB_STATE_ADDR      ((volatile uint8_t *)0x20000482u)

/* Dedicated 2 KB NVS sector at end of 6 KB patch zone (0x0801F800..0x0801FFFF)
 * for append-only persistent config (Turbo + RT Flavour + Priority Scan). */
#define TURBO_NVS_ADDR    0x0801F800u
#define TURBO_NVS_SLOTS   512u
#define TURBO_NVS_MAGIC   0xCAFE0000u

typedef void (*fn_flash_unlock_t)(void);
typedef void (*fn_flash_lock_t)(void);
typedef void (*fn_flash_erase_t)(uint32_t addr);
typedef void (*fn_flash_prog_word_t)(uint32_t addr, uint32_t word);
#define FN_FLASH_UNLOCK     ((fn_flash_unlock_t)0x08013D29u)
#define FN_FLASH_LOCK       ((fn_flash_lock_t)0x08013ADDu)
#define FN_FLASH_ERASE_PAGE ((fn_flash_erase_t)0x08013CFDu)
#define FN_FLASH_PROG_WORD  ((fn_flash_prog_word_t)0x08013D41u)

static void apply_turbo_state(uint8_t mode) {
    turbo_apply(&g_turbo, mode);
    if (g_turbo_mode == 1u) {
        *LED_CONFIG_FLAGS |= LED_FLAG_DISABLE;
    } else {
        *LED_CONFIG_FLAGS &= (uint8_t)~LED_FLAG_DISABLE;
    }
}

static void prio_add_key(uint8_t idx) {
    if (idx >= 84u || g_prio_key_count >= PRIO_MAX_KEYS) {
        return;
    }
    uint8_t col = idx / 6u;
    uint8_t row = idx % 6u;
    if ((g_prio_row_mask[col] >> row) & 1u) {
        return; /* already added */
    }
    g_prio_keys[g_prio_key_count++] = idx;
    g_prio_row_mask[col] |= (uint8_t)(1u << row);
    g_prio_col_mask |= (uint16_t)(1u << col);
}

__attribute__((section(".text2")))
static void apply_priority_state(uint8_t mode, uint32_t lo, uint32_t hi) {
    for (uint32_t i = 0u; i < 14u; i++) {
        g_prio_row_mask[i] = 0u;
    }
    for (uint32_t i = 0u; i < PRIO_MAX_KEYS; i++) {
        g_prio_keys[i] = 0xFFu;
    }
    g_prio_key_count = 0u;
    g_prio_col_mask = 0u;

    prio_state_t ps = prio_canonicalize(mode, lo, hi);
    g_prio_mode = ps.mode;
    g_prio_lo = ps.lo;
    g_prio_hi = ps.hi;
    for (uint32_t i = 0u; i < ps.count; i++) {
        prio_add_key(ps.keys[i]);
    }
    if (ps.mode == 0u) {
        g_prio_sched.is_prio = 0u;
    }
}

/* Runs once at init; keep it out of the scarce cold hole so it may inline into
 * patch_slow_init (the .text region has more headroom). */
__attribute__((section(".text2")))
static void load_config_from_flash(uint8_t *out_turbo, uint8_t *out_rt,
                                   uint8_t *out_prio_mode, uint32_t *out_lo, uint32_t *out_hi) {
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    cfg_nvs_t defaults = {2u, 0u, 0u, 0u, 0u}; /* Dim, standard RT, priority off */
    cfg_nvs_t cfg = cfg_nvs_parse((const uint32_t *)nvs, TURBO_NVS_SLOTS, defaults);
    *out_turbo = cfg.turbo;
    *out_rt = cfg.rt;
    *out_prio_mode = cfg.prio_mode;
    *out_lo = cfg.lo;
    *out_hi = cfg.hi;
}

__attribute__((noinline, section(".text2")))
static void save_config_to_flash(void) {
    uint8_t dt, dr, dpm;
    uint32_t dlo, dhi;
    load_config_from_flash(&dt, &dr, &dpm, &dlo, &dhi);
    if (dt == g_turbo_mode && dr == g_rt_flavour &&
        dpm == g_prio_mode && dlo == g_prio_lo && dhi == g_prio_hi) {
        return;
    }
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    cfg_nvs_slot_t target = cfg_nvs_next_slot((const uint32_t *)nvs, TURBO_NVS_SLOTS);
    uint32_t slot = target.slot;
    uint32_t w0 = cfg_nvs_pack(g_turbo_mode, g_rt_flavour, g_prio_mode);

    uint32_t primask;
    __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");
    FN_FLASH_UNLOCK();
    if (target.erase != 0u) {
        FN_FLASH_ERASE_PAGE(TURBO_NVS_ADDR);
        slot = 0u;
    }
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + (slot * 4u), w0);
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + ((slot + 1u) * 4u), g_prio_lo);
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + ((slot + 2u) * 4u), g_prio_hi);
    FN_FLASH_LOCK();
    if ((primask & 1u) == 0u) {
        __asm__ volatile("cpsie i" ::: "memory");
    }
}

__attribute__((noinline, section(".text2"))) static void patch_slow_init(void) {
    for (uint8_t *p = __patch_bss_start; p < __patch_bss_end; p++) {
        *p = 0;
    }
    patch_magic = PATCH_INIT_MAGIC;

    uint8_t init_cbc = (*(volatile uint8_t *)0x20003CD8u) & 7u;
    /* The EMA previous-sample buffer lives in stock SRAM, not in our BSS, so
     * it is not cleared by the BSS loop. On a cold boot it holds arbitrary
     * values; the filter's `prev == 0` check only catches zero, so a random
     * nonzero seed produced a wild transient on the first samples. (The output
     * buffer needs no clear: every scan overwrites the entry it reads.) */
    volatile uint16_t *ema_state = (volatile uint16_t *)0x20003300u;
    for (uint32_t i = 0u; i < 84u; i++) {
        g_key_cbc[i] = init_cbc;
        ema_state[i] = 0u;
    }

    uint8_t turbo, rt, pm;
    uint32_t lo, hi;
    load_config_from_flash(&turbo, &rt, &pm, &lo, &hi);
    g_rt_flavour = cfg_nvs_rt_flavour(rt);
    apply_turbo_state(turbo);
    apply_priority_state(pm, lo, hi);
}

static inline void ensure_patch_init(void) {
    if (__builtin_expect(patch_magic != PATCH_INIT_MAGIC, 0)) {
        patch_slow_init();
    }
}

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
#define KEY_RTP_ADDR        ((volatile uint32_t *)0x200028C8u)
#define KEY_RTL_ADDR        ((volatile uint32_t *)0x200028CCu)
#define KEY_DEPTH_ADDR      ((volatile uint32_t *)0x200047B8u)
#define RT_SLOT_BASE        0x2000201Cu
#define RT_ARMED_OFF        0x2B4u
#define KEY_PRESSED_BITMAP  ((volatile uint8_t  *)0x20005E3Cu)

typedef void (*fn_key_event_t)(uint8_t col, uint32_t row, uint32_t zero, uint32_t pressed);
#define FN_KEY_EVENT        ((fn_key_event_t)0x08010A45u)   /* +1 = Thumb bit */

#define RT_STATE_COUNT      84u
/* Vendor command buffer in SRAM (confirmed from literal pool at 0x08011FF8) */
#define VENDOR_CMD_BUF      ((volatile uint8_t *)0x20006d14)

/* ── Rapid Trigger Evaluation Hooks ──────────────────────────────────────── */

/* Per-key bounded-RT state:
 *   0 = IDLE     at rest or not yet pressed past actuation
 *   1 = PRESSED  stock fired; we watch for a lift out of the actuation band
 *   2 = HELD     released and disarmed; stay here until a real re-press
 *
 * Why not relative-to-deepest RT? Because the release point would then follow
 * how deep the key was last pressed: bottoming out at 3.4mm with 0.2mm RT
 * would require lifting to 3.2mm before release, which is the "unstable"
 * behaviour counter-strafing players dislike. A bounded band under actuation
 * releases at the same depth no matter how hard the key was hit. */
static uint8_t g_rt_state[RT_STATE_COUNT];



int handle_rt_eval(uint32_t row, uint32_t col) {
    ensure_patch_init();

    if (row >= 6u || col >= 14u) {
        return 0;
    }

    /* Normal base mode with RT flag (0x80) enabled */
    uint8_t mode = *KEY_MODE_ADDR;
    if ((mode & 0x87u) != 0x80u) {
        return 0;
    }

    if (g_rt_flavour != 0u) {
        /* Continuous / relative: the stock engine already tracks a per-key
         * reference depth and applies rt_press / rt_lift separately, so any
         * host-side reimplementation on top of it only fights its state. */
        return 0;
    }

    uint32_t idx = (col * 6u) + row;
    uint32_t slot_off = (col * 12u) + (row * 2u);
    volatile uint16_t *rt_armed_ptr =
        (volatile uint16_t *)(RT_SLOT_BASE + slot_off + RT_ARMED_OFF);

    uint32_t d = *KEY_DEPTH_ADDR;
    uint32_t act = *KEY_ACT_ADDR;

    /* Top deadzone in depth units, with Schmitt hysteresis so +/-1 boundary
     * noise cannot reset the RT state machine. */
    d = topdz_clamp_depth((uint16_t)d, g_top_dz[idx], &g_top_dz_low[idx]);

    switch (rt_state_step(&g_rt_state[idx], act, *KEY_REL_ADDR, *KEY_RTL_ADDR, d)) {
    case RT_STEP_ARM:
        *rt_armed_ptr = 1u;   /* a previous hold may have left it clear */
        break;
    case RT_STEP_DISARM:
        *rt_armed_ptr = 0u;
        break;
    case RT_STEP_RELEASE: {
        uint8_t is_pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
        if (is_pressed != 0u) {
            KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
            FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
        }
        *rt_armed_ptr = 0u;
        break;
    }
    default:
        break;
    }

    return 0;   /* Always continue into original 0x0800E26C with registers intact */
}

int handle_snaptap_eval(uint32_t row, uint32_t col) {
    ensure_patch_init();

    if (g_rt_flavour != 0u || row >= 6u || col >= 14u) {
        return 0;
    }

    /* SnapTap base mode (7) with RT flag (0x80) enabled -> 0x87 */
    uint8_t mode = *KEY_MODE_ADDR;
    if ((mode & 0x87u) != 0x87u) {
        return 0;
    }

    uint32_t slot_off = (col * 12u) + (row * 2u);
    volatile uint16_t *rt_armed_ptr =
        (volatile uint16_t *)(RT_SLOT_BASE + slot_off + RT_ARMED_OFF);

    if (*rt_armed_ptr == 0u) {
        return 0;
    }

    uint32_t key_idx = (col * 6u) + row;
    uint32_t st_base = 0x2000201Cu + (col * 6u) + row;
    uint8_t col_p = *(volatile uint8_t *)(st_base + 0x5A8u);
    uint8_t row_p = *(volatile uint8_t *)(st_base + 0x52Au);
    volatile uint8_t *p_active = (volatile uint8_t *)0;

    snaptap_in_t in = {
        .armed = 1u,
        .pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u),
        /* Pre-clamped in depth units with hysteresis; the core clamp is fed 0
         * so it cannot undo the Schmitt decision. */
        .d = topdz_clamp_depth((uint16_t)*KEY_DEPTH_ADDR, g_top_dz[key_idx],
                               &g_top_dz_low[key_idx]),
        .act = (uint16_t)*KEY_ACT_ADDR,
        .rel = (uint16_t)*KEY_REL_ADDR,
        .rtl = (uint16_t)*KEY_RTL_ADDR,
        .top_dz = 0u,
        .partner_valid = 0u,
        .partner_pressed = 0u,
        .partner_active = 0u,
    };
    if (col_p < 14u && row_p < 6u) {
        p_active = (volatile uint8_t *)(0x2000101Cu + (col_p * 6u) + row_p + 0x14ACu);
        in.partner_valid = 1u;
        in.partner_pressed = (uint8_t)((KEY_PRESSED_BITMAP[col_p] >> row_p) & 1u);
        in.partner_active = *p_active;
    }

    snaptap_out_t out = snaptap_step(&in);
    if (out.release_self != 0u) {
        KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
        FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
    }
    if (out.clear_latch != 0u) {
        *(volatile uint8_t *)(st_base + 0x4ACu) = 0u;
    }
    if (p_active != 0) {
        if (out.press_partner != 0u) {
            FN_KEY_EVENT(col_p, row_p, 0u, 1u);
        }
        *p_active = out.partner_active;
    }
    *rt_armed_ptr = out.armed;

    return 0;   /* Always continue into original 0x0800F1BC with registers intact */
}

/* ── Depth Dispatch Top-Deadzone Clamp (0x0800DF18) ──────────────────────────
 *
 * 0x0800DC64 computes a key's travel and at 0x0800DF18 calls the per-key
 * dispatcher 0x0800E560 with r0=row, r1=col, r2=depth. The dispatcher stores
 * that depth to 0x200047B8, which the mode handlers read (normal mode at
 * 0x0800D788, RT at 0x0800E26C, SnapTap at 0x0800F1BC). Clamping here, before
 * dispatch, gives normal-mode keys the top deadzone too, not just RT/SnapTap.
 */
typedef void (*fn_key_eval_t)(uint32_t row, uint32_t col, uint32_t depth);
#define FN_KEY_EVAL ((fn_key_eval_t)0x0800E561u)   /* +1 = Thumb bit */

__attribute__((section(".text2")))
void handle_key_eval_depth(uint32_t row, uint32_t col, uint32_t depth) {
    ensure_patch_init();
    if (row < 6u && col < 14u) {
        uint32_t idx = (col * 6u) + row;
        depth = topdz_clamp_depth(
            (uint16_t)depth, g_top_dz[idx], &g_top_dz_low[idx]);
    }
    FN_KEY_EVAL(row, col, depth);
}

/* ── Benchmark / Telemetry Profiler (Disabled by default) ─────────────────── *//* DWT (Data Watchpoint and Trace) Cycle Counter Registers */
#define DWT_CTRL          (*(volatile uint32_t *)0xE0001000)
#define DWT_CYCCNT        (*(volatile uint32_t *)0xE0001004)
#define DEM_CR            (*(volatile uint32_t *)0xE000EDFC)
#define DEM_CR_TRCENA     (1u << 24)
#define DWT_CTRL_CYCCNTENA (1u << 0)

/* Telemetry state */
static uint8_t g_bench_enabled;     /* 0 = disabled (ZERO overhead), 1 = active profiling */
static bench_state_t g_bench;
#define g_scan_cycles_acc (g_bench.cycles_acc)
#define g_loop_time_min  (g_bench.min)
#define g_loop_time_max  (g_bench.max)
#define g_loop_time_last (g_bench.last)
#define g_sample_count   (g_bench.samples)

static void dwt_init(void) {
    DEM_CR |= DEM_CR_TRCENA;
    DWT_CYCCNT = 0;
    DWT_CTRL |= DWT_CTRL_CYCCNTENA;
}

static void bench_reset(void) {
    bench_state_reset(&g_bench);
}

/* ── Matrix Scan Hook ─────────────────────────────────────────────────────── */

static void stuck_key_watchdog(void);

/* Capture matrix edges while recording. Runs every scan; the inactive case is
 * one branch. */
static void record_poll(void) {
    if (g_rec_active == 0u) {
        return;
    }
    uint32_t now = DWT_CYCCNT;
    rec_event_t edges[REC_ROWS];
    uint32_t n = rec_edges(
        &g_rec_edges, (const uint8_t *)KEY_PRESSED_BITMAP, edges, REC_ROWS);
    for (uint32_t i = 0u; i < n; i++) {
        uint16_t delay = (i == 0u)
            ? rec_ms_delta(now, g_rec_last_cycles, REC_CORE_CLOCK_HZ)
            : 0u;
        if (rec_push(g_rec_events, &g_rec_count, REC_MAX_EVENTS,
                     edges[i].key, edges[i].down, delay) == 0u) {
            g_rec_active = 0u;  /* buffer full: stop cleanly */
            break;
        }
        g_rec_last_cycles = now;
    }
}

int handle_matrix_scan(void) {
    ensure_patch_init();
    g_scanned_rows_mask = 0u;
    stuck_key_watchdog();
    record_poll();

    if (!g_bench_enabled) {
        return 0;   /* Proceed with zero profiling overhead when telemetry is disabled */
    }

    uint32_t now = DWT_CYCCNT;

    /* Measure loop time (interval between scan starts; wrap-safe). */
    bench_state_sample(&g_bench, now);
    return 0;
}

/* ── Stuck-Key Watchdog ─────────────────────────────────────────────────── */
/* A key still marked pressed after its filtered depth has sat at rest for
 * several consecutive scans cannot be legitimately held (even a key held just
 * under a top deadzone reads above it, or it could never have actuated).
 * Release it with the same helper the RT path uses; this covers every key
 * mode, not just Rapid Trigger. */
static watchdog_state_t g_wd[84];
static uint8_t g_rest_learn_col;

static void stuck_key_watchdog(void) {
    /* Learn one column's rest baseline per scan (6 keys), only for keys that
     * are currently up. g_adc_out is the filtered raw ADC estimate. */
    uint32_t learn_col = g_rest_learn_col;
    g_rest_learn_col = (uint8_t)((g_rest_learn_col + 1u) % 14u);
    for (uint32_t row = 0u; row < 6u; row++) {
        uint32_t idx = (learn_col * 6u) + row;
        if (((KEY_PRESSED_BITMAP[learn_col] >> row) & 1u) != 0u) {
            continue;
        }
        wd_learn(&g_wd[idx], g_adc_out[idx], CAL_PROGRESS_TABLE[idx]);
    }

    for (uint32_t col = 0u; col < 14u; col++) {
        uint8_t bits = KEY_PRESSED_BITMAP[col];
        if (bits == 0u) {
            continue;
        }
        for (uint32_t row = 0u; row < 6u; row++) {
            if (((bits >> row) & 1u) == 0u) {
                continue;
            }
            uint32_t idx = (col * 6u) + row;
            /* The stock depth table zeroes everything below 0.20 mm, so a
             * key held at 0.15 mm looks like rest. wd_pressed() uses the
             * learned raw baseline to tell a real hold from a stuck bit. */
            if (wd_pressed(&g_wd[idx], CAL_PROGRESS_TABLE[idx], g_adc_out[idx])) {
                KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
                FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
                *(volatile uint16_t *)(0x2000201Cu + (col * 12u) + (row * 2u) + 0x2B4u) = 0u;
                /* Same latch the SnapTap hook uses (partner bookkeeping):
                 * leaving it set would block the partner from re-engaging. */
                *(volatile uint8_t *)(0x2000101Cu + idx + 0x14ACu) = 0u;
                g_rt_state[idx] = 0u;
            }
        }
    }
}

#define GPIOA_SCR       (*(volatile uint32_t *)0x40020018u)
#define GPIOA_CLR       (*(volatile uint32_t *)0x40020028u)
#define GPIOC_CLR       (*(volatile uint32_t *)0x40020828u)
#define CUR_COL_ADDR    (*(volatile uint8_t  *)0x20002925u)
#define CUR_CBC_ADDR    (*(volatile uint8_t  *)0x20003CD8u)
#define SWEEP_DONE_ADDR (*(volatile uint8_t  *)0x20004343u)
#define WARMUP_CNT_ADDR (*(volatile uint8_t  *)0x20004344u)
#define SCAN_SUB_ADDR   (*(volatile uint8_t  *)0x200047BCu)

/* ── Fast Entry Column Shift Register (0x080057F2) ──────────────────────── */

void handle_entry_shift(void) {
    entry_shift_bits(&GPIOA_SCR, &GPIOA_CLR, &GPIOC_CLR, CUR_COL_ADDR);
}

/* ── Matrix Scan Row Gate (0x08005884) ─────────────────────────────────── */

int handle_row_gate(void) {
    uint32_t row = *(volatile uint8_t *)0x20002924u;
    uint32_t col = *(volatile uint8_t *)0x20002925u;
    uint32_t idx = (col * 6u) + row;
    if (!scan_row_should_scan(
            (uint8_t)col, (uint8_t)row,
            (const uint8_t *)0x2000283Eu,
            g_prio_sched.is_prio,
            g_prio_row_mask)) {
        return 1; /* out of range, disabled, or non-priority row in a priority slot */
    }
    *(volatile uint8_t *)0x20003CD8u = g_key_cbc[idx];
    g_scanned_rows_mask |= (uint8_t)(1u << row);
    return 0;
}

/* ── Matrix Scan Exit Hook (0x080063CC) ─────────────────────────────────── */

void handle_matrix_scan_exit(void) {
    /* The scheduler only ever writes 0..13, so no clamp is needed here. */
    uint8_t col_done = CUR_COL_ADDR;

    if (*CAL_MAX_ACTIVE_ADDR != 0u) {
        cal_latch_sample(&g_cal, (const uint16_t *)CAL_PROGRESS_TABLE, col_done);
    } else {
        g_cal.seen = 0u;
    }

    GPIOA_SCR = (1u << 6);
    GPIOC_CLR = (1u << 6) | (1u << 7) | (1u << 8);
    uint32_t flush = 14u - (uint32_t)col_done;
    for (uint32_t i = 0u; i < flush; i++) {
        GPIOA_SCR = (1u << 5);
        GPIOA_CLR = (1u << 4);
        GPIOA_CLR = (1u << 5);
        for (uint32_t d = 5u; d > 0u; d--) {
            __asm__ volatile("nop" :: "r"(d));
        }
    }

    /* Advance ONLY the keys actually scanned during this pass so skipped rows retain
     * contiguous 8-sample ring buffers for non-priority full sweeps. */
    scan_advance_ring(g_key_cbc, col_done, g_scanned_rows_mask);
    g_scanned_rows_mask = 0u;

    uint8_t sub = (uint8_t)(SCAN_SUB_ADDR + 1u);
    SCAN_SUB_ADDR = (sub >= 8u) ? 0u : sub;

    uint8_t warmup = WARMUP_CNT_ADDR;
    uint8_t next_col;

    if (warmup < 0x32u || g_prio_mode == 0u ||
        g_prio_col_mask == 0u || g_prio_col_mask == 0x3FFFu ||
        *(volatile uint8_t *)0x20002917u != 0u || *(volatile uint8_t *)0x20002919u != 0u) {
        next_col = (uint8_t)(col_done + 1u);
        if (next_col >= 14u) {
            next_col = 0u;
            SWEEP_DONE_ADDR = 1u;
            if (warmup < 0x32u) {
                WARMUP_CNT_ADDR = (uint8_t)(warmup + 1u);
            }
        }
        g_prio_sched.seq_cursor = next_col;
        g_prio_sched.is_prio = 0u;
    } else {
        /* 2:1 background:priority schedule with a back-to-back guard:
         * a priority pass never scans the column just scanned, and the
         * background sequence keeps every other column moving. */
        prio_decision_t dec = prio_next(&g_prio_sched, col_done, g_prio_col_mask);
        next_col = dec.next_col;
        if (dec.sweep_done != 0u) {
            SWEEP_DONE_ADDR = 1u;
        }
    }

    /* Commit a pending config change only while no key is held, so the flash
     * erase cannot swallow a keystroke. */
    /* delay is always reset before it can underflow: it starts at 2000 and is
     * re-armed whenever the keyboard is still busy. */
    if (g_cfg_dirty != 0u && --g_cfg_delay == 0u) {
        /* 14 bytes as 3 words + 1 halfword; any set bit = key held. */
        uint32_t pressed =
            ((volatile uint32_t *)0x20005E3Cu)[0] |
            ((volatile uint32_t *)0x20005E3Cu)[1] |
            ((volatile uint32_t *)0x20005E3Cu)[2] |
            ((volatile uint16_t *)0x20005E3Cu)[6];
        if (pressed != 0u) {
            g_cfg_delay = 2000u;
        } else {
            g_cfg_dirty = 0u;
            save_config_to_flash();
        }
    }

    CUR_COL_ADDR = next_col;
}

/* ── Adaptive 4-Sample Trimmed-Mean + 3-Tier EMA ADC Filter ──────────────────
 *
 * Replaces stock 0x08005C94..0x08005E28 (8-sample boxcar + fixed 2-EMA, ~5.1ms lag):
 *   1. Reads the 4 newest samples from the per-key 8-slot ADC ring buffer at
 *      0x20002928 + col*96 + row*16 (ring index cbc = *(uint8_t*)0x20003CD8 & 7).
 *   2. Drops the single min and max sample and averages the middle 2 (rounded),
 *      rejecting 100% of isolated 1-sample MUX/EMI spikes (whereas 8-boxcar leaks 1/8).
 *   3. Adaptive EMA toward prev_out (0x20003300 + col*12 + row*2):
 *        - Stationary/jitter (|mid - prev| <= 4 ADC counts): heavy 1/8 IIR
 *          ((mid + 7*prev + 4) >> 3). The 1/4 tier used to leave enough
 *          residual noise to cross an actuation threshold repeatedly; a
 *          synthetic study (scripts/adc_filter_sim.py) measured ~113 threshold
 *          crossings per 6000 noisy samples at sigma=2 for 1/4 versus ~4 for
 *          1/8, with press-speed consistency and spike rejection unchanged.
 *        - Moderate motion (4 < |mid - prev| <= 12): balanced 1/2 EMA
 *          ((mid + prev + 1) >> 1).
 *        - Fast snap edge (|mid - prev| > 12): responsive 3/4 EMA
 *          ((3*mid + prev + 2) >> 2), cutting snap press/release lag while still
 *          bridging isolated residual ripple.
 */
void handle_adc_filter(uint32_t col, uint32_t row) {
    if (col >= 14u || row >= 6u) {
        return;
    }

    const volatile uint16_t *ring =
        (const volatile uint16_t *)(0x20002928u + (col * 96u) + (row * 16u));
    uint32_t cbc = (*(volatile uint8_t *)0x20003CD8u) & 7u;

    uint32_t s0 = ring[cbc];
    uint32_t s1 = ring[(cbc - 1u) & 7u];
    uint32_t s2 = ring[(cbc - 2u) & 7u];
    uint32_t s3 = ring[(cbc - 3u) & 7u];

    uint32_t slot_off = (col * 12u) + (row * 2u);
    volatile uint16_t *adc_out  = (volatile uint16_t *)(0x20003108u + slot_off);
    volatile uint16_t *prev_ema = (volatile uint16_t *)(0x20003300u + slot_off);

    uint32_t key_idx = (col * 6u) + row;
    *adc_out = adc_filter_step(
        (uint16_t)s0, (uint16_t)s1, (uint16_t)s2, (uint16_t)s3,
        &g_adc_vel[key_idx],
        (uint16_t *)prev_ema,
        &g_adc_out[key_idx]
    );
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
#define FN_08014880     ((fn_void_t)0x08014881)     /* +1 = Thumb bit */
#define FN_LED_EFFECT   ((fn_void_t)0x08007FC1)     /* +1 = Thumb bit (0x08007FC0 RGB engine) */
#define FN_MEMSET       ((fn_memset_t)0x08005667)   /* __aeabi_memset(dst, len, val) */
#define FN_MEMCPY       ((fn_memcpy_t)0x08005579)   /* memcpy(dst, src, len) */

__attribute__((section(".cold_adc")))
void handle_led_effect(void) {
    ensure_patch_init();

    if (!turbo_led_work_allowed(&g_turbo))
        return;

    FN_LED_EFFECT();
}

static inline uint8_t usb_is_active(void) {
    return (*USB_STATE_ADDR == 6u && *USB_SUSPENDED_ADDR == 0u) ? 1u : 0u;
}

static inline void check_usb_wake_relatch(void) {
    uint8_t active = usb_is_active();
    if (turbo_usb_relatch(&g_usb_relatch, active, g_turbo_mode)) {
        apply_turbo_state(g_turbo_mode);
    }
}

__attribute__((section(".text2")))
void handle_led_memset(void *dst, uint32_t len, uint32_t val) {
    ensure_patch_init();
    check_usb_wake_relatch();

    if (!turbo_led_work_allowed(&g_turbo))
        return;

    FN_MEMSET(dst, len, val);
}

static uint8_t led_buf_has_lit(const uint8_t *buf, uint32_t len) {
    for (uint32_t i = 0u; i < len; i++) {
        if (buf[i] != 0xC0u) {
            return 1u;
        }
    }
    return 0u;
}

/* WS2812 quarter-brightness transform lives in led_dim_core.h. */
void handle_led_dma_copy(void *dst, const void *src, uint32_t len) {
    ensure_patch_init();
    check_usb_wake_relatch();

    uint8_t usb = usb_is_active();
    uint8_t lit = 0u;
    if (g_turbo_mode == 2u && usb != 0u) {
        lit = led_buf_has_lit((const uint8_t *)src, len);
    }
    switch (turbo_dma_step(&g_turbo, usb, lit)) {
    case TURBO_ACTION_SKIP:
        return;
    case TURBO_ACTION_COPY_DIM:
        FN_MEMCPY(dst, src, len);
        led_dim_quarter((uint8_t *)dst, len);
        return;
    default:
        break;
    }

    FN_MEMCPY(dst, src, len);
}

__attribute__((section(".dead2")))
void handle_indicator_led(void) {
    ensure_patch_init();

    /* When Turbo is ON (1/2) skip indicator overlay so the latched LED buffer stays clean. */
    if (!turbo_indicator_allowed(&g_turbo))
        return;

    /* Pass through to original Caps Lock / Win Lock indicator function */
    FN_08014880();
}

/* ── Vendor Command Hook ─────────────────────────────────────────────────── */

/* Capabilities:
 *   bit 7:  standard_rt
 *   bit 9:  turbo (zero-jitter tight loop)
 *   bit 10: priority_scan (interleaved per-column priority scan)
 *   bit 11: cal_latch (paged per-key peak-travel latch for max calibration)
 */
#define CAP_STANDARD_RT   (1u << 7)
#define CAP_TURBO         (1u << 9)
#define CAP_PRIORITY_SCAN (1u << 10)
#define CAP_CAL_LATCH     (1u << 11)
#define CAPABILITIES      (CAP_STANDARD_RT | CAP_TURBO | CAP_PRIORITY_SCAN | CAP_CAL_LATCH)

__attribute__((noinline, section(".dead2"))) static void put_le32(volatile uint8_t *dst, uint32_t v) {
    for (uint32_t i = 0u; i < 4u; i++) {
        dst[i] = (uint8_t)v;
        v >>= 8;
    }
}

/* Keep the ring walk in the cold hole: the vendor command path is hot. The
 * ordering itself lives in raw_adc_core.h so it can be host-tested. */
__attribute__((noinline, section(".dead2")))
static void raw_adc_copy_cold(
    volatile uint16_t *out, const volatile uint16_t *ring, uint32_t cbc) {
    raw_adc_copy(out, ring, cbc);
}

__attribute__((section(".text2")))
int handle_vendor_cmd(void) {
    ensure_patch_init();

    volatile uint8_t *cmd_buf = VENDOR_CMD_BUF;

    /* cmd_buf[0] is set non-zero when a new command is received */
    if (cmd_buf[0] == 0)
        return 0;

    uint8_t cmd = cmd_buf[2];

    switch (cmd) {
    case 0xE7: {
        /* GET_PATCH_INFO: magic, version, capabilities and name. */
        patch_info_encode((uint8_t *)&cmd_buf[3], 1u, CAPABILITIES);
        cmd_buf[0]  = 0;   /* mark command handled */
        return 1;          /* intercepted */
    }

    case 0x07: {
        /* SET_LEDPARAM: trigger immediate RGB engine redraw and re-open Dim latch */
        *(volatile uint8_t *)0x20006F60u = 1u;
        if (g_turbo_mode == 2u) {
            apply_turbo_state(2u);
        }
        return 0;         /* always passthrough to stock SET_LEDPARAM */
    }

    case 0x1E: {
        /* SET_MAGNETISM_MAX_CAL: passthrough, but reset our peak latch when a
         * new max-calibration session starts so progress never leaks between
         * runs. Stock firmware keeps handling the actual calibration. */
        if (cmd_buf[3] != 0u) {
            cal_latch_reset();
        }
        return 0;
    }

    case 0xA3: {
        /* GET_CAL_LATCH: paged per-key peak travel (0.01 mm) captured while
         * max calibration is active.
         * Request:  cmd_buf[3] = page (0..2, 32 keys per page)
         * Response: 64 bytes at cmd_buf[2] -> 32 little-endian u16 values.
         */
        volatile uint16_t *resp = (volatile uint16_t *)&cmd_buf[2];
        cal_latch_fill_page(&g_cal, cmd_buf[3], resp, 32u);
        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

    case 0xA4: {
        /* GET_RAW_ADC: newest 8 raw ADC samples for one key.
         * Request:  cmd_buf[3] = col (0..13), cmd_buf[4] = row (0..5)
         * Response: 16 bytes at cmd_buf[2] -> 8 little-endian u16 samples,
         *           newest first (the per-key ring the ADC filter reads).
         */
        uint32_t idx = (cmd_buf[3] * 6u) + cmd_buf[4];
        if (idx < 84u) {
            const volatile uint16_t *ring =
                (const volatile uint16_t *)(0x20002928u + idx * 16u);
            raw_adc_copy_cold(
                (volatile uint16_t *)&cmd_buf[2], ring, g_key_cbc[idx]);
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0x1F: {
        /* SET_RTMODE
         * Request: cmd_buf[3] = mode (0 = traditional, 1 = continuous)
         */
        g_rt_flavour = cfg_nvs_rt_flavour(cmd_buf[3]);
        g_cfg_dirty = 1u;
        g_cfg_delay = 2000u;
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

    case 0x20: {
        /* SET_TURBO (persistent zero-jitter toggle via 0x0801F800 NVS log)
         * Request: cmd_buf[3] = mode (0 = off, 1 = blackout, 2 = dim static)
         */
        apply_turbo_state(cmd_buf[3]);
        g_cfg_dirty = 1u;
        g_cfg_delay = 2000u;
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

    case 0x21: {
        /* SET_PRIORITY_MASK
         * Request: cmd_buf[3] = mode (0=off, 1=FPS, 2=MOBA, 3=key list[5], 0xFF=mask)
         *          cmd_buf[4..11] = 8-byte LE payload (lo, hi)
         */
        uint32_t lo = (uint32_t)cmd_buf[4] | ((uint32_t)cmd_buf[5] << 8)
                    | ((uint32_t)cmd_buf[6] << 16) | ((uint32_t)cmd_buf[7] << 24);
        uint32_t hi = (uint32_t)cmd_buf[8] | ((uint32_t)cmd_buf[9] << 8)
                    | ((uint32_t)cmd_buf[10] << 16) | ((uint32_t)cmd_buf[11] << 24);
        apply_priority_state(cmd_buf[3], lo, hi);
        g_cfg_dirty = 1u;
        g_cfg_delay = 2000u;
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xA1: {
        /* GET_PRIORITY_MASK
         * Response: cmd_buf[3] = mode, cmd_buf[4..11] = 8-byte LE payload (lo, hi)
         */
        cmd_buf[3] = g_prio_mode;
        put_le32(cmd_buf + 4, g_prio_lo);
        put_le32(cmd_buf + 8, g_prio_hi);
        cmd_buf[0] = 0;
        return 1;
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
        /* GET_BENCH (read hardware cycle profiling telemetry) */
        cmd_buf[3] = g_bench_enabled;
        uint32_t vals[5] = {
            (g_loop_time_min == 0xFFFFFFFFu) ? 0u : g_loop_time_min,
            g_loop_time_max,
            g_loop_time_last,
            (g_sample_count > 0u) ? (g_scan_cycles_acc / g_sample_count) : 0u,
            g_sample_count,
        };
        for (uint32_t j = 0u; j < 5u; j++) {
            put_le32(cmd_buf + 4u + (j * 4u), vals[j]);
        }
        cmd_buf[0] = 0;   /* mark command handled */
        return 1;         /* intercepted */
    }

    case 0x65: {
        /* SET_MULTI_MAGNETISM
         * Sub-command 0xFB (TOP_DEADZONE) causes out-of-bounds table indexing in stock v309.
         * Keep our own per-key table instead of letting stock touch it.
         */
        if (cmd_buf[3] == 0xFBu) {
            topdz_apply(
                g_top_dz, cmd_buf[4], cmd_buf[5], (const uint8_t *)&cmd_buf[10]);
            cmd_buf[0] = 0;   /* mark command handled */
            return 1;         /* intercepted */
        }
        return 0;             /* passthrough to stock handler for other sub-commands */
    }

    case 0xE5: {
        /* GET_MULTI_MAGNETISM
         * Sub-command 0xFB (TOP_DEADZONE) reads out-of-bounds garbage in stock v309.
         * Serve our own table and pass every other sub-command (including
         * calibration) through untouched.
         */
        if (cmd_buf[3] == 0xFBu) {
            uint32_t page = cmd_buf[5];
            /* The 64-byte response payload starts at cmd_buf[2] (frame byte 0),
             * exactly like GET_CAL_LATCH/GET_RAW_ADC below. */
            volatile uint16_t *resp = (volatile uint16_t *)&cmd_buf[2];
            for (uint32_t i = 0u; i < 32u; i++) {
                resp[i] = topdz_page_value(g_top_dz, (uint8_t)page, (uint8_t)i);
            }
            cmd_buf[0] = 0;
            return 1;
        }
        return 0;
    }

    case 0xE9: {
        /* GET_CAL_FLASH (patch-only): paged read of the 16 KB calibration
         * region at 0x08032000. Request cmd_buf[3] = page 0..255; response is
         * 64 bytes at cmd_buf[2] (no command echo, like the other paged GETs).
         * Read-only; stock v309 has no 0xE9 handler. */
        uint32_t page = cmd_buf[3];
        const volatile uint8_t *src =
            (const volatile uint8_t *)(0x08032000u + (page * 64u));
        volatile uint8_t *dst = &cmd_buf[2];
        for (uint32_t i = 0u; i < 64u; i++) {
            dst[i] = src[i];
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xEB: {
        /* On-device macro recording control/read (patch-only).
         *   [0xEB, 0] start, [0xEB, 1] stop, [0xEB, 2] clear
         *   [0xEB, 3, page] read 64 event bytes
         *   [0xEB, 4] status -> buf[3]=active, buf[4..5]=count LE
         */
        uint8_t sub = cmd_buf[3];
        if (sub == 0u) {
            if ((DWT_CTRL & DWT_CTRL_CYCCNTENA) == 0u) {
                dwt_init();
            }
            for (uint32_t i = 0u; i < REC_COLUMNS; i++) {
                g_rec_edges.prev[i] = KEY_PRESSED_BITMAP[i];
            }
            g_rec_count = 0u;
            g_rec_active = 1u;
            g_rec_last_cycles = DWT_CYCCNT;
            cmd_buf[3] = 1u;
        } else if (sub == 1u) {
            g_rec_active = 0u;
            cmd_buf[3] = 0u;
            cmd_buf[4] = (uint8_t)(g_rec_count & 0xFFu);
            cmd_buf[5] = (uint8_t)(g_rec_count >> 8);
        } else if (sub == 2u) {
            g_rec_active = 0u;
            g_rec_count = 0u;
            cmd_buf[3] = 0u;
        } else if (sub == 3u) {
            uint32_t page = cmd_buf[4];
            volatile uint8_t *dst = &cmd_buf[2];
            const uint8_t *src = (const uint8_t *)g_rec_events;
            for (uint32_t i = 0u; i < 64u; i++) {
                uint32_t idx = (page * 64u) + i;
                dst[i] = (idx < sizeof g_rec_events) ? src[idx] : 0u;
            }
        } else if (sub == 4u) {
            cmd_buf[3] = g_rec_active;
            cmd_buf[4] = (uint8_t)(g_rec_count & 0xFFu);
            cmd_buf[5] = (uint8_t)(g_rec_count >> 8);
        }
        cmd_buf[0] = 0;
        return 1;
    }

    default:
        return 0;   /* passthrough to stock firmware */
    }
}
