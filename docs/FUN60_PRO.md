# FUN60 Pro (RY5088) — live-verified notes, firmware v309

[PROTOCOL.md](PROTOCOL.md) is the specification. This file is the model- and
firmware-specific evidence behind it for the **MonsGeek FUN60 Pro**
(VID `0x3151`, PID `0x502d`, device id **2304**, firmware **v309**) — including
the parts that turned out *not* to be true, and the questions that are still
open.

Everything below was read off this exact keyboard over its vendor HID
interface with a small Windows client (`fun60ctl`, stdlib-only Python), not
through the vendor app. Commands are read-only unless marked WRITE and
confirmed by reading the value back. The USB captures referenced in section 3
live outside this repository, next to that client.

**Status:** these are findings, not implemented behaviour.
[Section 8](#8-where-this-stands-in-the-driver) lists what the Rust driver in
this repository does today for each one — several of these quirks are *not*
handled yet, and it says which.

## 1. Transport

- Config interface: USB MI_02, HID usage page `0xFFFF`, usage `0x02`.
  65-byte feature reports = one report-ID byte (`0x00`) + a 64-byte frame.
- Vendor input collection (MI_01 COL05, `0xFFFF`/`0x01`, 32-byte input reports)
  is present; enabling depth reports (`SET_MAGNETISM_REPORT`) was not tested on
  this firmware.
- Framing: `[cmd][params...][checksum][payload...]`
  - Bit7 (all ordinary commands): checksum at frame[7], payload from frame[8].
  - Bit8 (LED params): checksum at frame[8], payload from frame[9].
- Ordinary GETs echo the command byte at frame[0]. Paged data reads (magnetism,
  keymatrix, Fn) return raw data with **no echo**, starting at frame[0].
- Descriptor, read from a USB capture: `bcdUSB 0x0200`, three interfaces
  (EP1 IN `0x81` boot keyboard, EP2 IN `0x82` vendor travel reports, EP3 OUT
  `0x83`), each interrupt, `wMaxPacketSize` 64, `bInterval 1`. With
  `bInterval 1` the endpoint contract is 1 ms at full speed and 125 µs at high
  speed, so the descriptor alone does not say which one was negotiated.
- The key endpoint is **change-only**: it emits a report when the key state
  changes and nothing while a key is held (section 3).

## 2. Identity

- `GET_USB_VERSION` (0x8F) RX: `8F 00 09 00 00 00 00 09 03 …`
  - device id = u32 LE frame[1:5] = **2304**. PID `0x502d` is shared by ~46
    entries in the device database, so the id is the real discriminator.
  - version word = `frame[7] | frame[8] << 8` = **0x0309 = v309**.
  - precision = version ≥ 768 → **0.01 mm steps, raw = mm × 100**.
- `GET_FEATURE_LIST` (0xE6) is a stub on v309, and not literally all zeros: all
  five captured dumps answer `E6 00 00 00 00 00 00 19 00 …`, with
  `precision_byte` and `capabilities` both 0. Never take the precision from it;
  use the version word.
- Commands that merely echo back on stock v309: 0x80, 0x9D, 0xD0, 0xAE, 0xAD,
  0xE7.
- `GET_SLEEPTIME` (0x91) does return real data: `2C 01 2C 01 90 06 90 06`
  (300, 300, 1680, 1680 s — the exact field split is unresolved).

## 3. Polling rate: what is actually known

Three levels of evidence, kept apart on purpose.

**3.1 The setting round-trips.** `SET_REPORT` (0x03) with `[0x00, code]` is
accepted, and `GET_REPORT` (0x83) echoes the new code after roughly 400 ms —
read sooner and the *previous* code comes back. 4000 → 8000 Hz was accepted and
read back as code 0. Verdict: the firmware stores the setting, and that is all
this shows. Codes: 0 = 8000, 1 = 4000, 2 = 2000, 3 = 1000, 4 = 500, 5 = 250,
6 = 125 Hz. 8000 Hz is this model's documented maximum (`reportRate` in the
device database).

Because the command demonstrably exists on v309, this model is an explicit
exception to the 0x0400 firmware gate in `polling_rate_support`
(`iot_driver_linux/src/device_loader.rs`): without it the TUI hid the control and
showed "unsupported" on a board that answers. The exception is marked in the
source as measured rather than transcribed, since it comes from this section and
not from the vendor app. The caveat in the next section still stands — offering
the setting is not a claim that it changes the report rate.

Reaching that exception needs the firmware device id, and the USB IDs cannot
substitute: **0x3151:0x502d is claimed by 56 products** in `data/devices.json`
(this board, FUN60 Ultra, FUN75, and a tail of rebranded AttackShark, AJAZZMOUSE,
EWEADNV and Epomaker boards). A lookup by USB pair alone returns whichever
product is listed first — an AttackShark, for this board — and the capability
verdict then describes that other product. The TUI hit exactly this: it decided
the capability at connect time, before the id was in hand, and never revisited
the decision after the id arrived.

