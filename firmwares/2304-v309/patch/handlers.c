/*
 * handlers.c — Standard RT & Extension patch for MonsGeek FUN60 Pro (dev_id 2304, fw v309)
 *
 * Provides two hooks:
 *   1. handle_rt_eval (filter on the Mode 0 / RT per-key evaluation @ 0x0800E26C):
 *      When g_rt_flavour == 0 (bounded, the patch's own engine):
 *        Runs the 3-state IDLE -> PRESSED -> HELD machine in rt_core.h. A press
 *        past actuation arms the stock engine; a lift into the hysteresis band
 *        keeps the key held; a lift below the band force-releases it and
 *        disarms; a real re-press past actuation arms it again.
 *      When g_rt_flavour is 1 (continuous) or 2 (relative):
 *        Returns 0 (passes through to the stock CRT engine unmodified).
 *
 *   2. handle_vendor_cmd (filter on vendor_command_dispatch @ 0x08011BF8):
 *      Intercepts vendor commands before the stock switch table:
 *        - 0xE7: GET_PATCH_INFO — magic 0xCAFE, version 1, capability bitmask
 *          (standard_rt | turbo | priority_scan | cal_latch)
 *        - 0x07: SET_LEDPARAM   — observed only: re-latches Turbo dim after a redraw
 *        - 0x1F: SET_RTMODE     — sets g_rt_flavour (0 = bounded, 1 = continuous, 2 = relative)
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
 *        - 0xA6: GET_RT_TRACE   - read-only per-key RT diagnostic (stock latch,
 *          relative peak, patch state, filtered ADC, depth and trigger points)
 *        - 0xA7: SET_ADC_VARIANT - switch the ADC filter variant for interleaved A/B
 *        - 0xA9: SET_POST_GATE   - enable the conservative idle post-scan skip
 *        - 0xA8: GET_USB_STATE  - read-only dump of the USB device struct
 *        - 0xE9: GET_CAL_FLASH  - paged read of the calibration flash region
 *        - 0xEB: macro recording control/read (start, stop, clear, page, status)
 *        - 0x65 / 0xE5 sub 0xFB — absorb the stock out-of-bounds top-deadzone
 *      Stock v309 has no handler for the extension opcodes (0x1F, 0x9F, 0x20,
 *      0xA0, 0x21, 0xA1, 0x22, 0xA2, 0xA3, 0xA6, 0xA7, 0xA8, 0xA9, 0xE9, 0xEB), so they cannot collide
 *      with the vendor app's own command set; 0x07, 0x1E and 0x65/0xE5 exist in
 *      stock and are only observed/absorbed here.
 *      All other commands return 0 (passthrough to original firmware dispatch).
 */

#include <stdint.h>

#include "adc_filter_core.h"
#include "cal_latch_core.h"
#include "bench_core.h"
#include "cfg_nvs_core.h"
#include "cfg_save_core.h"
#include "entry_shift_core.h"
#include "led_dim_core.h"
#include "patch_info_core.h"
#include "post_gate_core.h"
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

/* clang lowers a bulk zero loop to __aeabi_memclr even in a freestanding
 * build. Provide it locally (the stock runtime is not linked here) and keep the
 * stores volatile so the loop is not folded into a call to itself. */
__attribute__((section(".text2")))
void __aeabi_memclr(void *dst, uint32_t len) {
    volatile uint8_t *p = (volatile uint8_t *)dst;
    while (len-- > 0u) {
        *p++ = 0u;
    }
}

#define PATCH_INIT_MAGIC  0x5A3C96A5u
static volatile uint32_t patch_magic;

/* Rapid Trigger flavour (persisted in the config NVS):
 *   0 = bounded (patch 3-state engine, hysteresis band under actuation) [DEFAULT]
 *   1 = continuous (stock CRT)
 *   2 = relative (stock CRT's peak/valley tracking)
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
static uint8_t  g_prio_cols_n;      /* popcount of g_prio_col_mask */
static uint8_t  g_prio_row_mask[14]; /* per-col bitmask of prioritized rows 0..5 */
static uint8_t  g_prio_keys[PRIO_MAX_KEYS];
static uint8_t  g_prio_key_count;
static prio_sched_t g_prio_sched;
static uint8_t  g_scanned_rows_mask;
static uint8_t  g_key_cbc[84];     /* per-key 8-sample ring index 0..7 */
static int8_t   g_adc_vel[84];     /* per-key movement accumulator for filter tier */
static uint16_t g_adc_out[84];     /* per-key last reported value (Schmitt) */
/* Runtime filter variant (vendor 0xA7): 0 = legacy, 1 = tuned default. */
static uint8_t  g_adc_variant;   /* set to the tuned default in patch_slow_init */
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
    if ((g_prio_col_mask & (uint16_t)(1u << col)) == 0u) {
        g_prio_cols_n++;
    }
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
    g_prio_cols_n = 0u;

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
                                   uint8_t *out_prio_mode, uint32_t *out_lo, uint32_t *out_hi,
                                   uint16_t *out_top) {
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    cfg_nvs_t defaults = {2u, 0u, 0u, 0u, 0u}; /* Dim, standard RT, priority off */
    cfg_nvs_t cfg = cfg_nvs_parse((const uint32_t *)nvs, TURBO_NVS_SLOTS, defaults);
    *out_turbo = cfg.turbo;
    *out_rt = cfg.rt;
    *out_prio_mode = cfg.prio_mode;
    *out_lo = cfg.lo;
    *out_hi = cfg.hi;
    for (uint32_t i = 0u; i < CFG_NVS_TOPDZ_KEYS; i++) {
        out_top[i] = cfg.top_dz[i];
    }
}

static uint8_t top_dz_equal(const uint16_t *a, const uint16_t *b) {
    for (uint32_t i = 0u; i < CFG_NVS_TOPDZ_KEYS; i++) {
        if (a[i] != b[i]) {
            return 0u;
        }
    }
    return 1u;
}

static uint8_t top_dz_any(const uint16_t *a) {
    for (uint32_t i = 0u; i < CFG_NVS_TOPDZ_KEYS; i++) {
        if (a[i] != 0u) {
            return 1u;
        }
    }
    return 0u;
}

