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
- **Stock ADC filter (`0x08005C10`) & main loop (`0x08014234`, `0x0801424A`) restored:** Bypassing the 8-sample boxcar + 2-sample EMA ADC filter (`0x08005C10` NOP) caused external noise / double key tapping on raw single-sample MUX sweeps. Restoring the stock filter (`CAP_FAST_SCAN` removed; capabilities = `[standard_rt, turbo]`), `cmp r0, #6` USB gating (`0x08014234`), and periodic loop (`0x0801424A`) keeps sweep rate at **`12,401 Hz`** (`80.64 µs` avg via DWT `bench`).
- **Turbo Mode (`0x20` SET / `0xA0` GET):**
  - Supports three states: `0` = off (stock RGB + Caps Lock active), `1` = `on` (full blackout via `*0x20005EAC |= (1 << 4)`), and `2` = `dim` (static `1/4` brightness RGB with animation/DMA updates frozen).
  - After 4 latch frames in either `on` or `dim`, skips redundant `1,464B` LED `memset` (`0x08014292` → `handle_led_memset`) and `DMA memcpy` (`0x080142B2` → `handle_led_dma_copy`).
  - Suppresses indicator LED overlay (`0x0801429A` → `handle_indicator_led` skipping `0x08014880`) and **suppresses new Caps Lock key presses (`0x080078FC` → `handle_press_hid_key`, `HID 0x39`)** while allowing releases (`0x08007840`) to pass cleanly.
  - Note on the `~200 µs` max sweep latency in `bench`: disassembly of `matrix_scan` (`0x08005774..0x0800640E`) shows each call scans **1 column per call** (`col 0..13`, looping `row 0..5`) and skips unpopulated matrix slots immediately at `0x08005898`. Thus empty/sparse columns finish in `2.85–7.47 µs`, typical columns average `~80 µs`, and dense 6-key columns (MUX settle + ADC poll + filter + `sdiv` interpolation + RT eval) plus USB OTGHS / timer IRQs / periodic housekeeping hit `~190–213 µs` — not the `~5 µs` LED `memset`/`memcpy`.
- **Hardware Telemetry Profiler (`0x22` SET / `0xA2` GET):** Uses ARM Cortex-M4 DWT cycle counter (`0xE0001004` @ 144 MHz).
- **Priority Scan retired:** Sequential MUX progression (`0x080133B4`) requires whole-matrix sweeps to keep even columns from dropping.
- **Default 8 kHz Polling Rate (`0x0801C276`):** The ROM factory config struct (`0x0801C274`, `0xEC` bytes loaded by `0x08011144` after flash wipes or factory resets) stores `0x01` (`4000 Hz`) at byte offset `+2`. `hooks.py` patches `0x0801C276` to `0x00` (`8000 Hz`) so fresh flashes boot directly at 8 kHz.

## 4. Simple settings (all verified)

| setting | GET / SET | layout | notes |
|---|---|---|---|
| Profile | 0x84 / 0x04 | frame[1] | 4 profiles |
| Polling | 0x83 / 0x03 | code at **frame[2]** | SET `[0x00, code]`; frame[1] is reserved and reads 0, so reading there makes every rate look like the 8 kHz code (see 3.1) |
| Debounce | 0x86 / 0x06 | frame[1], ms | currently 0 |
| LED on/off | 0x85 / 0x05 | frame[1] | polarity looks inverted (0 = on); WRITE polarity unconfirmed, needs a see-it-with-your-eyes test |
| LED params | 0x87 / 0x07 (Bit8) | `[mode, speed_raw, brightness, option, r, g, b]` | user speed = `4 - speed_raw`; current mode 1 (constant), rgb ≈ white |
| KBOPTION | 0x89 / 0x09 | `[os, fn_layer, anti_mistouch, rt_stability, wasd_swap]` | `v309` firmware reads/writes only the first 4 bytes (`wasd_swap` at byte 5 is ignored on this 61-key layout; use `iot_driver fn-arrows on` to bind `Fn+W/A/S/D` → arrows in the Fn layer) |

- Two LED readings are open questions on v309: brightness reads 0 while the
  board is clearly lit, and the option low nibble reads `0x07` ("dazzle" in the
  usual decode) while the LEDs are a static white. Take both with salt.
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
| u16 LE | 0x00 press, 0x01 lift, 0x02 rt_press, 0x03 rt_lift, 0x04 dks_travel, 0x06 bottom deadzone, 0xFB top deadzone | 2 |
| — | 0x0A dks_modes | 8 (not decoded here) |