**3.2 The travel stream does not track it.** Reading the vendor input
collection while keys move, at three settings, 5 s each:

| setting | reports | median gap | implied |
|---|---|---|---|
| 8000 Hz | 12123 | 126 µs | ~7949 Hz |
| 4000 Hz | 11791 | 126 µs | ~7949 Hz |
| 1000 Hz | 11490 | 126 µs | ~7930 Hz |

Flat across a 64× range. The 126 µs is the **host-side read loop**, not the
wire: the host can pull the buffered vendor report that fast, while the device
only puts new data on the wire when something changes. This measures how fast
Python can spin, not the polling schedule.

**3.3 Boot-keyboard reports are the channel that matters, and cannot be
timed.** The boot collection (MI_00, col03) cannot be opened directly on
Windows — `ERROR_ACCESS_DENIED`, because the OS keyboard stack owns it — so
reports were counted through the Raw Input API instead, with a plumbing test
(25 injected key events → 50/50 records received) proving the capture path
works. One key held or tapped per run, 8 s:

| setting | reports / 8 s | rate | median gap |
|---|---|---|---|
| 8000 Hz | 81 | ~10/s | 69 ms |
| 4000 Hz | 82 | ~10/s | 66 ms |
| 1000 Hz | 77 | ~10/s | 90 ms |
| 8000 Hz | 74 | ~9/s | 99 ms |
| 8000 Hz | 91 | ~11/s | 66 ms |
| 125 Hz | 85 | ~11/s | 66 ms |

The machine's own typematic reference is ~30 repeats/s, so these are neither a
device stream nor OS auto-repeat — they match hand tapping (~5 taps/s ×
press+release). Inconclusive by construction: with a key merely held, the
interface emits nothing at all.

**3.4 USB capture ground truth.** A USBPcap capture of the hub carrying
VID 0x3151 settled the mechanism: **USBPcap only logs data-bearing interrupt
transfers**. Empty polls (the device NAKs when no key state changed) are not
captured, so packet counts are key events, never a poll rate.

| capture | endpoint | data frames | meaning |
|---|---|---|---|
| 8000 Hz, 6 s | 0x81 (8 B) | `00…00` @0.00 s, `00 00 04 …` @0.14 s, `00…00` @4.49 s, `00 00 04 …` @4.60 s | two press/release pairs (`04` = keycode A, third byte) |
| 1000 Hz, 6 s | 0x81 (8 B) | `00…00` @0.00 s, `00 00 04 …` @0.20 s | a press at the start, release shortly after |

Press and release are 100–200 ms apart at both settings — normal human tapping,
the same shape at 8000 and 1000 Hz. A held key produces one press record and
one release record with no stream in between, so counting packets can never
measure polling on this board. What the setting most plausibly gates is the
internal scan pipeline (analog sampling and debounce feeding EP1 and the EP2
travel reports), and neither observable channel moved with it.

**Bottom line.** Disassembly of `fw_at32.bin` confirms `SET_REPORT` (`0x03`, `0x08011DD0`) only writes the rate code (`0` = 8000 Hz, `1` = 4000 Hz) to `0x20005EAA` (`[0x20005EA8 + 2]`) and `GET_REPORT` (`0x83`, `0x08011D24`) reads it back — no timer, matrix scan loop (`0x08005774`), HID dispatch (`0x08011A2C`), or USB descriptor/endpoint setup reads `0x20005EAA`. Meanwhile, live `lsusb -v` confirms USB 2.0 High-Speed with `bInterval = 1` (125 µs microframes = 8000 Hz) on `0x81`/`0x82`/`0x83`, and DataIn callbacks (`0x08012CF0`) unlock the next `0x81`/`0x82` packet immediately on completion. After a `ry-flash` config wipe, `GET_REPORT` (`0x83`) initially reports `4000 (4kHz)` (`code = 1`) until set back to `8000` (`iot_driver set-rate 8000`), though on the wire EP `0x81`/`0x82` already run at High-Speed 125 µs intervals regardless. The levers that demonstrably matter on this board are debounce (already 0 ms) and RT sensitivity.

**If this is ever retried:** hold one key *perfectly still* for the whole window
and compare the measured rate with the OS repeat rate. If the measured value
follows the OS setting, the test is measuring Windows, not the keyboard; 0–2
records means the board streams nothing (change-only); hundreds or thousands
per second would be a real device stream, and only then does a `--rate`
comparison mean anything.

**3.5 Scan Pipeline & MONSMOD Patch Notes (Updated).** In the *stock* vendor protocol,
there is no native turbo command — stock levers are limited to polling rate, debounce (0x06),
and the RT stability gate.