__attribute__((noinline, section(".text2")))
static void save_config_to_flash(void) {
    uint32_t primask;
    __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");

    /* Every field is read after masking interrupts and compared here: a vendor
     * SET in the ISR must not be missed by the compare or split a record
     * between an old header and a new payload. */
    uint8_t dt, dr, dpm;
    uint32_t dlo, dhi;
    uint16_t dtop[CFG_NVS_TOPDZ_KEYS];
    load_config_from_flash(&dt, &dr, &dpm, &dlo, &dhi, dtop);
    if (dt == g_turbo_mode && dr == g_rt_flavour &&
        dpm == g_prio_mode && dlo == g_prio_lo && dhi == g_prio_hi &&
        top_dz_equal(dtop, g_top_dz)) {
        if ((primask & 1u) == 0u) {
            __asm__ volatile("cpsie i" ::: "memory");
        }
        return;
    }

    uint8_t has_top = top_dz_any(g_top_dz);
    uint32_t need = 3u + (has_top != 0u ? CFG_NVS_TOPDZ_WORDS : 0u);
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    cfg_nvs_slot_t target = cfg_nvs_next_slot((const uint32_t *)nvs, TURBO_NVS_SLOTS, need);
    uint32_t slot = target.slot;
    uint32_t w0 = cfg_nvs_pack_top(g_turbo_mode, g_rt_flavour, g_prio_mode, has_top);
    uint32_t lo = cfg_nvs_encode_payload(g_prio_lo);
    uint32_t hi = cfg_nvs_encode_payload(g_prio_hi);

    FN_FLASH_UNLOCK();
    if (target.erase != 0u) {
        FN_FLASH_ERASE_PAGE(TURBO_NVS_ADDR);
        slot = 0u;
    }
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + (slot * 4u), w0);
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + ((slot + 1u) * 4u), lo);
    FN_FLASH_PROG_WORD(TURBO_NVS_ADDR + ((slot + 2u) * 4u), hi);
    if (has_top != 0u) {
        for (uint32_t j = 0u; j < CFG_NVS_TOPDZ_WORDS; j++) {
            uint32_t v = (uint32_t)g_top_dz[j * 2u]
                       | ((uint32_t)g_top_dz[(j * 2u) + 1u] << 16);
            FN_FLASH_PROG_WORD(
                TURBO_NVS_ADDR + ((slot + 3u + j) * 4u),
                cfg_nvs_encode_payload(v));
        }
    }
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
    /* Tuned ADC filter is the default; 0xA7 can still select the legacy one. */
    g_adc_variant = 1u;

    uint8_t init_cbc = (*(volatile uint8_t *)0x20003CD8u) & 7u;
    /* The EMA previous-sample buffer lives in stock SRAM, not in our BSS, so
     * it is not cleared by the BSS loop. On a cold boot it holds arbitrary
     * values; the filter's `prev == 0` check only catches zero, so a random
     * nonzero seed produced a wild transient on the first samples. (The output
     * buffer needs no clear: every scan overwrites the entry it reads.) */
    volatile uint16_t *ema_state = (volatile uint16_t *)0x20003300u;
    /* The filter's slots are at byte offsets col*12 + row*2 (max 166), i.e. the
     * whole 168-byte seed region is 84 u16 entries. Clear it contiguously:
     * indexing this u16 array by the byte offset would touch the wrong half. */
    for (uint32_t i = 0u; i < 84u; i++) {
        g_key_cbc[i] = init_cbc;
        ema_state[i] = 0u;
    }

    uint8_t turbo, rt, pm;
    uint32_t lo, hi;
    load_config_from_flash(&turbo, &rt, &pm, &lo, &hi, g_top_dz);
    g_rt_flavour = cfg_nvs_rt_flavour(rt);
    apply_turbo_state(turbo);
    apply_priority_state(pm, lo, hi);
}

/* Kept out of line: the hot hooks only pay one compare, while the guarded
 * init runs at most once. The vendor hook can run from the USB ISR while the
 * main loop is inside patch_slow_init (which clears the magic first), so mask
 * interrupts and re-check before initialising. */
__attribute__((noinline, section(".text2")))
static void patch_init_guarded(void) {
    uint32_t primask;
    __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");
    if (patch_magic != PATCH_INIT_MAGIC) {
        patch_slow_init();
    }
    if ((primask & 1u) == 0u) {
        __asm__ volatile("cpsie i" ::: "memory");
    }
}