- **Top deadzone (0xFB) is junk on v309.** It reads like `64485`, `7424` —
  treat it as unsupported even though the sub-command echoes normally.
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
    - **Turbo Mode notes:** `fw_at32_patched.bin` supports `off` (`0`), `on` (`1`, blackout), and `dim` (`2`, static `1/4` RGB + frozen DMA/memset after 4 latch frames), blocking Caps Lock presses (`0x080078FC`, `HID 0x39`) in both `on` and `dim`. Both `iot_driver turbo off|on|dim` CLI and the TUI `Turbo Mode` spinner control all three states (verified live at `12,509.8 Hz` / `79.94 µs` avg in `dim`). Remaining minor note: `g_turbo_mode` in SRAM resets to `0` across power cycles.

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

## 8. Where this stands in the driver

Measured against `79c45f1`. "Not handled" means the repository does not do it
today — this section describes the hardware and the code side by side so the
gap is visible rather than implied.

| finding | driver today | handled |
|---|---|---|
| Read gate after a magnetism commit | `MAGNETISM_SETTLE_MS = 250` (`monsgeek-keyboard/src/lib.rs`) is the delay *inside* the final per-key write (`send_with_delay`). There is no stateful gate, so a read issued from a later call can still land on a shifted table | no |
| Rate read-back after `SET_REPORT` | `set_polling_rate` sends `[0, code]` and returns; `get_polling_rate` reads immediately, inside the window where v309 still serves the previous code | no |
| Identity plausibility | `get_device_id` / `get_version` accept the first frame whose echo matches; a foreign frame that happens to echo can still flip the precision | no |
| Top deadzone (0xFB) | **Handled by MONSMOD patch + driver guard.** `handle_vendor_cmd` intercepts `0x65/sub=0xFB` (SET) and `0xE5/sub=0xFB` (GET) in firmware, returning clean 0.00mm across all keys without touching the stock dispatch table. Driver `set_top_deadzone_all` and `get_all_triggers` skip the 0xFB transaction on unpatched v309 via `get_patch_info()` version gate in `monsgeek-keyboard/src/lib.rs`. | yes |
| Precision from the version word | thresholds 1280 / 768 → ×200 / ×100 / ×10 (`monsgeek-transport/src/protocol.rs`, `Precision`) | yes |
| `0x80` RT flag kept orthogonal to the base mode, unknown bases preserved | `KeyMode` / `ModeByte` (`monsgeek-keyboard/src/magnetism.rs`) | yes |
| Polling rate code at frame[2] | `POLLING_RATE_FRAME_OFFSET` (`monsgeek-keyboard/src/lib.rs`) | yes |
| Rate capped at the model's maximum (8000 Hz here) | `reportRate` in the device database | yes |
| Control offered below the 0x0400 gate, per 3.1 | `("MonsGeek", 2304)` in `POLLING_RATE_NO_VERSION_GATE` (`iot_driver_linux/src/device_loader.rs`) | yes |
| KBOPTION layout, including 25 ms RT-stability steps | `KeyboardOptions` (`monsgeek-keyboard/src/settings.rs`) | yes |
| This model's board facts | `data/devices.json` / `data/device_matrices.json`: id 2304, 61 keys, 4 layers, magnetism, 8000 Hz, matrix `ry5088_akko_fun60pro_1m_8k` | yes |
| Standard RT armed mask disarm | Stock CRT (`0x0800E26C`) only clears `rt_armed` when `d < 10` (`0.10mm`). Current `MONSMOD` (`v1 [standard_rt, turbo]`) hooks `0x0800E26C` via `handle_rt_eval(row, col)`, clearing `rt_armed` (`0x2000201C + col*12 + row*2 + 0x2B4`) when `is_pressed == 0` and `d < disarm_floor`. *(Updated from the earlier misidentified `0x08001FE8` bootloader hook; see §3.5 / §6 for open live-testing issue.)* | partial |
| Stock ADC filter & main loop stability | Restored stock 8-sample boxcar + 2-sample EMA (`0x08005C10`), USB configured check (`0x08014234`), and periodic loop (`0x0801424A`) to eliminate raw-ADC double tapping; `CAP_FAST_SCAN` omitted. | yes |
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