Disassembly of `firmwares/2304-v309/fw_at32.bin` established important corrections to earlier assumptions about the `v309` binary and `firmwares/2304-v309/patch/`:
- **`0x08001FE8` / `0x08002058` are inside the RY Bootloader (`< 0x08005000`):** Disassembly confirmed `0x08001FE8` is `usbd_tx_fifo_empty_write()` in the bootloader's OTGHS driver (`0x818 = DAINT`, `0x834 = DIEPEMPMSK`, 44-byte endpoint structs), never called by application code. Earlier patches hooking `0x08001FE8` were stripped by `ry-flash` (never active in normal mode) and broke `502A` if flashed via `dfu-util` at `0x08000000`. Both were removed.
- **Real Mode 0 / Rapid Trigger engine (`0x0800E26C`):** Called from `0x0800E560` (invoked by `0x0800DC64` when depth `>= 20` or transitioning below `20`). `handle_rt_eval(row, col)` now hooks `0x0800E26C` via `mode="filter"` (`r0-r3, r12, lr` preserved; returns `0` to continue into stock evaluation), reading `0x200028BC` (mode), `0x200028C0` (act), `0x200028C4` (rel), `0x200047B8` (depth), `0x2000201C + col*12 + row*2 + 0x2B4` (`rt_armed`), and `0x20005E3C` (pressed bitmap).
- **Adaptive 4-sample trimmed-mean + dual-EMA ADC filter (`0x08005C94` → `handle_adc_filter`) & `0x08014234`/`0x0801424A` kept stock:** Raw 1-sample bypass (`0x08005C10` NOP) caused external noise / double tapping on raw MUX sweeps. Replacing only the 8-sample boxcar math at `0x08005C94` with `handle_adc_filter` (4-sample trimmed-mean dropping min/max + adaptive `1/4` steady / `1/2` fast EMA) rejects 100% of single-sample MUX spikes while cutting press/release edge lag. `0x0800DF10`/`0x0800DF22`/`0x0800DF5A` (`0x14 → 0x0A`, `0.10mm` eval gate) and `0x08010F34`/`0x0801255A` (`0x0A → 0x04`, `0.04mm` `rt_stability == 0` reversal hold floor) reduce micro-lift deadbands while preserving steady-state accuracy. (`CAP_FAST_SCAN` omitted; capabilities = `[standard_rt, turbo]`; USB gating `0x08014234` and periodic loop `0x0801424A` kept stock.)
- **Turbo Mode (`0x20` SET / `0xA0` GET):**
  - Supports three states: `0` = off (stock RGB + Caps Lock active), `1` = `on` (full blackout via `*0x20005EAC |= (1 << 4)`), and `2` = `dim` (static `1/4` brightness RGB with animation/DMA updates frozen).
  - After 4 latch frames in either `on` or `dim`, skips redundant `1,464B` LED `memset` (`0x08014292` → `handle_led_memset`) and `DMA memcpy` (`0x080142B2` → `handle_led_dma_copy`).
  - Suppresses indicator LED overlay (`0x0801429A` → `handle_indicator_led` skipping `0x08014880`) and **suppresses new Caps Lock key presses (`0x080078FC` → `handle_press_hid_key`, `HID 0x39`)** while allowing releases (`0x08007840`) to pass cleanly.
  - Note on the `~200 µs` max sweep latency in `bench`: disassembly of `matrix_scan` (`0x08005774..0x0800640E`) shows each call scans **1 column per call** (`col 0..13`, looping `row 0..5`) and skips unpopulated matrix slots immediately at `0x08005898`. Thus empty/sparse columns finish in `2.85–7.47 µs`, typical columns average `~80 µs`, and dense 6-key columns (MUX settle + ADC poll + filter + `sdiv` interpolation + RT eval) plus USB OTGHS / timer IRQs / periodic housekeeping hit `~190–213 µs` — not the `~5 µs` LED `memset`/`memcpy`.
- **Hardware Telemetry Profiler (`0x22` SET / `0xA2` GET):** Uses ARM Cortex-M4 DWT cycle counter (`0xE0001004` @ 216 MHz, measured: 216.36 MHz from cycles over a host-timed window).
- **Priority Scan retired:** Sequential MUX progression (`0x080133B4`) requires whole-matrix sweeps to keep even columns from dropping.
- **Default 8 kHz Polling Rate (`0x0801C276`):** The ROM factory config struct (`0x0801C274`, `0xEC` bytes loaded by `0x08011144` after flash wipes or factory resets) stores `0x01` (`4000 Hz`) at byte offset `+2`. `hooks.py` patches `0x0801C276` to `0x00` (`8000 Hz`) so fresh flashes boot directly at 8 kHz.

## 4. Simple settings (all verified)

| setting | GET / SET | layout | notes |
|---|---|---|---|
| Profile | 0x84 / 0x04 | frame[1] | 4 profiles |
| Polling | 0x83 / 0x03 | code at **frame[2]** | SET `[0x00, code]`; frame[1] is reserved and reads 0, so reading there makes every rate look like the 8 kHz code (see 3.1) |
| Debounce | 0x86 / 0x06 | frame[1], ms | currently 0 |
| LED on/off | 0x85 / 0x05 | frame[1] | inverted: `0` = on, `1` = off. Hardware-verified by writing off/on and reading back (`scripts/hardware_smoke.py`). |
| LED params | 0x87 / 0x07 (Bit8) | `[mode, speed_raw, brightness, option, r, g, b]` | user speed = `4 - speed_raw`; current mode 1 (constant), rgb ≈ white |
| KBOPTION | 0x89 / 0x09 | `[os, fn_layer, anti_mistouch, rt_stability, wasd_swap]` | `v309` firmware reads/writes only the first 4 bytes (`wasd_swap` at byte 5 is ignored on this 61-key layout; use `iot_driver fn-arrows on` to bind `Fn+W/A/S/D` → arrows in the Fn layer). OS mode and Fn layer were verified by write/read/restore |