static inline void ensure_patch_init(void) {
    if (__builtin_expect(patch_magic != PATCH_INIT_MAGIC, 0)) {
        patch_init_guarded();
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
 * behaviour counter-strafing players dislike. The band under actuation is
 * meant to release at the same depth no matter how hard the key was hit.
 *
 * The stock handler still runs after this hook, but the hook keeps the stock
 * per-key latch clear while this machine owns a held key, so the stock
 * relative release cannot fire; stock only fires the absolute press and
 * re-pins its peak. Verified on hardware with GET_RT_TRACE (see rt_core.h). */
static uint8_t g_rt_state[RT_STATE_COUNT];



static int rt_eval_body(uint32_t row, uint32_t col) {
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
        /* Clear, do not set: with the latch clear the stock absolute press path
         * fires and re-pins its peak. Setting it here skipped that path, so the
         * stock relative engine owned the release (confirmed by rt-trace). */
        *rt_armed_ptr = 0u;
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

    /* While the patch owns a held key, keep the stock latch clear before the
     * stock handler runs. It then skips its relative release (the early-release
     * path) and, at depth >= act, its absolute path re-pins peak = depth. On a
     * re-press the absolute path fires too, because the latch is clear. */
    if (g_rt_state[idx] == 1u) {
        *rt_armed_ptr = 0u;
    }

    return 0;   /* Always continue into original 0x0800E26C with registers intact */
}

static int snaptap_eval_body(uint32_t row, uint32_t col) {
    ensure_patch_init();

    if (g_rt_flavour != 0u || row >= 6u || col >= 14u) {
        return 0;
    }

    /* SnapTap base mode (7) with RT flag (0x80) enabled -> 0x87 */
    uint8_t mode = *KEY_MODE_ADDR;
    if ((mode & 0x87u) != 0x87u) {
        return 0;
    }

    /* SnapTap has its own per-key latch at 0x200012D0 + key_idx (seen in the
     * stock handler as [0x2000101C + idx + 0x2B4]); the RT latch at
     * 0x200022D0 + col*12 + row*2 belongs to the mode-0 engine and is not
     * maintained for a SnapTap key. Using it made this whole block dead (or,
     * worse, act on a stale RT state left by an earlier mode). */
    volatile uint16_t *st_armed_ptr =
        (volatile uint16_t *)(0x2000101Cu + (col * 6u) + row + 0x2B4u);

    if (*st_armed_ptr == 0u) {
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
    *st_armed_ptr = out.armed;

    return 0;   /* Always continue into original 0x0800F1BC with registers intact */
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

/* HCLK: the stock clock routine at 0x080146B0 decodes the RCC PLL registers
 * (0x40023804/0x40023808/0x400238A0/0x400238A4), applies the AHB prescaler via
 * the shift table at 0x0801E4A0 and stores the result here. Reading its answer
 * beats hardcoding 216 MHz, with a sanity range and fallback. */
#define SYSTEM_CORE_CLOCK_ADDR (*(volatile uint32_t *)0x20000170u)
#define BENCH_HCLK_FALLBACK    216000000u
static uint32_t g_hclk_hz;

static uint32_t bench_hclk_hz(void) {
    if (g_hclk_hz == 0u) {
        uint32_t hz = SYSTEM_CORE_CLOCK_ADDR;
        g_hclk_hz = (hz >= 1000000u && hz <= 400000000u) ? hz : BENCH_HCLK_FALLBACK;
    }
    return g_hclk_hz;
}
#define g_scan_cycles_acc (g_bench.cycles_acc)
#define g_loop_time_min  (g_bench.min)
#define g_loop_time_max  (g_bench.max)
#define g_loop_time_last (g_bench.last)
#define g_sample_count   (g_bench.samples)

/* Set to 0 on the compiler command line to bench the period alone: the A/B
 * against the default (1) measures the profiler's own cost instead of guessing
 * it from instruction counts. */
#ifndef SCAN_PROF
#define SCAN_PROF 1
#endif

/* Time spent inside one matrix-scan pass (entry hook -> exit hook end), in
 * DWT cycles. Comparing its max with the full start-to-start period says
 * whether a long interval is scan work or post-scan main-loop work. */
static uint32_t g_scan_t0;
static uint32_t g_scan_max;
static uint32_t g_scan_acc;
static uint32_t g_scan_n;
/* Explicit post-scan segment: period(entry-to-entry) - previous scan body. */
static uint32_t g_prev_entry;
static uint8_t  g_prev_entry_valid;
static uint32_t g_last_body;
static uint32_t g_post_max;
static uint32_t g_post_acc;
static uint32_t g_post_n;
/* Attribution inside the post-scan gap: time from our exit hook to the
 * 0x0800FB40 entry, and from that entry to the next scan entry (its tail). */
static uint32_t g_scan_exit_t;
static uint8_t  g_post_entry_seen;
static uint32_t g_post_entry_t;
static uint32_t g_to_post_max, g_to_post_acc, g_to_post_n;
static uint32_t g_post_tail_max, g_post_tail_acc, g_post_tail_n;
/* Duration of the stock post-scan routine itself, bracketed at its main
 * return path (0x0801086C `pop.w {r4-r11, pc}`). */
static uint8_t  g_in_post;
static uint32_t g_post_start;
static uint32_t g_post_dur_max, g_post_dur_acc, g_post_dur_n;
/* Max post-scan duration per FN_KEY_EVENT count emitted inside the routine
 * (last bucket is ">= 14"). Exposed through 0xA8 page 0xFD. Counting emitted
 * events tracks the pending-state work better than the held-key bitmap, which
 * was zero even for the worst measured duration. */
#define POST_COUNT_BUCKETS 15u
static uint32_t g_post_dur_by_count[POST_COUNT_BUCKETS];
static uint8_t  g_post_events;
/* Counts of the two events being correlated: completed post-scan runs and
 * stores to its pending flag at 0x08011856 (TIM4 path). */
static uint32_t g_pending_store_n;
/* Runtime switch (vendor 0xA9) for skipping the idle TIM4-driven call. */
static uint8_t  g_post_gate;
static post_gate_state_t g_post_gate_state;

/* Edge -> USB IN completion latency state (GET_BENCH page 2). The handlers
 * live below the bench block; the state is here so bench_reset can clear it. */
#define IN_LAT_EP_MAX 8u
static uint32_t g_edge_cycles;
static uint8_t  g_edge_valid;
static uint32_t g_in_ep_max[IN_LAT_EP_MAX];
static uint32_t g_in_acc;
static uint32_t g_in_n;
static uint32_t g_in_edges;
static uint32_t g_in_last_ep;

/* Per-column scan-body max (GET_BENCH page 3): which column costs the most. */
#define SCAN_COL_MAX 14u
static uint32_t g_scan_max_by_col[SCAN_COL_MAX];
static uint32_t g_scan_count_by_col[SCAN_COL_MAX];
static uint8_t  g_scan_col;

static void dwt_init(void) {
    DEM_CR |= DEM_CR_TRCENA;
    DWT_CYCCNT = 0;
    DWT_CTRL |= DWT_CTRL_CYCCNTENA;
}

/* ── Per-handler cycle attribution (GET_BENCH page 4) ──────────────────────
 * Five DWT brackets: ADC filter, RT eval, SnapTap eval, stuck-key watchdog and
 * the on-device recorder. Each keeps max/acc/count; the page serves max and
 * the computed average. */
#define PERF_COUNT 5u
enum { PERF_ADC = 0, PERF_RT, PERF_SNAPTAP, PERF_WD, PERF_REC };
typedef struct {
    uint32_t max;
    uint32_t acc;
    uint32_t n;
} perf_stat_t;
static perf_stat_t g_perf[PERF_COUNT];

/* Press->IN split: whether the press edge happened inside the 200 Hz
 * post-scan routine (which can add up to 5 ms of wait). */
static uint8_t g_edge_in_post;
static perf_stat_t g_in_post_stat;
static perf_stat_t g_in_direct_stat;

/* Full edge -> IN: timestamp at the actuation crossing (depth dispatch),
 * closed by the next EP1 IN completion. */
static uint32_t g_first_edge_t;
static perf_stat_t g_edge_to_in;

static inline void perf_stat_record(perf_stat_t *p, uint32_t dt) {
    if (dt > p->max) {
        p->max = dt;
    }
    /* Keep the average meaningful if the 32-bit accumulator wraps. */
    if (p->acc > 0xFFFFFFFFu - dt) {
        p->acc >>= 1;
        p->n >>= 1;
    }
    p->acc += dt;
    p->n++;
}

static inline void perf_record(uint32_t id, uint32_t dt) {
    if (id < PERF_COUNT) {
        perf_stat_record(&g_perf[id], dt);
    }
}

/* Timed wrappers for the two hooks whose bodies are defined earlier. They
 * live in .text2: the 4 KB patch hole is for hooks and hot helpers only. */
__attribute__((section(".text2")))
int handle_rt_eval(uint32_t row, uint32_t col) {
    uint8_t on = g_bench_enabled;
    uint32_t t0 = (on != 0u) ? DWT_CYCCNT : 0u;
    int r = rt_eval_body(row, col);
    if (on != 0u) {
        perf_record(PERF_RT, DWT_CYCCNT - t0);
    }
    return r;
}

__attribute__((section(".text2")))
int handle_snaptap_eval(uint32_t row, uint32_t col) {
    uint8_t on = g_bench_enabled;
    uint32_t t0 = (on != 0u) ? DWT_CYCCNT : 0u;
    int r = snaptap_eval_body(row, col);
    if (on != 0u) {
        perf_record(PERF_SNAPTAP, DWT_CYCCNT - t0);
    }
    return r;
}

/* ── ISR and post-wait brackets (GET_BENCH page 5) ────────────────────────
 * USB IN handler: entry 0x08015C04 (push.w), exit 0x08015D24 (pop.w).
 * The 200 Hz post routine runs every 5 ms. Its wait is measured from the
 * first new pressed bit seen at a scan exit to the entry at 0x0800FB42; a
 * report sent directly (outside post) clears the pending stamp. */
static uint32_t g_isr_usb_t0;
static uint8_t  g_isr_usb_on;
static uint32_t g_isr_usb_entries;
static perf_stat_t g_isr_usb;

static uint32_t g_pending_t;
static uint32_t g_pending_arms;
static uint8_t  g_pressed_prev[14];
static perf_stat_t g_post_wait;

__attribute__((section(".text2")))
int handle_usb_isr_entry(void) {
    if (g_bench_enabled != 0u) {
        g_isr_usb_t0 = DWT_CYCCNT;
        g_isr_usb_on = 1u;
        g_isr_usb_entries++;
    }
    return 0;
}

__attribute__((section(".text2")))
int handle_usb_isr_exit(void) {
    if (g_bench_enabled != 0u && g_isr_usb_on != 0u) {
        perf_stat_record(&g_isr_usb, DWT_CYCCNT - g_isr_usb_t0);
        g_isr_usb_on = 0u;
    }
    return 0;
}

/* ── Depth Dispatch Top-Deadzone Clamp (0x0800DF18) ──────────────────────────
 *
 * 0x0800DC64 computes a key's travel and at 0x0800DF18 calls the per-key
 * dispatcher 0x0800E560 with r0=row, r1=col, r2=depth. The dispatcher stores
 * that depth to 0x200047B8, which the mode handlers read (normal mode at
 * 0x0800D788, RT at 0x0800E26C, SnapTap at 0x0800F1BC). Clamping here, before
 * dispatch, gives normal-mode keys the top deadzone too, not just RT/SnapTap.
 * It also timestamps the first actuation crossing for the full edge->IN metric.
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
        if (g_bench_enabled != 0u && g_first_edge_t == 0u) {
            uint32_t act = *KEY_ACT_ADDR;
            uint8_t pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
            if (act > 0u && depth >= act && pressed == 0u) {
                g_first_edge_t = DWT_CYCCNT;
            }
        }
    }
    FN_KEY_EVAL(row, col, depth);
}

static void bench_reset(void) {
    bench_state_reset(&g_bench);
    g_scan_t0 = 0u;
    g_scan_max = 0u;
    g_scan_acc = 0u;
    g_scan_n = 0u;
    g_prev_entry = 0u;
    g_prev_entry_valid = 0u;
    g_last_body = 0u;
    g_post_max = 0u;
    g_post_acc = 0u;
    g_post_n = 0u;
    g_scan_exit_t = 0u;
    g_post_entry_seen = 0u;
    g_post_entry_t = 0u;
    g_to_post_max = g_to_post_acc = g_to_post_n = 0u;
    g_post_tail_max = g_post_tail_acc = g_post_tail_n = 0u;
    g_in_post = 0u;
    g_post_start = 0u;
    g_post_dur_max = g_post_dur_acc = g_post_dur_n = 0u;
    g_post_events = 0u;
    g_pending_store_n = 0u;
    g_edge_cycles = 0u;
    g_edge_valid = 0u;
    for (uint32_t i = 0u; i < IN_LAT_EP_MAX; i++) {
        g_in_ep_max[i] = 0u;
    }
    g_in_acc = 0u;
    g_in_n = 0u;
    g_in_edges = 0u;
    g_in_last_ep = 0u;
    for (uint32_t i = 0u; i < SCAN_COL_MAX; i++) {
        g_scan_max_by_col[i] = 0u;
        g_scan_count_by_col[i] = 0u;
    }
    g_scan_col = 0u;
    for (uint32_t i = 0u; i < PERF_COUNT; i++) {
        g_perf[i].max = 0u;
        g_perf[i].acc = 0u;
        g_perf[i].n = 0u;
    }
    g_isr_usb = (perf_stat_t){0u, 0u, 0u};
    g_isr_usb_on = 0u;
    g_isr_usb_entries = 0u;
    g_post_wait = (perf_stat_t){0u, 0u, 0u};
    g_pending_t = 0u;
    g_pending_arms = 0u;
    for (uint32_t i = 0u; i < 14u; i++) {
        g_pressed_prev[i] = 0u;
    }
    g_edge_in_post = 0u;
    g_in_post_stat = (perf_stat_t){0u, 0u, 0u};
    g_in_direct_stat = (perf_stat_t){0u, 0u, 0u};
    g_first_edge_t = 0u;
    g_edge_to_in = (perf_stat_t){0u, 0u, 0u};
    /* The per-event-count histogram is deliberately not cleared here: it
     * accumulates over a multi-run window (each bench run is capped at 5 s)
     * so a human has time to press keys reliably. It starts zero at boot. */
}

/* ── Edge -> USB IN completion latency (GET_BENCH page 2) ──────────────────
 * The edge is timestamped at press_hid_key (0x080078FC). IN completions are
 * timestamped in the OTG IN handler right before its per-endpoint copy call
 * (0x08015CDE: r2 = endpoint number, r3 = remaining length). Only EP1 (the
 * boot-keyboard IN endpoint 0x81) closes an edge; every endpoint still updates
 * its own max, so the EP1 assumption is visible in the returned data. */
__attribute__((section(".text2")))
int handle_press_edge(uint32_t usage) {
    (void)usage;
    if (g_bench_enabled != 0u) {
        g_edge_cycles = DWT_CYCCNT;
        g_edge_in_post = (g_in_post != 0u) ? 1u : 0u;
        if (g_edge_in_post == 0u) {
            g_pending_t = 0u;  /* already reported outside the post path */
        }
        g_edge_valid = 1u;
        g_in_edges++;
    }
    return 0;
}

__attribute__((section(".text2")))
int handle_usb_in_complete(uint32_t base, uint32_t buf, uint32_t ep, uint32_t len) {
    (void)base; (void)buf; (void)len;
    if (g_bench_enabled == 0u || g_edge_valid == 0u) {
        return 0;
    }
    uint32_t now = DWT_CYCCNT;
    uint32_t dt = now - g_edge_cycles;
    uint32_t e = ep & (IN_LAT_EP_MAX - 1u);
    if (dt > g_in_ep_max[e]) {
        g_in_ep_max[e] = dt;
    }
    g_in_last_ep = ep;
    if (ep == 1u) {
        /* Keep the average meaningful across an accumulator wrap. */
        if (g_in_acc > 0xFFFFFFFFu - dt) {
            g_in_acc >>= 1;
            g_in_n >>= 1;
        }
        g_in_acc += dt;
        g_in_n++;
        perf_stat_record(g_edge_in_post ? &g_in_post_stat : &g_in_direct_stat, dt);
        if (g_first_edge_t != 0u) {
            perf_stat_record(&g_edge_to_in, now - g_first_edge_t);
            g_first_edge_t = 0u;
        }
        g_edge_valid = 0u;
    }
    return 0;
}

/* Entry of the stock post-scan routine at 0x0800FB40 (hooked at +2, after the
 * base pointer load). Splits the post-scan gap into "before it runs" and "its
 * tail until the next scan". Returns 0 so the stock instruction still runs. */
__attribute__((section(".text2")))
int handle_post_scan_entry(void) {
    ensure_patch_init();
    if (g_bench_enabled != 0u) {
        uint32_t now = DWT_CYCCNT;
        /* How long the first newly pressed key waited for this 200 Hz tick. */
        if (g_pending_t != 0u) {
            perf_stat_record(&g_post_wait, now - g_pending_t);
            g_pending_t = 0u;
        }
        uint32_t gap = now - g_scan_exit_t;
        if (gap > g_to_post_max) {
            g_to_post_max = gap;
        }
        g_to_post_acc += gap;
        g_to_post_n++;
        g_post_entry_t = now;
        g_post_entry_seen = 1u;
        g_post_start = now;
        g_in_post = 1u;
        g_post_events = 0u;
    }
    return 0;
}

/* Store to the post-scan pending flag at 0x08011856 (TIM4 update path).
 * Correlated with the completed-run count to see whether it truly drives the
 * routine or is dead code. */
__attribute__((section(".text2")))
int handle_pending_flag_store(void) {
    if (g_bench_enabled != 0u) {
        g_pending_store_n++;
    }
    if (g_post_gate == 0u) {
        return 0;
    }
    uint8_t any = 0u;
    for (uint32_t i = 0u; i < 14u; i++) {
        if (KEY_PRESSED_BITMAP[i] != 0u) {
            any = 1u;
            break;
        }
    }
    /* Return 1 to skip the displaced store (the stub then returns to the
     * caller). The predicate never skips two ticks in a row. */
    if (post_gate_suppress(&g_post_gate_state, 1u, DWT_CYCCNT, any,
                           POST_GATE_HOLD_CYCLES) != 0u) {
        return 1;
    }
    return 0;
}

/* Key events emitted while inside the post-scan routine are counted here; the
 * exit bucket correlates their number with the measured duration. */
__attribute__((section(".text2")))
int handle_key_event_prof(void) {
    if (g_bench_enabled != 0u && g_in_post != 0u && g_post_events < 255u) {
        g_post_events++;
    }
    return 0;
}

/* Main return of the stock post-scan routine at 0x0801086C. The stub runs the
 * displaced `pop.w {r4-r11, pc}` afterwards, so this is only a timestamp. */
__attribute__((section(".text2")))
int handle_post_scan_exit(void) {
    if (g_bench_enabled != 0u && g_in_post != 0u) {
        uint32_t dt = DWT_CYCCNT - g_post_start;
        g_in_post = 0u;
        if (dt > g_post_dur_max) {
            g_post_dur_max = dt;
        }
        g_post_dur_acc += dt;
        g_post_dur_n++;
        /* Real event work keeps the suppression window open. */
        if (g_post_gate != 0u && g_post_events != 0u) {
            g_post_gate_state.last_activity = DWT_CYCCNT;
        }
        uint32_t bucket = g_post_events;
        if (bucket >= POST_COUNT_BUCKETS) {
            bucket = POST_COUNT_BUCKETS - 1u;
        }
        if (dt > g_post_dur_by_count[bucket]) {
            g_post_dur_by_count[bucket] = dt;
        }
    }
    return 0;
}

/* ── Matrix Scan Hook ─────────────────────────────────────────────────────── */

static void stuck_key_watchdog(void);

/* Current column byte in stock SRAM: the column being scanned during a pass,
 * and the column just scanned at the exit hook (it is advanced at the end). */
#define CUR_COL_ADDR    (*(volatile uint8_t  *)0x20002925u)

/* Capture matrix edges while recording. Runs every scan; the inactive case is
 * one branch. */
__attribute__((section(".text2")))
static void record_poll_body(void) {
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

/* Only time the recorder while it is actually capturing; the inactive call is
 * one branch and would otherwise dominate its average. */
__attribute__((section(".text2")))
static void record_poll(void) {
    if (g_rec_active == 0u) {
        record_poll_body();
        return;
    }
    uint8_t on = g_bench_enabled;
    uint32_t t0 = (on != 0u) ? DWT_CYCCNT : 0u;
    record_poll_body();
    if (on != 0u) {
        perf_record(PERF_REC, DWT_CYCCNT - t0);
    }
}

/* Runs once per pass (not per key); keeping it in .text2 leaves the 4 KB patch
 * hole for hooks and hot per-key helpers. Measured neutral (21.5 vs 21.6 kHz). */
__attribute__((section(".text2")))
int handle_matrix_scan(void) {
    ensure_patch_init();
    uint8_t profiling = g_bench_enabled;
    uint32_t now = 0u;
    if (profiling != 0u) {
        now = DWT_CYCCNT;
#if SCAN_PROF
        /* Close the tail measurement opened when 0x0800FB40 ran. */
        if (g_post_entry_seen != 0u) {
            uint32_t tail = now - g_post_entry_t;
            if (tail > g_post_tail_max) {
                g_post_tail_max = tail;
            }
            g_post_tail_acc += tail;
            g_post_tail_n++;
            g_post_entry_seen = 0u;
        }
        /* Post-scan segment of the previous pass: entry-to-entry period minus
         * that pass's measured body. This attributes the gap explicitly
         * instead of comparing two maxima. */
        if (g_prev_entry_valid != 0u) {
            uint32_t period = now - g_prev_entry;
            uint32_t post = period - g_last_body;
            if (post > g_post_max) {
                g_post_max = post;
            }
            g_post_acc += post;
            g_post_n++;
        }
        g_prev_entry = now;
        g_prev_entry_valid = 1u;
        /* Start the body measurement before the watchdog so its cost is
         * attributed to the scan body, not to "post-scan" work. */
        g_scan_t0 = now;
        g_scan_col = CUR_COL_ADDR;
        if (g_scan_col >= SCAN_COL_MAX) {
            g_scan_col = 0u;
        }
        g_scan_count_by_col[g_scan_col]++;
#endif
    }
    g_scanned_rows_mask = 0u;
    stuck_key_watchdog();
    record_poll();

    if (profiling == 0u) {
        return 0;   /* Proceed with zero profiling overhead when telemetry is disabled */
    }

    /* Measure loop time (interval between scan entries; wrap-safe). */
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

__attribute__((section(".text2")))
static void stuck_key_watchdog_body(void) {
    /* 14 bytes as 3 words + 1 halfword; any set bit = key held. */
    uint32_t any_pressed =
        ((volatile uint32_t *)0x20005E3Cu)[0] |
        ((volatile uint32_t *)0x20005E3Cu)[1] |
        ((volatile uint32_t *)0x20005E3Cu)[2] |
        ((volatile uint16_t *)0x20005E3Cu)[6];

    if (any_pressed == 0u) {
        /* At rest: learn one column's rest baseline every few scans (6 keys).
         * g_adc_out is the filtered raw ADC estimate. A held key skips this:
         * learning is only meaningful at rest, and it removes six wd_learn
         * calls per scan exactly while the keyboard is being used. */
        uint32_t learn_col = g_rest_learn_col;
        g_rest_learn_col = (uint8_t)((g_rest_learn_col + 1u) % 14u);
        for (uint32_t row = 0u; row < 6u; row++) {
            uint32_t idx = (learn_col * 6u) + row;
            uint16_t dep = CAL_PROGRESS_TABLE[idx];
            wd_learn(&g_wd[idx], g_adc_out[idx], dep);
            /* The RT hook is not called below the 0.10 mm depth gate, so a
             * state left over from a config write would never clear at
             * rest. Nothing is pressed here, so a rest-depth key is safe
             * to return to IDLE. */
            if (g_rt_state[idx] != 0u && dep <= RT_REST_COUNTS) {
                g_rt_state[idx] = 0u;
            }
        }
        /* At rest the loop below cannot do anything: every pressed bit is 0. */
        return;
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
                /* SnapTap's own armed latch (0x200012D0 + idx), the one its
                 * handler checks, must be cleared too or a forced release can
                 * re-inject the key on the next scan. */
                *(volatile uint16_t *)(0x2000101Cu + idx + 0x2B4u) = 0u;
                /* Same latch the SnapTap hook uses (partner bookkeeping):
                 * leaving it set would block the partner from re-engaging. */
                *(volatile uint8_t *)(0x2000101Cu + idx + 0x14ACu) = 0u;
                g_rt_state[idx] = 0u;
            }
        }
    }
}

__attribute__((section(".text2")))
static void stuck_key_watchdog(void) {
    uint8_t on = g_bench_enabled;
    uint32_t t0 = (on != 0u) ? DWT_CYCCNT : 0u;
    stuck_key_watchdog_body();
    if (on != 0u) {
        perf_record(PERF_WD, DWT_CYCCNT - t0);
    }
}

#define GPIOA_SCR       (*(volatile uint32_t *)0x40020018u)
#define GPIOA_CLR       (*(volatile uint32_t *)0x40020028u)
#define GPIOC_CLR       (*(volatile uint32_t *)0x40020828u)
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
    ensure_patch_init();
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

__attribute__((section(".text2")))
void handle_matrix_scan_exit(void) {
    ensure_patch_init();
    /* The scheduler only writes 0..13, but this byte is stock SRAM: one
     * corrupted value would underflow the flush loop (14 - col) into a
     * multi-billion-iteration hang and index past the 84-entry tables. */
    uint8_t col_done = CUR_COL_ADDR;
    if (col_done >= 14u) {
        col_done = 0u;
    }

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
        /* One column per priority pass bounds the worst case at P passes.
         * With 1-2 prioritized columns, a 1:1 cycle reaches that bound
         * (~100-200 us at 50 us/pass) instead of the 2:1 spread (200-300 us);
         * more columns keep the 2:1 balance so the background is not starved. */
        uint8_t every = (g_prio_cols_n <= 2u) ? 2u : 3u;
        prio_decision_t dec = prio_next(
            &g_prio_sched, col_done, g_prio_col_mask, every);
        next_col = dec.next_col;
        if (dec.sweep_done != 0u) {
            SWEEP_DONE_ADDR = 1u;
        }
    }

    /* Commit a pending config change only while no key is held, so the flash
     * erase cannot swallow a keystroke. USB suspend is the exception: the host
     * is gone, so flush even with a key held (cfg_save_core.h). */
    if (g_cfg_dirty != 0u) {
        /* The vendor SET runs in the USB ISR and also writes these bytes.
         * Read-modify-write them with interrupts masked so a SET arriving
         * between the read and the write-back is not lost. */
        uint32_t primask;
        __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");
        /* 14 bytes as 3 words + 1 halfword; any set bit = key held. */
        uint32_t pressed =
            ((volatile uint32_t *)0x20005E3Cu)[0] |
            ((volatile uint32_t *)0x20005E3Cu)[1] |
            ((volatile uint32_t *)0x20005E3Cu)[2] |
            ((volatile uint16_t *)0x20005E3Cu)[6];
        cfg_save_state_t save = { g_cfg_dirty, g_cfg_delay };
        cfg_save_action_t action = cfg_save_step(
            &save,
            /* Treat a disconnect like suspend: if the host is not active,
             * flush before VBUS can collapse. */
            (*USB_SUSPENDED_ADDR != 0u || *USB_STATE_ADDR != 6u) ? 1u : 0u,
            (pressed != 0u) ? 1u : 0u);
        g_cfg_dirty = save.dirty;
        g_cfg_delay = save.delay;
        if ((primask & 1u) == 0u) {
            __asm__ volatile("cpsie i" ::: "memory");
        }
        if (action == CFG_SAVE_NOW) {
            save_config_to_flash();
        }
    }

    CUR_COL_ADDR = next_col;

#if SCAN_PROF
    /* Close the scan-body measurement opened at the matrix_scan entry hook. */
    if (g_bench_enabled != 0u && g_scan_t0 != 0u) {
        uint32_t dt = DWT_CYCCNT - g_scan_t0;
        g_scan_t0 = 0u;
        if (dt > g_scan_max) {
            g_scan_max = dt;
        }
        if (g_scan_col < SCAN_COL_MAX && dt > g_scan_max_by_col[g_scan_col]) {
            g_scan_max_by_col[g_scan_col] = dt;
        }
        g_scan_acc += dt;
        g_scan_n++;
        g_last_body = dt;
        g_scan_exit_t = DWT_CYCCNT;

        /* Arm the post-wait timer on the first new pressed bit. */
        uint8_t changed = 0u;
        for (uint32_t i = 0u; i < 14u; i++) {
            uint8_t bits = KEY_PRESSED_BITMAP[i];
            if ((bits & (uint8_t)~g_pressed_prev[i]) != 0u) {
                changed = 1u;
            }
            g_pressed_prev[i] = bits;
        }
        if (changed != 0u && g_pending_t == 0u) {
            g_pending_t = g_scan_exit_t;
            g_pending_arms++;
        }
    }
#endif
}

/* ── Adaptive 4-Sample Trimmed-Mean + Movement-EMA ADC Filter ───────────────
 *
 * Replaces stock 0x08005C94..0x08005E28 (8-sample boxcar + fixed 2-EMA, ~5.1ms lag):
 *   1. Reads the 4 newest samples from the per-key 8-slot ADC ring buffer at
 *      0x20002928 + col*96 + row*16 (ring index cbc = *(uint8_t*)0x20003CD8 & 7).
 *   2. Drops the single min and max sample and averages the middle 2 (rounded),
 *      rejecting 100% of isolated 1-sample MUX/EMI spikes (an 8-boxcar leaks 1/8).
 *   3. Tracks accumulated same-direction movement (vel_state, clamped +/-120)
 *      and picks the EMA weight from that, not from the instantaneous delta:
 *        - speed <= 5: heavy 1/4 IIR, for jitter at rest;
 *        - speed <= 12: balanced 1/2;
 *        - faster: responsive 3/4 toward the new mean;
 *        - above ADC_FAST_WINDOW_SPEED, when the newest pair moves in the same
 *          direction: average just those two samples, removing the trimmed
 *          mean's lag on a real press/release.
 * A +/-1 output deadband keeps boundary noise from toggling the reported depth.
 */
static void adc_filter_body(uint32_t col, uint32_t row) {
    ensure_patch_init();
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
        &g_adc_out[key_idx],
        g_adc_variant
    );
}

__attribute__((section(".text2")))
void handle_adc_filter(uint32_t col, uint32_t row) {
    uint8_t on = g_bench_enabled;
    uint32_t t0 = (on != 0u) ? DWT_CYCCNT : 0u;
    adc_filter_body(col, row);
    if (on != 0u) {
        perf_record(PERF_ADC, DWT_CYCCNT - t0);
    }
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

/* Was in the 108-byte .dead2 hole; the init guard pushed it past that limit,
 * and .text2 has plenty of room. */
__attribute__((section(".text2")))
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
#define CAP_BENCH_HIST    (1u << 12)
#define CAP_BENCH_IN_LAT  (1u << 13)
#define CAP_BENCH_COL     (1u << 14)
#define CAP_BENCH_PERF    (1u << 15)
#define CAPABILITIES      (CAP_STANDARD_RT | CAP_TURBO | CAP_PRIORITY_SCAN | CAP_CAL_LATCH | \
                           CAP_BENCH_HIST | CAP_BENCH_IN_LAT | CAP_BENCH_COL | CAP_BENCH_PERF)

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
        /* Validate the position itself: row 6 would alias the next column's
         * row 0 through idx = col*6 + row, silently returning another key. */
        uint32_t idx = (cmd_buf[3] * 6u) + cmd_buf[4];
        if (cmd_buf[3] < 14u && cmd_buf[4] < 6u && idx < 84u) {
            const volatile uint16_t *ring =
                (const volatile uint16_t *)(0x20002928u + idx * 16u);
            raw_adc_copy_cold(
                (volatile uint16_t *)&cmd_buf[2], ring, g_key_cbc[idx]);
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xA6: {
        /* GET_RT_TRACE (patch-only, read-only): per-key snapshot for the
         * bounded-RT ownership question.
         * Request:  cmd_buf[3] = key index (0..83)
         * Response: 20 bytes at cmd_buf[2]:
         *   [0..1]  stock RT latch     [2..3]  stock relative peak
         *   [4..5]  filtered ADC       [6..7]  stock depth table (0.01 mm)
         *   [8]     patch RT state     [9]     pressed bit
         *   [10]    key mode byte      [11]    reserved
         *   [12..13] actuation         [14..15] release
         *   [16..17] RT press          [18..19] RT lift
         * The trigger struct is at 0x2000101C + col*12 + row*2 (dispatcher
         * 0x0800E560); the stock RT latch/peak are at 0x2000201C + the same
         * offset (handler 0x0800E26C). */
        uint32_t idx = cmd_buf[3];
        if (idx < 84u) {
            uint32_t col = idx / 6u;
            uint32_t row = idx % 6u;
            uint32_t off = (col * 12u) + (row * 2u);
            volatile uint16_t *resp = (volatile uint16_t *)&cmd_buf[2];
            resp[0] = *(volatile uint16_t *)(0x2000201Cu + off + 0x2B4u);
            resp[1] = *(volatile uint16_t *)(0x2000201Cu + off + 0x1B8u);
            resp[2] = g_adc_out[idx];
            resp[3] = CAL_PROGRESS_TABLE[idx];
            cmd_buf[2 + 8] = g_rt_state[idx];
            cmd_buf[2 + 9] = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
            cmd_buf[2 + 10] = *(volatile uint8_t *)(0x2000101Cu + idx);
            cmd_buf[2 + 11] = 0u;
            resp[6] = *(volatile uint16_t *)(0x2000101Cu + off + 0x7Eu);
            resp[7] = *(volatile uint16_t *)(0x2000101Cu + off + 0x17Au);
            resp[8] = *(volatile uint16_t *)(0x2000101Cu + off + 0x276u);
            resp[9] = *(volatile uint16_t *)(0x2000101Cu + off + 0x372u);
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xA7: {
        /* SET_ADC_VARIANT (patch-only, diagnostic, not persisted):
         *   cmd_buf[3] = 0 legacy filter, 1 tuned default.
         * Returns the applied value in cmd_buf[3]. The next scan starts from a
         * fresh filter state (the EMA seeds are re-zeroed) so an A/B does not
         * inherit the other variant's history. */
        g_adc_variant = (cmd_buf[3] != 0u) ? 1u : 0u;
        uint32_t primask;
        __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");
        for (uint32_t i = 0u; i < 84u; i++) {
            g_adc_vel[i] = 0;
            g_adc_out[i] = 0u;
            ((volatile uint16_t *)0x20003300u)[i] = 0u;
        }
        if ((primask & 1u) == 0u) {
            __asm__ volatile("cpsie i" ::: "memory");
        }
        cmd_buf[3] = g_adc_variant;
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xA8: {
        /* GET_USB_STATE (patch-only, read-only): dump 15 words of the USB
         * device struct the OTG dispatcher is given. Request cmd_buf[3] is the
         * word offset (page * 15), so the whole struct can be walked without a
         * new flash write per page. */
        uint32_t off = cmd_buf[3];
        if (off == 0xFFu) {
            /* Special page: the OTG FS register block located from the
             * literal pools (0x40040000). GOTGCTL, GRSTCTL, GINTSTS, GINTMSK. */
            volatile uint32_t *usb = (volatile uint32_t *)0x40040000u;
            put_le32(cmd_buf + 3u, usb[0x00u / 4u]);
            put_le32(cmd_buf + 7u, usb[0x10u / 4u]);
            put_le32(cmd_buf + 11u, usb[0x14u / 4u]);
            put_le32(cmd_buf + 15u, usb[0x18u / 4u]);
        } else if (off == 0xFCu) {
            /* Special page: correlation counters -
             * completed post-scan runs, pending-flag stores, scan samples,
             * post-scan gap samples. */
            put_le32(cmd_buf + 3u, g_post_dur_n);
            put_le32(cmd_buf + 7u, g_pending_store_n);
            put_le32(cmd_buf + 11u, g_scan_n);
            put_le32(cmd_buf + 15u, g_post_n);
        } else if (off == 0xFDu) {
            /* Special page: max post-scan duration (cycles) per FN_KEY_EVENT count. */
            for (uint32_t i = 0u; i < POST_COUNT_BUCKETS; i++) {
                put_le32(cmd_buf + 3u + (i * 4u), g_post_dur_by_count[i]);
            }
        } else if (off == 0xFEu) {
            /* Special page: TIM4 at 0x40000800 (IRQ 30). CR1, DIER, SR, PSC,
             * ARR, CNT - enough to derive its tick rate. */
            volatile uint32_t *tim = (volatile uint32_t *)0x40000800u;
            put_le32(cmd_buf + 3u, tim[0]);
            put_le32(cmd_buf + 7u, tim[3]);
            put_le32(cmd_buf + 11u, tim[4]);
            put_le32(cmd_buf + 15u, tim[10]);
            put_le32(cmd_buf + 19u, tim[11]);
            put_le32(cmd_buf + 23u, tim[9]);
        } else {
            const volatile uint32_t *src =
                (const volatile uint32_t *)(0x200001C0u + (off * 4u));
            for (uint32_t i = 0u; i < 15u; i++) {
                put_le32(cmd_buf + 3u + (i * 4u), src[i]);
            }
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0xA9: {
        /* SET_POST_GATE (patch-only, diagnostic, not persisted):
         *   cmd_buf[3] = 0 off, 1 on. Re-initialises the window so enabling it
         * while idle waits the full hold time. */
        g_post_gate = (cmd_buf[3] != 0u) ? 1u : 0u;
        if (g_post_gate != 0u && (DWT_CTRL & DWT_CTRL_CYCCNTENA) == 0u) {
            dwt_init();
        }
        g_post_gate_state.last_activity = DWT_CYCCNT;
        g_post_gate_state.last_pressed = 0u;
        for (uint32_t i = 0u; i < 14u; i++) {
            if (KEY_PRESSED_BITMAP[i] != 0u) {
                g_post_gate_state.last_pressed = 1u;
                break;
            }
        }
        g_post_gate_state.suppressed_last = 0u;
        cmd_buf[3] = g_post_gate;
        cmd_buf[0] = 0;
        return 1;
    }

    case 0x1F: {
        /* SET_RTMODE
         * Request: cmd_buf[3] = mode (0 = bounded, 1 = continuous, 2 = relative)
         */
        g_rt_flavour = cfg_nvs_rt_flavour(cmd_buf[3]);
        g_cfg_dirty = 1u;
        g_cfg_delay = 2000u;
        cmd_buf[0]   = 0;  /* mark command handled */
        return 1;          /* intercepted */
    }

    case 0x9F: {
        /* GET_RTMODE
         * Response: cmd_buf[3] = mode (0 = bounded, 1 = continuous, 2 = relative)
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
        /* GET_BENCH (read hardware cycle profiling telemetry)
         * Request: cmd_buf[3] = page (0 = summary, 1 = pass-period histogram)
         * Page 0: cmd_buf[3] = enabled, 15 words at cmd_buf[4..]
         * Page 1: 16 u32 LE at cmd_buf[2], no echo (same form as GET_CAL_LATCH) */
        uint8_t bench_page = cmd_buf[3];
        cmd_buf[3] = g_bench_enabled;
        if (bench_page == 1u) {
            for (uint32_t j = 0u; j < BENCH_HIST_BUCKETS; j++) {
                put_le32(&cmd_buf[2] + (j * 4u), g_bench.hist[j]);
            }
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 2u) {
            /* Edge -> IN latency: per-endpoint max, EP1 average/count, edges,
             * last endpoint. Cycles, converted by the host. */
            for (uint32_t j = 0u; j < IN_LAT_EP_MAX; j++) {
                put_le32(&cmd_buf[2] + (j * 4u), g_in_ep_max[j]);
            }
            put_le32(&cmd_buf[2] + 32u, (g_in_n > 0u) ? (g_in_acc / g_in_n) : 0u);
            put_le32(&cmd_buf[2] + 36u, g_in_n);
            put_le32(&cmd_buf[2] + 40u, g_in_edges);
            put_le32(&cmd_buf[2] + 44u, g_in_last_ep);
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 3u) {
            /* Per-column scan-body max (cycles). */
            for (uint32_t j = 0u; j < SCAN_COL_MAX; j++) {
                put_le32(&cmd_buf[2] + (j * 4u), g_scan_max_by_col[j]);
            }
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 4u) {
            /* Per-handler [max, avg, count]: ADC, RT, SnapTap, watchdog, rec. */
            for (uint32_t h = 0u; h < PERF_COUNT; h++) {
                put_le32(&cmd_buf[2] + (h * 12u), g_perf[h].max);
                put_le32(&cmd_buf[2] + (h * 12u) + 4u,
                         (g_perf[h].n > 0u) ? (g_perf[h].acc / g_perf[h].n) : 0u);
                put_le32(&cmd_buf[2] + (h * 12u) + 8u, g_perf[h].n);
            }
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 5u) {
            /* HCLK, USB IN bracket and post-wait:
             * [hclk, usb max, usb avg, usb n, wait max, wait avg, wait n,
             *  usb entries, wait arms, press->IN from post (max, avg, n),
             *  press->IN direct (max, avg, n)]. */
            put_le32(&cmd_buf[2], bench_hclk_hz());
            put_le32(&cmd_buf[6], g_isr_usb.max);
            put_le32(&cmd_buf[10], (g_isr_usb.n > 0u) ? (g_isr_usb.acc / g_isr_usb.n) : 0u);
            put_le32(&cmd_buf[14], g_isr_usb.n);
            put_le32(&cmd_buf[18], g_post_wait.max);
            put_le32(&cmd_buf[22], (g_post_wait.n > 0u) ? (g_post_wait.acc / g_post_wait.n) : 0u);
            put_le32(&cmd_buf[26], g_post_wait.n);
            put_le32(&cmd_buf[30], g_isr_usb_entries);
            put_le32(&cmd_buf[34], g_pending_arms);
            put_le32(&cmd_buf[38], g_in_post_stat.max);
            put_le32(&cmd_buf[42],
                     (g_in_post_stat.n > 0u) ? (g_in_post_stat.acc / g_in_post_stat.n) : 0u);
            put_le32(&cmd_buf[46], g_in_post_stat.n);
            put_le32(&cmd_buf[50], g_in_direct_stat.max);
            put_le32(&cmd_buf[54],
                     (g_in_direct_stat.n > 0u) ? (g_in_direct_stat.acc / g_in_direct_stat.n) : 0u);
            put_le32(&cmd_buf[58], g_in_direct_stat.n);
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 6u) {
            /* Per-column pass counts (how often each column was scanned). */
            for (uint32_t j = 0u; j < SCAN_COL_MAX; j++) {
                put_le32(&cmd_buf[2] + (j * 4u), g_scan_count_by_col[j]);
            }
            cmd_buf[0] = 0;
            return 1;
        }
        if (bench_page == 7u) {
            /* Full actuation crossing -> EP1 IN completion: max, avg, count. */
            put_le32(&cmd_buf[2], g_edge_to_in.max);
            put_le32(&cmd_buf[6],
                     (g_edge_to_in.n > 0u) ? (g_edge_to_in.acc / g_edge_to_in.n) : 0u);
            put_le32(&cmd_buf[10], g_edge_to_in.n);
            cmd_buf[0] = 0;
            return 1;
        }
        uint32_t vals[15] = {
            (g_loop_time_min == 0xFFFFFFFFu) ? 0u : g_loop_time_min,
            g_loop_time_max,
            g_loop_time_last,
            (g_sample_count > 0u) ? (g_scan_cycles_acc / g_sample_count) : 0u,
            g_sample_count,
            g_scan_max,
            (g_scan_n > 0u) ? (g_scan_acc / g_scan_n) : 0u,
            g_post_max,
            (g_post_n > 0u) ? (g_post_acc / g_post_n) : 0u,
            g_to_post_max,
            (g_to_post_n > 0u) ? (g_to_post_acc / g_to_post_n) : 0u,
            g_post_tail_max,
            (g_post_tail_n > 0u) ? (g_post_tail_acc / g_post_tail_n) : 0u,
            g_post_dur_max,
            (g_post_dur_n > 0u) ? (g_post_dur_acc / g_post_dur_n) : 0u,
        };
        for (uint32_t j = 0u; j < 15u; j++) {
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
            /* Persist the table with the other patch settings. The host writes
             * one key at a time; every write re-arms the idle delay, so a whole
             * table update coalesces into one save after the last command. */
            g_cfg_dirty = 1u;
            g_cfg_delay = 2000u;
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
            uint8_t flag = cmd_buf[4];
            uint8_t page = cmd_buf[5];
            /* The 64-byte response payload starts at cmd_buf[2] (frame byte 0),
             * exactly like GET_CAL_LATCH/GET_RAW_ADC below. */
            volatile uint16_t *resp = (volatile uint16_t *)&cmd_buf[2];
            for (uint32_t i = 0u; i < 32u; i++) {
                resp[i] = topdz_get_value(g_top_dz, flag, page, (uint8_t)i);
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
            for (uint32_t i = 0u; i < 64u; i++) {
                dst[i] = rec_read_byte(
                    g_rec_events, g_rec_count, (page * 64u) + i);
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
