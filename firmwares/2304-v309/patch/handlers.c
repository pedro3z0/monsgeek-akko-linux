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
static uint8_t  g_turbo_mode;
static uint8_t  g_turbo_latch_frames;
static uint16_t g_turbo_wait_frames;
static uint8_t  g_prev_usb_active;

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
static uint8_t  g_prio_slot;
static uint8_t  g_prio_cursor;
static uint8_t  g_seq_cursor;
static uint8_t  g_scan_is_prio_slot;
static uint8_t  g_scanned_rows_mask;
static uint8_t  g_key_cbc[84];     /* per-key 8-sample ring index 0..7 */
static int8_t   g_adc_vel[84];     /* per-key movement accumulator for filter tier */
static uint16_t g_adc_out[84];     /* per-key last reported value (Schmitt) */
/* Top deadzone (vendor 0xFB) per key, in 0.01mm counts. Stock v309 reads and
 * writes this table out of bounds; we keep our own copy and subtract it from
 * the reported depth, so press, release and RT all see the same value. */
static uint16_t g_top_dz[84];
/* 1 = the last reported depth was inside the top deadzone. Gives the deadzone
 * hysteresis so ±1 boundary noise cannot toggle the output between 0 and dz. */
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
#define CAL_KEY_COUNT       84u

static uint16_t g_cal_latch[CAL_KEY_COUNT];
static uint8_t  g_cal_latch_seen;

static void cal_latch_reset(void) {
    volatile uint16_t *prog = (volatile uint16_t *)CAL_PROGRESS_TABLE;
    for (uint32_t i = 0u; i < CAL_KEY_COUNT; i++) {
        g_cal_latch[i] = 0u;
        prog[i] = 0u;
    }
    g_cal_latch_seen = 1u;
}

static void cal_latch_sample(uint8_t col) {
    /* col is already clamped to 0..13 by handle_matrix_scan_exit. */
    if (g_cal_latch_seen == 0u) {
        cal_latch_reset();
    }
    uint32_t base = (uint32_t)col * 6u;
    for (uint32_t r = 0u; r < 6u; r++) {
        uint16_t v = CAL_PROGRESS_TABLE[base + r];
        if (v > g_cal_latch[base + r]) {
            g_cal_latch[base + r] = v;
        }
    }
}

#define FPS_DEFAULT_LO   ((1u << 9) | (1u << 14) | (1u << 15) | (1u << 21))
#define MOBA_DEFAULT_LO  ((1u << 8) | (1u << 14) | (1u << 20) | (1u << 26))
#define MOBA_DEFAULT_HI  (1u << (41u - 32u)) /* Space = 41 */

#define LED_CONFIG_FLAGS    ((volatile uint8_t *)0x20005EACu)
#define LED_FLAG_DISABLE    (1u << 4)
#define USB_SUSPENDED_ADDR  ((volatile uint8_t *)0x20004342u)
#define USB_STATE_ADDR      ((volatile uint8_t *)0x20000482u)

/* Dedicated 2 KB NVS sector at end of 6 KB patch zone (0x0801F800..0x0801FFFF)
 * for append-only persistent config (Turbo + RT Flavour + Priority Scan). */
#define TURBO_NVS_ADDR    0x0801F800u
#define TURBO_NVS_SLOTS   512u
#define TURBO_NVS_MAGIC   0xCAFE0000u
#define CFG_NVS_MAGIC     0xCA5E0000u

typedef void (*fn_flash_unlock_t)(void);
typedef void (*fn_flash_lock_t)(void);
typedef void (*fn_flash_erase_t)(uint32_t addr);
typedef void (*fn_flash_prog_word_t)(uint32_t addr, uint32_t word);
#define FN_FLASH_UNLOCK     ((fn_flash_unlock_t)0x08013D29u)
#define FN_FLASH_LOCK       ((fn_flash_lock_t)0x08013ADDu)
#define FN_FLASH_ERASE_PAGE ((fn_flash_erase_t)0x08013CFDu)
#define FN_FLASH_PROG_WORD  ((fn_flash_prog_word_t)0x08013D41u)