- The option low nibble is `8` = dazzle (rainbow cycling) and `7` = normal,
  matching the vendor's `DAZZLE`/`NORMAL` constants (the old note had them
  backwards). The high nibble is the effect option (wave direction, music
  style, ...). Both nibbles were verified on hardware by writing and reading
  them back. One LED reading is still open on v309: brightness reads 0 while the
  board is clearly lit, so take that one with salt.
- Auto-OS (`0x17`/`0x97`): `SET` echoes the written value, but `GET` still reads
  `0` after writing `1` on this unit. Treat the read-back as stubbed/unconfirmed,
  the same pattern as `0x9D`.
- `rt_stability` is the only anti-jitter knob for Rapid Trigger: level 0–5,
  25 ms per step. This board runs at 0, i.e. with no stability gating.
- LED modes named so far: 0 off, 1 constant, 2 breathing, 3 neon, 4 wave,
  5 ripple, 6 raindrop, 7 snake, 8 reactive, 9 converge, 10 sine,
  11 kaleidoscope, 12 line-wave, 13 user-picture, 14 laser, 15 circle-wave,
  16 rainbow, 17 rain-down, 18 meteor, 19 reactive-off, 20 music-patterns,
  21 screen-sync, 22 music-bars, 23 train, 24 fireworks, 25 per-key-color.
  Mode 13 is the exception: it carries its layer in the option high nibble and
  ignores the colour.

## 5. Magnetism (0x65 SET / 0xE5 GET)

Every layout below was confirmed by writing and reading it back.

Read: `[0xE5, sub, 0x01, page]` → 64 raw bytes per page.

| width | sub-commands | pages |
|---|---|---|
| u8 | 0x07 key mode, 0x09 snap-tap enable, 0x05 mod-tap time | 1 |
| u8 | 0xFC switch/axis type (global vendor enum, one per 128 matrix positions) | 2 |
| u16 LE | 0x00 press, 0x01 lift, 0x02 rt_press, 0x03 rt_lift, 0x04 dks_travel, 0x06 bottom deadzone, 0xFB top deadzone | 2 |
| — | 0x0A dks_modes | 8 (not decoded here) |

`0xFC` is the Axis Type table: the wire value is an index into the vendor's
global switch enum (`monsgeek_keyboard::magnetism::SWITCH_TYPES`), not into a
model's `supportedSwitchTypes` list. The official app reads it with two pages
and writes it with the paged form (`flag=1`, 56 bytes/page, commit on the last
page), even on boards that need the per-key form for travel tables. FUN60 Pro's
supported list maps to indices 0-5 (GaoTe, Magnetic Jade, Jade Pro, Jade
Gaming, Heavenly King, Magneto).

Hardware check (FUN60 Pro, fw v309, `scripts/hardware_smoke.py`): the table
read all zeros (GaoTe), key #1 was written as `1` (Magnetic Jade), read back as
`1`, then restored to `0` and read back as `0`. The same script cannot confirm
the global magnetic response mode: `SET_KEY_MAGNETISM_MODE` (`0x1D`) is
accepted, but `GET_KEY_MAGNETISM_MODE` (`0x9D`) reports `0` even after writing
`1`, so the read-back is stubbed on this model. A raw `0x9D` query returns
`9d 00 00 00 00 00 00 62` followed by zeros: an echo with a zero payload and
the correct checksum (`0x62`), not a stored value. Whether `SET 0x1D` changes
internal behaviour is not observable from the host.

- **Top deadzone (0xFB) is junk on stock v309.** It reads like `64485`, `7424` —
  the stock table lookup is out of bounds. The MONSMOD patch intercepts SET and
  GET for `0xFB` and keeps its own per-key table in patch SRAM, persisted in the
  patch config NVS so it survives a reboot; the depth-dispatch hook clamps
  reported travel to zero below it (with Schmitt hysteresis) and passes values
  above unchanged, so it removes rest noise without shrinking the bottom range.
  The driver writes it per key (`set_top_deadzone_key`) and exposes it in the web
  key inspector.
- Sub-command 0x04 is worth a second look: on this board `dks_travel` read back
  as one u16 per key over 2 pages, and the driver's `get_dks_travels` agrees.
  [PROTOCOL.md](PROTOCOL.md) section 3.5 lists 0x04 as 4-byte values, 16 pairs
  per page, which contradicts both — resolve that before DKS travel is written
  from either description.
- Write, paged (u16 tables): `[0x65, sub, 1, page, commit]` + up to 56 bytes of
  payload, with `commit = 1` on the **last page only**. Around 30 ms between
  pages, around 250 ms settle after the commit.
- Write, per key: `[0x65, sub, 0, key_index, commit]` + payload. This mirrors
  the vendor web app's own `_sendMagnetismInfoSimpleCMD`, and is the path used
  for every mode and snap-tap write here.
- **Sub-command `0xFE` is the max-calibration progress table, and it cannot be
  polled as a completion meter.** It is one u16 per key of *live* travel depth
  in 0.01 mm, so a released key reads 0 — and the firmware zeroes any entry
  below 20 counts (0.20 mm) on purpose. A host that counts "entries above
  threshold" therefore tops out at the number of keys held down at that instant
  and never reaches 60/60. The stock calibration itself is unaffected: its real
  accept rule is `restADC - bottomADC > 500` on the per-key sensor values, not
  the progress table.
  The MONSMOD patch adds `0xA3 GET_CAL_LATCH` for exactly this: a latched
  per-key peak table (32 keys/page, 64 bytes at `cmd_buf[2]`) that survives
  release, reset by `0x1E SET_MAGNETISM_MAX_CAL` when the sweep starts. Stock
  `0xFE` semantics are untouched so the vendor app keeps working; the driver
  uses `0xA3` when `PatchInfo::has_cal_latch()`, otherwise falls back to `0xFE`.
- **User picture display (mode 13) flickers one LED.** On this board the stock
  UserPicture renderer makes one LED unstable, independent of the stored color
  or the userpic slot. Rendering in mode 13 and then switching to mode 25
  ("Per-Key Color") keeps the frame and stops the flicker; this is what
  `monsgeek-web` does after every per-key RGB write (`USERPIC_LED_MODE` →
  `PERKEY_LIVE_LED_MODE`). Mode 25 is not visible in the LED-params readback.
  The right Fn key is matrix index 71 (a non-analog position): it has an LED and
  accepts RGB, but has no Hall sensor, actuation or travel.

## 6. Modes and the RT/CRT question

- The vendor app's own encoder is `base | 128` when "fire" is on: Rapid Trigger
  is the **orthogonal 0x80 flag**, not a base mode, and it combines with any
  base mode.
- Base modes confirmed on this board: 0 normal, 2 dks, 3 mt, 4 tgl_hold,
  5 tgl_dots, 7 snap. Anything else renders as `mode<n>`.
- **Undocumented values are accepted and stored.** Writing raw mode byte `1` to
  key A read back as `1` — but the key then produced **no output at all**
  (user-tested). Value 1 is a key-disabler on v309, not a classic-RT mode, so
  treat unknown values as key-disablers until proven otherwise. Values 1, 6, 8
  and up are undocumented on this firmware.
- **Standard Rapid Trigger vs Continuous RT:**
  Stock firmware implements Rapid Trigger as continuous RT (CRT): the armed flag is only cleared when travel drops below the release floor (`d <= rel`), so once actuated, any relative lift/press cycle re-fires the key anywhere in the stroke.

  The standard-RT binary patch in `firmwares/2304-v309/patch/` implements Standard Rapid Trigger at the firmware layer:
  - Hooks the real Mode 0 / RT per-key evaluation (`0x0800E26C`) and, whenever `rt_armed != 0` and travel rises above `disarm_floor` (`rel` when `0 < rel < act`, else `act - 0.05mm` clamped `>= 0.10mm`), clears `KEY_PRESSED_BITMAP[col]` and emits `0x08010A44(col, row, 0, 0)` if still pressed, then clears `rt_armed` (`0x2000201C + col*12 + row*2 + 0x2B4`).
  - **Live testing notes (2026-11-27 / 2026-11-29):**
    - **Case B (Resolved):** Missed single normal keypresses initially reported after flashing `fw_at32_patched.bin` were caused by uncalibrated post-`ry-flash` state (`ry-flash` wipes config/calibration); running `iot_driver calibrate` / `calibrate --rest-only` after flashing resolved them cleanly.
    - **Case A (Resolved):** Previously, requiring `is_pressed == 0` before disarming left shallow taps that lifted above `act` by less than `rt_release` stuck held down. Disassembly of `0x0800E26C` identified the clean release helper (`0x08010A44`), so `handle_rt_eval` now immediately releases the key and clears `rt_armed` once `d < disarm_floor`, with `0.05mm` hysteresis preventing boundary double-taps.
    - **Turbo Mode notes:** `fw_at32_patched.bin` supports `off` (`0`), `on` (`1`, blackout), and `dim` (`2`, static `1/4` RGB + frozen DMA/memset after 4 latch frames), blocking Caps Lock presses (`0x080078FC`, `HID 0x39`) in both `on` and `dim`. Both `iot_driver turbo off|on|dim` CLI and the TUI `Turbo Mode` spinner control all three states (verified live at `12,509.8 Hz` / `79.94 µs` avg in `dim`), and `SET_TURBO` (`0x20`) persists across power cycles via an append-only 512-slot log in internal flash sector `0x0801F800–0x0801FFFF`.

  **Getting the firmware.** The image the vendor serves is **DEFLATE-compressed,
  not encrypted** (49,431 -> 124,668 bytes; an earlier note here calling it
  encrypted was wrong — ~8 bits/byte entropy indicates compression as well as
  encryption, and that was not tested). It inflates to a plain image with its
  vector table at offset 0, base 0x08000000. `ry-flash --fetch 2304` does the
  same and knows this board:
  `{"dev_id": 2304, "vid": 12625, "pid": 20545, "name":
  "ry5088_akko_fun60pro_1m_8k", "displayName": "FUN60 PRO", "infor_id": [0, 9]}`.