static void apply_turbo_state(uint8_t mode) {
    g_turbo_mode = (mode <= 2u) ? mode : 2u;
    if (g_turbo_mode == 1u) {
        g_turbo_latch_frames = 24u;
        g_turbo_wait_frames = 0u;
        *LED_CONFIG_FLAGS |= LED_FLAG_DISABLE;
    } else if (g_turbo_mode == 2u) {
        g_turbo_latch_frames = 36u; /* ~72ms so 30-60Hz RGB tick draws before dim latch */
        g_turbo_wait_frames = 150u; /* 150 * 2ms = 300ms budget before latching LEDs-off */
        *LED_CONFIG_FLAGS &= (uint8_t)~LED_FLAG_DISABLE;
    } else {
        g_turbo_latch_frames = 0u;
        g_turbo_wait_frames = 0u;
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

static void apply_priority_state(uint8_t mode, uint32_t lo, uint32_t hi) {
    for (uint32_t i = 0u; i < 14u; i++) {
        g_prio_row_mask[i] = 0u;
    }
    for (uint32_t i = 0u; i < PRIO_MAX_KEYS; i++) {
        g_prio_keys[i] = 0xFFu;
    }
    g_prio_key_count = 0u;
    g_prio_col_mask = 0u;
    g_prio_lo = 0u;
    g_prio_hi = 0u;

    if (mode == 0u) {
        g_prio_mode = 0u;
        g_scan_is_prio_slot = 0u;
        return;
    }

    if (mode == 3u) {
        g_prio_mode = 3u;
        for (uint32_t i = 0u; i < PRIO_MAX_KEYS; i++) {
            uint8_t k = (uint8_t)((i < 4u ? lo >> (i * 8u) : hi >> ((i - 4u) * 8u)) & 0xFFu);
            uint8_t prev = g_prio_key_count;
            prio_add_key(k);
            if (g_prio_key_count > prev) {
                if (prev < 4u) g_prio_lo |= ((uint32_t)k << (prev * 8u));
                else g_prio_hi |= ((uint32_t)k << ((prev - 4u) * 8u));
            }
        }
        /* Pad the unused key-list bytes with 0xFF. The old code shifted by 32
         * when the list was already full, which is undefined behaviour in C. */
        if (g_prio_key_count < 4u) {
            g_prio_lo |= (uint32_t)0xFFFFFFFFu << (g_prio_key_count * 8u);
        }
        g_prio_hi |= (g_prio_key_count >= 5u) ? 0xFFFFFF00u : 0xFFFFFFFFu;
    } else {
        if (lo == 0u && hi == 0u) {
            if (mode == 1u) {
                lo = FPS_DEFAULT_LO;
            } else if (mode == 2u) {
                lo = MOBA_DEFAULT_LO;
                hi = MOBA_DEFAULT_HI;
            }
        }
        g_prio_mode = (mode == 1u || mode == 2u) ? mode : 0xFFu;
        for (uint32_t idx = 0u; idx < 64u && g_prio_key_count < PRIO_MAX_KEYS; idx++) {
            uint32_t bit = (idx < 32u) ? ((lo >> idx) & 1u) : ((hi >> (idx - 32u)) & 1u);
            if (bit != 0u) {
                uint8_t prev = g_prio_key_count;
                prio_add_key((uint8_t)idx);
                if (g_prio_key_count > prev) {
                    if (idx < 32u) g_prio_lo |= (1u << idx);
                    else g_prio_hi |= (1u << (idx - 32u));
                }
            }
        }
    }

    if (g_prio_key_count == 0u) {
        g_prio_mode = 0u;
        g_scan_is_prio_slot = 0u;
    }
}

static uint32_t pack_cfg_ctrl(uint8_t turbo, uint8_t rt, uint8_t prio_mode) {
    return CFG_NVS_MAGIC
         | (((uint32_t)prio_mode & 0xFFu) << 8)
         | (((uint32_t)(rt & 3u)) << 4)
         | (uint32_t)(turbo & 3u);
}

/* Runs once at init; keep it out of the scarce cold hole so it may inline into
 * patch_slow_init (the .text region has more headroom). */
static void load_config_from_flash(uint8_t *out_turbo, uint8_t *out_rt,
                                   uint8_t *out_prio_mode, uint32_t *out_lo, uint32_t *out_hi) {
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    uint8_t turbo = 2u;   /* Default: Dim */
    uint8_t rt = 0u;      /* Default: Standard RT */
    uint8_t pm = 0u;      /* Default: Priority Scan Off */
    uint32_t lo = 0u, hi = 0u;

    for (uint32_t i = 0u; i < TURBO_NVS_SLOTS; ) {
        uint32_t w = nvs[i];
        if (w == 0xFFFFFFFFu) {
            break;
        }
        if ((w & 0xFFFF0000u) == CFG_NVS_MAGIC && (i + 2u) < TURBO_NVS_SLOTS) {
            uint8_t tv = (uint8_t)(w & 3u);
            turbo = (tv <= 2u) ? tv : 2u;
            rt = (uint8_t)((w >> 4) & 3u);
            if (rt > 2u) rt = 0u;
            pm = (uint8_t)((w >> 8) & 0xFFu);
            lo = nvs[i + 1u];
            hi = nvs[i + 2u];
            i += 3u;
        } else {
            i += 1u;
        }
    }
    *out_turbo = turbo;
    *out_rt = rt;
    *out_prio_mode = pm;
    *out_lo = lo;
    *out_hi = hi;
}

__attribute__((noinline, section(".cold_adc")))
static void save_config_to_flash(void) {
    uint8_t dt, dr, dpm;
    uint32_t dlo, dhi;
    load_config_from_flash(&dt, &dr, &dpm, &dlo, &dhi);
    if (dt == g_turbo_mode && dr == g_rt_flavour &&
        dpm == g_prio_mode && dlo == g_prio_lo && dhi == g_prio_hi) {
        return;
    }
    const volatile uint32_t *nvs = (const volatile uint32_t *)TURBO_NVS_ADDR;
    uint32_t slot = 0u;
    while (slot < TURBO_NVS_SLOTS && nvs[slot] != 0xFFFFFFFFu) {
        slot++;
    }
    uint32_t w0 = pack_cfg_ctrl(g_turbo_mode, g_rt_flavour, g_prio_mode);

    uint32_t primask;
    __asm__ volatile("mrs %0, primask\n\tcpsid i" : "=r"(primask) :: "memory");
    FN_FLASH_UNLOCK();
    if ((slot + 3u) > TURBO_NVS_SLOTS) {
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

__attribute__((noinline)) static void patch_slow_init(void) {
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
    g_rt_flavour = rt & 1u;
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

/* Anti-chatter hysteresis bounds, in 0.01mm counts. The configured RT
 * sensitivity sets the band; these keep a nonsense sensitivity from making the
 * key either chatter (band too small) or feel stuck (band too large). */
#define STD_RT_HYST_MIN     5u
#define STD_RT_HYST_MAX     50u
#define STD_RT_HYST_DEFAULT 20u
#define RT_STATE_COUNT      84u
/* Below this travel the key is treated as fully at rest. Rest is ~0.06mm
 * (measured max deviation), and the firmware's own eval gate is 0.10mm; the
 * old 0.04mm floor was below the real rest and never reset the state. */
#define RT_REST_COUNTS      10u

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



static inline uint32_t std_rt_hysteresis(uint32_t act, uint32_t rel, uint32_t rtl) {
    /* The RT lift sensitivity is the band that belongs to Rapid Trigger. The
     * release point is an absolute depth (measured), so it is only a fallback
     * for when RT sensitivity has not been set. */
    uint32_t h = rtl;
    if (h == 0u) {
        h = (rel > 0u && rel < act) ? (act - rel) : STD_RT_HYST_DEFAULT;
    }
    if (h < STD_RT_HYST_MIN) {
        h = STD_RT_HYST_MIN;
    }
    if (h > STD_RT_HYST_MAX) {
        h = STD_RT_HYST_MAX;
    }
    if (act > 1u && h >= act) {
        h = act - 1u;
    }
    /* Never let the band eat more than half the actuation: at a shallow
     * 0.4mm actuation a 0.2mm band leaves almost no press range. */
    if (act > 2u && h > act / 2u) {
        h = act / 2u;
    }
    return h;
}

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

    /* Top deadzone in depth units (the ADC hook sees raw ADC counts, not
     * depth). Below it the key reads as rest. */
    if (d <= g_top_dz[idx]) {
        d = 0u;
    }

    /* True rest: forget the cycle. (Rest often reads a few counts above zero
     * because the very light Glare spring sits depressed under finger weight,
     * so this is deliberately only a floor, not the re-arm condition.) */
    if (d <= RT_REST_COUNTS) {
        g_rt_state[idx] = 0u;
        return 0;
    }

    uint8_t st = g_rt_state[idx];

    if (st == 0u) {
        if (d >= act) {
            g_rt_state[idx] = 1u;   /* stock fires on this press */
            *rt_armed_ptr = 1u;    /* a previous hold may have left it clear */
        }
        return 0;
    }

    if (st == 2u) {
        /* Released. Hold the disarm only inside the release band (d <= floor):
         * clearing the armed flag all the way up to actuation left light
         * re-presses unable to fire, i.e. a stuck key. Between the band and
         * actuation stock may re-arm normally. */
        uint32_t h2 = std_rt_hysteresis(act, *KEY_REL_ADDR, *KEY_RTL_ADDR);
        uint32_t floor2 = (act > h2) ? (act - h2) : 1u;
        if (d <= floor2) {
            *rt_armed_ptr = 0u;
        } else if (d >= act) {
            g_rt_state[idx] = 1u;
            *rt_armed_ptr = 1u;   /* make sure the re-press can fire */
        }
        return 0;
    }

    /* PRESSED: release once the key leaves the actuation band. */
    if (d < act) {
        uint32_t h = std_rt_hysteresis(act, *KEY_REL_ADDR, *KEY_RTL_ADDR);
        uint32_t floor = (act > h) ? (act - h) : 1u;
        if (d <= floor) {
            uint8_t is_pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
            if (is_pressed != 0u) {
                KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
                FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
            }
            *rt_armed_ptr = 0u;
            g_rt_state[idx] = 2u;
        }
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

    uint32_t d = *KEY_DEPTH_ADDR;
    uint32_t act = *KEY_ACT_ADDR;
    uint32_t key_idx = (col * 6u) + row;
    if (d <= g_top_dz[key_idx]) {
        d = 0u;
    }
    uint32_t h = std_rt_hysteresis(act, *KEY_REL_ADDR, *KEY_RTL_ADDR);
    uint32_t disarm_floor = (act > h) ? (act - h) : 1u;

    if (d <= disarm_floor) {
        uint8_t is_pressed = (uint8_t)((KEY_PRESSED_BITMAP[col] >> row) & 1u);
        if (is_pressed != 0u) {
            KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
            FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);

            uint32_t st_base = 0x2000201Cu + (col * 6u) + row;
            *(volatile uint8_t *)(st_base + 0x4ACu) = 0u;

            uint8_t col_p = *(volatile uint8_t *)(st_base + 0x5A8u);
            uint8_t row_p = *(volatile uint8_t *)(st_base + 0x52Au);
            if (col_p < 14u && row_p < 6u) {
                volatile uint8_t *p_active =
                    (volatile uint8_t *)(0x2000101Cu + (col_p * 6u) + row_p + 0x14ACu);
                if (((KEY_PRESSED_BITMAP[col_p] >> row_p) & 1u) != 0u) {
                    if (*p_active == 0u) {
                        FN_KEY_EVENT(col_p, row_p, 0u, 1u);
                        *p_active = 1u;
                    }
                } else {
                    /* Partner is up: clear the latch so its next suppression
                     * can re-engage it. Without this the second cycle leaves
                     * the partner stuck released. */
                    *p_active = 0u;
                }
            }
        }
        *rt_armed_ptr = 0u;
    }

    return 0;   /* Always continue into original 0x0800F1BC with registers intact */
}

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
    g_last_scan_start = 0u;
}

/* ── Matrix Scan Hook ─────────────────────────────────────────────────────── */

static void stuck_key_watchdog(void);

int handle_matrix_scan(void) {
    ensure_patch_init();
    g_scanned_rows_mask = 0u;
    stuck_key_watchdog();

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

/* ── Stuck-Key Watchdog ─────────────────────────────────────────────────── */
/* A key still marked pressed after its filtered depth has sat at rest for
 * several consecutive scans cannot be legitimately held (even a key held just
 * under a top deadzone reads above it, or it could never have actuated).
 * Release it with the same helper the RT path uses; this covers every key
 * mode, not just Rapid Trigger. */
#define STUCK_DEPTH_COUNTS 10u   /* 0.10 mm: the firmware's own rest gate */
#define STUCK_SCANS        8u

static uint8_t g_stuck_count[84];

static void stuck_key_watchdog(void) {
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
            /* Live per-key depth in 0.01 mm units (the same table stock 0xFE
             * serves). The ADC filter's output is raw 12-bit ADC counts
             * (~2200 at rest), so it cannot be compared against a mm threshold. */
            uint16_t depth = CAL_PROGRESS_TABLE[idx];
            if (depth > STUCK_DEPTH_COUNTS) {
                g_stuck_count[idx] = 0u;
                continue;
            }
            if (++g_stuck_count[idx] >= STUCK_SCANS) {
                KEY_PRESSED_BITMAP[col] &= (uint8_t)~(1u << row);
                FN_KEY_EVENT((uint8_t)col, row, 0u, 0u);
                *(volatile uint16_t *)(0x2000201Cu + (col * 12u) + (row * 2u) + 0x2B4u) = 0u;
                /* Same latch the SnapTap hook uses (partner bookkeeping):
                 * leaving it set would block the partner from re-engaging. */
                *(volatile uint8_t *)(0x2000101Cu + idx + 0x14ACu) = 0u;
                g_rt_state[idx] = 0u;
                g_stuck_count[idx] = 0u;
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
    uint32_t col = CUR_COL_ADDR;
    GPIOA_SCR = (1u << 4) | (1u << 6);
    GPIOC_CLR = (1u << 6) | (1u << 7) | (1u << 8);
    for (uint32_t i = 0u; i <= col; i++) {
        GPIOA_SCR = (1u << 5);
        GPIOA_CLR = (1u << 4);
        GPIOA_CLR = (1u << 5);
        for (uint32_t d = 5u; d > 0u; d--) {
            __asm__ volatile("nop" :: "r"(d));
        }
    }
    GPIOA_CLR = (1u << 6);
}

/* ── Matrix Scan Row Gate (0x08005884) ─────────────────────────────────── */

int handle_row_gate(void) {
    uint32_t row = *(volatile uint8_t *)0x20002924u;
    uint32_t col = *(volatile uint8_t *)0x20002925u;
    uint32_t idx = (col * 6u) + row;
    if (idx >= 84u) {
        return 1; /* never index the 84-entry tables out of bounds */
    }
    if (*(volatile uint8_t *)(0x2000283Eu + idx) != 0u) {
        return 1; /* unused/disabled matrix position */
    }
    if (g_scan_is_prio_slot != 0u && (((g_prio_row_mask[col] >> row) & 1u) == 0u)) {
        return 1; /* skip non-priority row during priority slot */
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
        cal_latch_sample(col_done);
    } else {
        g_cal_latch_seen = 0u;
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
    uint8_t scanned = g_scanned_rows_mask;
    uint32_t base_idx = (uint32_t)col_done * 6u;
    for (uint32_t r = 1u; r < 6u; r++) {
        if ((scanned >> r) & 1u) {
            g_key_cbc[base_idx + r] = (uint8_t)((g_key_cbc[base_idx + r] + 1u) & 7u);
        }
    }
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
        g_seq_cursor = next_col;
        g_scan_is_prio_slot = 0u;
    } else {
        /* 1:1 interleave with back-to-back single-column guard:
         * Never scans the same column on two consecutive cycles even with 1 active key. */
        /* 2:1 background:priority schedule. Pure 1:1 halved the effective
         * rate of every non-priority key; this still boosts priority columns
         * while leaving background two thirds of the passes. */
        g_prio_slot = (uint8_t)((g_prio_slot + 1u) % 3u);
        uint8_t picked_prio = 0u;
        next_col = col_done;

        if (g_prio_slot == 2u) {
            uint8_t c = g_prio_cursor;
            for (uint32_t k = 0u; k < 14u; k++) {
                c = (uint8_t)((c + 1u < 14u) ? (c + 1u) : 0u);
                if (((g_prio_col_mask >> c) & 1u) != 0u && c != col_done) {
                    picked_prio = 1u;
                    break;
                }
            }
            if (picked_prio != 0u) {
                g_prio_cursor = c;
                next_col = c;
            }
        }

        if (picked_prio != 0u) {
            g_scan_is_prio_slot = 1u;
        } else {
            uint8_t nc = (uint8_t)(g_seq_cursor + 1u);
            if (nc >= 14u) {
                nc = 0u;
                SWEEP_DONE_ADDR = 1u;
            }
            g_seq_cursor = nc;
            next_col = nc;
            g_scan_is_prio_slot = 0u;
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

    uint32_t mn = s0;
    uint32_t mx = s0;
    if (s1 < mn) mn = s1;
    if (s1 > mx) mx = s1;
    if (s2 < mn) mn = s2;
    if (s2 > mx) mx = s2;
    if (s3 < mn) mn = s3;
    if (s3 > mx) mx = s3;

    uint32_t mid = (s0 + s1 + s2 + s3 - mn - mx + 1u) >> 1;

    uint32_t slot_off = (col * 12u) + (row * 2u);
    volatile uint16_t *adc_out  = (volatile uint16_t *)(0x20003108u + slot_off);
    volatile uint16_t *prev_ema = (volatile uint16_t *)(0x20003300u + slot_off);

    uint32_t key_idx = (col * 6u) + row;
    uint32_t prev = *prev_ema;
    uint32_t out;
    if (prev == 0u) {
        out = mid;
    } else {
        /* Tier from accumulated movement, not one-sample delta. A deliberate
         * slow press moves only 1-2 counts per sample and used to be treated as
         * noise (1/8 EMA, ~7 samples of lag); accumulating same-direction
         * deltas lets it reach the faster tiers, while alternating noise
         * cancels out and stays heavily smoothed. */
        int32_t delta = (int32_t)mid - (int32_t)prev;
        int32_t vel = g_adc_vel[key_idx];
        if (delta == 0) {
            vel -= vel >> 2;                /* no movement: decay */
        } else if (vel == 0 || ((delta > 0) == (vel > 0))) {
            vel += delta;                   /* sustained movement */
        } else {
            vel = delta;                    /* direction reversal restarts */
        }
        if (vel > 120) vel = 120;
        if (vel < -120) vel = -120;
        g_adc_vel[key_idx] = (int8_t)vel;
        uint32_t speed = (uint32_t)(vel < 0 ? -vel : vel);
        if (speed <= 5u) {
            /* Lighter rest smoothing (1/4). The output deadband below does the
             * noise rejection that used to cost ~4ms of lag at 1/8. */
            out = (mid + (3u * prev) + 2u) >> 2;
        } else if (speed <= 12u) {
            out = (mid + prev + 1u) >> 1;
        } else {
            out = ((3u * mid) + prev + 2u) >> 2;
        }
    }

    /* Report through a +/-1 count deadband: residual noise cannot cross a
     * threshold back and forth, and the cost is one count of quantization,
     * not milliseconds of filter lag. prev_ema keeps the true estimate. */
    uint32_t last = g_adc_out[key_idx];
    uint32_t report = out;
    if (out + 1u < last || out > last + 1u) {
        g_adc_out[key_idx] = (uint16_t)out;
    } else {
        report = last;
    }
    /* Top deadzone: travel this close to rest reads as zero. Above it the
     * value passes through unchanged, so the deadzone cannot make the key feel
     * heavier or eat into the bottom of the travel (a plain subtraction does
     * both). Schmitt: enter at dz, leave only above dz+2, so boundary noise
     * cannot toggle the output. Kept out of the filter state so changing it
     * cannot skew the velocity tier. */
    uint32_t dz = g_top_dz[key_idx];
    if (g_top_dz_low[key_idx] != 0u) {
        if (report > dz + 2u) {
            g_top_dz_low[key_idx] = 0u;
        }
    } else if (report <= dz) {
        g_top_dz_low[key_idx] = 1u;
    }
    *adc_out  = g_top_dz_low[key_idx] ? 0u : (uint16_t)report;
    *prev_ema = (uint16_t)out;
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

    if (g_turbo_mode != 0u && g_turbo_latch_frames == 0u)
        return;

    FN_LED_EFFECT();
}

static inline uint8_t usb_is_active(void) {
    return (*USB_STATE_ADDR == 6u && *USB_SUSPENDED_ADDR == 0u) ? 1u : 0u;
}

static inline void check_usb_wake_relatch(void) {
    uint8_t active = usb_is_active();
    if (g_prev_usb_active == 0u && active != 0u && g_turbo_mode != 0u) {
        apply_turbo_state(g_turbo_mode);
    }
    g_prev_usb_active = active;
}

__attribute__((section(".dead_exit")))
void handle_led_memset(void *dst, uint32_t len, uint32_t val) {
    ensure_patch_init();
    check_usb_wake_relatch();

    if (g_turbo_mode != 0u && g_turbo_latch_frames == 0u)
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

/* Scale each 8-byte WS2812 channel (MSB-first: 0xF0 = 1, 0xC0 = 0) right by 2 bits (~25%),
 * preserving a non-zero floor (bit 1) if the original channel was lit. */
static void dim_ws2812_quarter(uint8_t *buf, uint32_t len) {
    for (uint32_t ch = 0u; ch + 8u <= len; ch += 8u) {
        uint8_t *c = buf + ch;
        uint8_t any_lit = 0u;
        for (int i = 0; i < 8; i++) {
            if (c[i] != 0xC0u) {
                any_lit = 1u;
                break;
            }
        }
        for (int i = 7; i >= 2; i--) {
            c[i] = c[i - 2];
        }
        c[0] = 0xC0u;
        c[1] = 0xC0u;
        if (any_lit != 0u && c[6] == 0xC0u && c[7] == 0xC0u) {
            c[6] = 0xF0u;
        }
    }
}

void handle_led_dma_copy(void *dst, const void *src, uint32_t len) {
    ensure_patch_init();
    check_usb_wake_relatch();

    if (g_turbo_mode != 0u && usb_is_active()) {
        if (g_turbo_latch_frames == 0u)
            return;
        if (g_turbo_mode == 2u) {
            uint8_t lit = led_buf_has_lit((const uint8_t *)src, len);
            if (lit == 0u && g_turbo_wait_frames > 0u) {
                g_turbo_wait_frames--;
                FN_MEMCPY(dst, src, len);
                return;
            }
            FN_MEMCPY(dst, src, len);
            if (lit != 0u) {
                dim_ws2812_quarter((uint8_t *)dst, len);
            }
            g_turbo_latch_frames--;
            return;
        }
        g_turbo_latch_frames--;
    }

    FN_MEMCPY(dst, src, len);
}

__attribute__((section(".dead2")))
void handle_indicator_led(void) {
    ensure_patch_init();

    /* When Turbo is ON (1/2) skip indicator overlay so the latched LED buffer stays clean. */
    if (g_turbo_mode != 0u)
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

/* Copy the 8 newest raw ADC ring samples for one key, newest first.
 * Lives in the cold hole to keep the hot vendor-command case tiny. */
__attribute__((noinline, section(".dead2")))
void raw_adc_copy(volatile uint16_t *out, const volatile uint16_t *ring, uint32_t cbc) {
    for (uint32_t i = 0u; i < 8u; i++) {
        out[i] = ring[(cbc - i) & 7u];
    }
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
        put_le32(cmd_buf + 8, 0x534E4F4Du);  /* "MONS" LE */
        put_le32(cmd_buf + 12, 0x00444F4Du); /* "MOD\0" LE */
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
        uint32_t base = (uint32_t)cmd_buf[3] * 32u;
        volatile uint16_t *resp = (volatile uint16_t *)&cmd_buf[2];
        for (uint32_t i = 0u; i < 32u; i++) {
            uint32_t k = base + i;
            resp[i] = (k < CAL_KEY_COUNT) ? g_cal_latch[k] : 0u;
        }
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
            raw_adc_copy((volatile uint16_t *)&cmd_buf[2], ring, g_key_cbc[idx]);
        }
        cmd_buf[0] = 0;
        return 1;
    }

    case 0x1F: {
        /* SET_RTMODE
         * Request: cmd_buf[3] = mode (0 = traditional, 1 = continuous)
         */
        g_rt_flavour = (cmd_buf[3] <= 2u) ? cmd_buf[3] : 0u;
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
            uint32_t flag    = cmd_buf[4];
            uint32_t page    = cmd_buf[5];
            const volatile uint8_t *payload = &cmd_buf[10];  /* 7-byte header after sub_cmd */
            if (flag == 0u) {
                if (page < 84u) {
                    g_top_dz[page] = (uint16_t)payload[0]
                                   | ((uint16_t)payload[1] << 8);
                }
            } else {
                for (uint32_t i = 0u; i < 28u; i++) {
                    uint32_t idx = (page * 28u) + i;
                    if (idx >= 84u) break;
                    g_top_dz[idx] = (uint16_t)payload[i * 2u]
                                  | ((uint16_t)payload[i * 2u + 1u] << 8);
                }
            }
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
                uint32_t idx = (page * 32u) + i;
                resp[i] = (idx < 84u) ? g_top_dz[idx] : 0u;
            }
            cmd_buf[0] = 0;
            return 1;
        }
        return 0;
    }

    default:
        return 0;   /* passthrough to stock firmware */
    }
}