- Modes live in the **active profile**. Keymaps are per (profile, layer) with
  4 layers, and the Fn table is a separate store (sys 0/1).

## 7. Reading right after a write, and flaky identity (v309 quirks)

Two firmware behaviours that anything talking to this board has to defend
against:

1. **Stale table reads.** A magnetism read issued too soon after a commit comes
   back *shifted*: the `press` table reads as the value just written to `lift`,
   `rt_lift` reads 0, `modtap` reads minutes. 250 ms after a commit is **not
   enough** on this firmware. Reads only became trustworthy behind a 2 s window
   — and a tool that reads immediately will show you numbers that are fiction,
   then helpfully write those numbers back.
2. **Stale identity frames.** `GET_USB_VERSION` was caught answering once with a
   foreign frame, which silently flips the travel precision between
   0.01 mm/unit and 0.1 mm/unit and therefore misreports every travel value. The
   identity read has to be retried until the device id is known or the version
   word is plausible.

Both also appear in milder form on the settings path: `GET_REPORT` (0x83),
`GET_KBOPTION` (0x89) and `GET_USB_VERSION` (0x8F) can answer with the
*previous* command's response, so a GET is worth retrying until it echoes the
command that was sent.

The keymatrix has the same one-command lag: a `GET_KEYMATRIX`/`GET_FN` issued
immediately after `SET_KEYMATRIX`/`SET_FN` returned the state *before* the
write. The web layers editor therefore polls the read-back until the new value
appears (bounded) instead of trusting a single read.

### 7.1 Phantom SnapTap dots were an accepted zero page, not a stored pair

`GET_MULTI_MAGNETISM` (0xE5) is the exception to the retry rule above: its
64-byte reply **carries no command echo**, so there is nothing in the frame that
says which sub-command or page it belongs to. `FlowControlTransport::query_page`
can only check the length. A foreign or zero-filled 64-byte report is therefore
accepted as a page.

The SnapTap bind table (`sub 0x09`) is one byte per key with `0xFF` = unbound.
An all-zero page decodes as "every key is bound to key index 0", and index 0 is
a matrix gap on this board. Before the fix, the web UI filtered only `0xFF`, so
*every* key got a grey SnapTap dot and the pair list rendered `Esc ↔ ?` — which
is why keys like Tab and CapsLock appeared "SnapTap enabled" without ever being
paired. A live dump proved the stored table was untouched (`ff` × 84, stable
across repeated reads), so nothing was set on the device.

Fix (host side only, firmware semantics untouched):

- `board::valid_snaptap_partner` requires a **mutual** binding between two real
  analog keys; self-references, gap indices and one-sided bindings are ignored.
- The web UI additionally requires the partner to exist in the snapshot before
  painting a dot or listing a pair.
- `mag-raw <subcmd> --pages N --repeat M` dumps raw pages so this class of
  problem can be bisected without guessing.

### 7.2 Priority Scan entries are real stored state, and are now auditable

Unlike SnapTap, `GET_PRIORITY_MASK` (0xA1) echoes its command and returns the
patch's canonicalised list, so a misread is rejected by the echo check. A
stored mode-3 mask always ends in `FF` padding (the encoder's fingerprint) and
is appended to the patch NVS log at `0x0801F800`, then re-applied on boot.

Two consequences:

- An entry can only exist because a host sent `SET_PRIORITY_MASK` (0x21). Stock
  v309 has no handler for 0x21, and the stock app never sends patch-only
  opcodes, so the writer was this driver/UI/CLI, not the vendor software.
- The old web UI could arm the priority picker from the Settings tab while the
  keyboard lived on another tab; the picker stayed active invisibly and the
  next ordinary key click wrote Priority Scan instead of selecting the key.
  That is the most likely way a key the user never picked (e.g. Tab) ended up in
  the list. The picker now jumps to the keyboard when armed, cancels on tab
  change and on `Esc`, and shows its state in the toolbar.

Every persistent write is also logged by the server as
`[write] priority-scan ...`, `[write] snaptap ...` and `[write] key ...`, with
the exact payload, so "why is this set?" has an answer next time.

## 8. Where this stands in the driver

Measured against `79c45f1`. "Not handled" means the repository does not do it
today — this section describes the hardware and the code side by side so the
gap is visible rather than implied.

| finding | driver today | handled |
|---|---|---|
| Read gate after a magnetism commit | **Handled in `monsgeek-keyboard/src/lib.rs`.** Enforces a 2 s gate (`MAGNETISM_READ_GATE`) since the last committed magnetism write before `get_magnetism` reads tables back, plus `400 ms` (`POLLING_RATE_READ_GATE`) after `set_polling_rate` and `250 ms` settle per committed write. | yes |
| Rate read-back after `SET_REPORT` | Enforced via `POLLING_RATE_READ_GATE` (`400 ms`) in `KeyboardInterface::get_polling_rate` (`monsgeek-keyboard/src/lib.rs`). | yes |
| Identity plausibility | `get_device_id` / `get_version` retry once after `20 ms` if a stale `0x8F` frame returns `0`. | yes |
| Top deadzone (0xFB) | **Implemented by the MONSMOD patch.** `handle_vendor_cmd` keeps a per-key table for `0x65/sub=0xFB` (SET, paged and per-key forms) and serves it on `0xE5/sub=0xFB` (GET). The depth-dispatch hook at `0x0800DF18` clamps depth to zero below it with Schmitt hysteresis (enter at `dz`, leave above `dz+2`) before the mode handler runs, so normal keys, RT and SnapTap all honour it; the ADC filter no longer carries a raw-count copy of this check. Driver `set_top_deadzone_key` and the web key inspector write it per key; `get_all_triggers` exposes it in the snapshot. Verified on hardware (hard-clamp version): 0.06 mm writes and reads back, 0 restores. On unpatched v309 the driver still refuses `0xFB` writes. | yes |
| Precision from the version word | thresholds 1280 / 768 → ×200 / ×100 / ×10 (`monsgeek-transport/src/protocol.rs`, `Precision`) | yes |
| `0x80` RT flag kept orthogonal to the base mode, unknown bases preserved | `KeyMode` / `ModeByte` (`monsgeek-keyboard/src/magnetism.rs`) | yes |
| Polling rate code at frame[2] | `POLLING_RATE_FRAME_OFFSET` (`monsgeek-keyboard/src/lib.rs`) | yes |
| Rate capped at the model's maximum (8000 Hz here) | `reportRate` in the device database | yes |
| Control offered below the 0x0400 gate, per 3.1 | `("MonsGeek", 2304)` in `POLLING_RATE_NO_VERSION_GATE` (`iot_driver_linux/src/device_loader.rs`) | yes |
| KBOPTION layout, including 25 ms RT-stability steps | `KeyboardOptions` (`monsgeek-keyboard/src/settings.rs`) | yes |
| This model's board facts | `data/devices.json` / `data/device_matrices.json`: id 2304, 61 keys, 4 layers, magnetism, 8000 Hz, matrix `ry5088_akko_fun60pro_1m_8k` | yes |
| Standard RT armed mask disarm | Stock CRT (`0x0800E26C`) only clears `rt_armed` when `d < 10` (`0.10mm`). Current `MONSMOD` (`v1 [standard_rt, turbo]`) hooks `0x0800E26C` via `handle_rt_eval(row, col)`, clearing `rt_armed` (`0x2000201C + col*12 + row*2 + 0x2B4`) when `is_pressed == 0` and `d < disarm_floor`. *(Updated from the earlier misidentified `0x08001FE8` bootloader hook; see §3.5 / §6 for open live-testing issue.)* | partial |
| Max-cal progress (`0xFE` zeroes entries under 0.20 mm) | Read path is handled: `poll_max_calibration` uses the patch's `0xA3` latch when present (`has_cal_latch()`) and falls back to stock `0xFE` otherwise. Stock `0xFE` is still a live-depth table, so the fallback completion test stays a host heuristic (`CAL_DONE_DEPTH_RAW = 300` = 3.00 mm). Correctness never depends on the meter: the firmware's own accept rule does the real work. | yes (host side) |
| Priority Scan (`0x21`/`0xA1`, patch-only) | `get_priority_mask` / `set_priority_mask` behind `PatchInfo::has_priority_scan()`; `board::decode_priority_keys` / `encode_priority_key_list` implement mode 1 (WASD mask) and mode 3 (canonical key list padded with `0xFF`, max 5 keys); reads are echo-validated. Every write is logged by the server (`[write] priority-scan ...`). | yes |
| SnapTap bind table misreads (`0x09`, no command echo) | `board::valid_snaptap_partner` only reports a pair when the binding is **mutual** between two real analog keys; self-references, matrix gaps and one-sided writes are dropped, and the UI skips pairs whose partner is absent from the snapshot. `mag-raw <sub> --pages N --repeat M` dumps raw pages for bisecting this class of problem. | yes |
| Stock ADC filter & main loop stability | Custom ADC filter: `handle_adc_filter` replaces the stock 8-sample boxcar at `0x08005C94` with a 4-sample trimmed mean (drop min/max) plus a 3-tier adaptive EMA (`1/4` stationary, `1/2` moderate, `3/4` fast edge) and, above 60 counts of accumulated movement, a guarded two-newest-sample fast window (monotonic with the movement direction). The raw 1-sample bypass (`0x08005C10`) stays reverted, and the USB configured check (`0x08014234`) and periodic loop (`0x0801424A`) stay stock to avoid raw-ADC double tapping; `CAP_FAST_SCAN` omitted. | yes |
| Default bottom deadzone | Stock driver default was 0.3mm. Changed to 0.0mm in `TravelSettings::default()` (`iot_driver_linux/src/profile/types.rs`) and auto-applied by `set-rt standard` (`triggers.rs`). | yes |

## 9. Rules for not bricking it

- Chunked SETs are unchecked on this family: never send bulk `SET_MACRO` or
  oversized chunks (`macro_id ≥ 16` overflows the stack in the flash saver).
- A restore should always check the device id, commit once per batch, settle,
  and then read everything back — a mismatch is a result, not a warning to
  swallow.
- Bulk writes have to respect the firmware's lack of bounds checking: paged u16
  writes with commit-on-last-page, and per-key writes for mode bytes (the
  vendor app's own path).
- Rule of thumb: **dump before you poke.** The captured dumps for this board,
  including the factory state it shipped with, are in
  `iot_driver_linux/tests/fixtures/fun60pro/`.

## 10. Switch and travel specs (what the vendor says vs. what the firmware does)

Source: MonsGeek's FUN60 Pro & Max product page (monsgeek.com), the Akko Glare
datasheet, and this repo's own device database / firmware.

**Akko Glare Magnetic Switch** (the HE switch shipped in the FUN60):

| Property | Value |
|---|---|
| Type | Linear magnetic (Hall effect), PC top / POM stem / PC bottom, LED diffuser |
| Total travel | **3.4 mm** |
| Initial force | 25 gf min |
| Actuation force | 40 ± 5 gf at 2.0 mm |
| Bottom-out force | 48 gf max |
| Initial magnetic flux | 95 + 15 GS (1.6 mm PCB) |
| Bottom-out magnetic flux | 589 + 50 GS (1.6 mm PCB) |

The very light 25 gf initial force is why a resting finger already sits
~0.3 mm into the stroke ("switches rest ~0.3 mm depressed", §5/CLI `depth`): the
spring barely resists a hand.

**Travel range.** Total travel is 3.4 mm and that is the calibration /
normalization span. The vendor app exposes *settable* actuation and release
only up to 3.3 mm: with no bottom deadzone the last 0.1 mm cannot be reached
reliably. The driver models both: `KeyboardInterface::max_travel_mm` returns
3.4 mm for dev_id 2304 (used by calibration and the analog scaling), while the
web UI's `trigger_max_mm` is 3.3 mm and is what act/release/RT values are
validated and clamped against. The protocol's generic maximum is 4.0 mm, so a
host that accepts 4.0 mm can write an actuation point the switch can never
reach.

**Precision claims.** Marketing says "0.005 mm RT" and Amazon says 0.005 mm
actuation steps; this v309 unit reports precision from the version word
(`0x0309 >= 768`) as **0.01 mm**. 0.005 mm is a newer-firmware / different-model
claim. Trust the version word, not the box (see §2).

**Key counts are inconsistent across sources:** `data/devices.json` says 61
keys, `data/device_matrices.json` has 60 named positions, and the runtime scan
extent is 84 matrix slots. The matrix is sparse (14 columns × 6 rows) and 60
positions carry keys; the 61st is not in the matrix (Fn is a layer modifier, not
a matrix key). Treat 60 as the matrix key count and 84 as the scan extent.
Row 0 of the 14×6 scan matrix is unpopulated: all 60 named keys are on rows
1–5, which is why the patch's ring-counter advance skips row 0.

## 11. RT flavours and patch layout (December 2026)

- `0x1F`/`0x9F` select three RT flavour values: `0` bounded (3-state,
  default), `1` continuous and `2` relative. Values `1` and `2` both pass
  through to the stock engine, which already tracks a per-key reference depth
  with separate press/lift sensitivities; the patch's own relative engine was
  removed as redundant. The web UI offers all three, and the stored value
  (0-2) now survives a reboot (`cfg_nvs_rt_flavour`); it used to be masked to
  one bit, turning `2` back into `0`.
- The MONSMOD patch no longer fits in the 4 KB hole alone: `.text2` lives at
  `0x08020000`, the erased gap inside the app region before config
  (`0x08028000`). The flashed image therefore extends past `0x08020000`; the
  bootloader erases and accepts that whole region.
- ADC filtering uses a trimmed mean plus movement-accumulated EMA tiers (with
  a guarded two-sample fast window on sustained movement), and patch NVS saves
  are deferred until the keyboard is idle.
- Benchmark telemetry (`GET_BENCH` `0xA2`, pages 0-6, capability bits 12-15)
  and the measured latency results are documented in
  [LATENCY_RESEARCH.md](LATENCY_RESEARCH.md).
