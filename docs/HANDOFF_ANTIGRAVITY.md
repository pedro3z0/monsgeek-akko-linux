# Handoff — FUN60 Pro calibration, phantom settings and web UI rework

Target: **MonsGeek FUN60 Pro**, VID `0x3151` / PID `0x502d`, **dev_id 2304**,
firmware **v309** (AT32F405RCT7, 0.01 mm travel units).

Written after a session that fixed the "calibration can never finish" bug,
explained two "I never set that" symptoms, and reworked the web UI. Everything
below is either **done and verified**, **built but not yet on the device**, or
**explicitly open** — the labels matter.

> Working tree is uncommitted and there is no `git` CLI on the machine that made
> these changes, so review the files directly rather than a diff.

---

## 1. TL;DR

| Area | State |
|---|---|
| Firmware patch (`MONSMOD` for 2304) | **Flashed.** Device reports `caps=0x0E80`. Text 4340/4352 B, `cold_adc` 384/388, `dead_exit` 152/180, `dead2` 106/108, `python hooks.py validate` → OK. |
| Driver (`monsgeek-keyboard`, `monsgeek-web`) | **Done**, builds, 11 tests pass. |
| Web UI | **Done**, rebuilt, served, screenshotted; live calibration not yet exercised on hardware. |
| Device right now | `caps=0x0E80`, config wiped by the flash: Turbo `dim`, Priority Scan back to the WASD default, no SnapTap pairs. Recalibrate and re-apply your settings. |
| Blocking next step | Rest + max calibration with the new latch (needs key presses). |

The three user-visible problems and their causes:

1. **Calibration progress stuck.** `GET_MULTI_MAGNETISM sub 0xFE` is a *live*
   depth table and the firmware zeroes every entry below 20 counts (0.20 mm).
   Released keys therefore read 0, so a host that counts "values above
   threshold" can never reach 60/60. Stock calibration itself is fine — its own
   accept rule is `restADC - bottomADC > 500`.
2. **Priority Scan showed a key the user never picked (Tab).** Real stored state,
   written by this driver/UI — the mode-3 payload's `FF` padding is this
   encoder's fingerprint, and stock v309 has no `0x21` handler at all. Most
   likely route: the Settings tab's "Pick on Keyboard" armed the picker while
   the keyboard was on another tab, so an ordinary key click wrote Priority
   Scan.
3. **SnapTap dots on CapsLock/Tab.** *Not* stored state — the device's bind
   table is 84 × `0xFF` (empty), verified three times. `GET_MULTI_MAGNETISM`
   replies carry **no command echo**, so an all-zero 64-byte report is accepted
   as a page and decodes as "every key is bound to 0"; the UI only filtered
   `0xFF`, so every key looked paired.

---

## 2. Firmware changes (flashed 2026-12-12)

Source: `firmwares/2304-v309/patch/` (`handlers.c`, `hooks.py`, `patch.ld`,
`Makefile`). Image: `firmwares/2304-v309/fw_at32_patched.bin`.

### 2.1 Calibration latch — new `0xA3 GET_CAL_LATCH`

Why: give the host a progress meter that survives key release **without**
changing stock behaviour (the vendor app must keep working).

- Mirrors the stock progress table `0x200020D8` (84 × u16, live depth in
  0.01 mm) into patch BSS `g_cal_latch[84]`.
- Samples on every matrix-scan exit **only while the stock max-cal flag
  `0x20002919` is non-zero** (`handle_matrix_scan_exit`), keeping per-key peaks.
- Reset by `0x1E SET_MAGNETISM_MAX_CAL` when the payload is non-zero, i.e. when
  a sweep starts. `0x1E` still passes through to stock untouched.
- `0xA3` is paged: request `[0xA3, page]`, page size 32 keys, reply 64 bytes at
  `cmd_buf[2]` (3 pages, ~117 ms total). Keys ≥ 84 read 0.
- Capability bit 11 `CAP_CAL_LATCH`; built mask is now
  `standard_rt | turbo | priority_scan | cal_latch` = **0x0E80**.

Stock `0xFE` semantics were deliberately **not** hijacked — redefining it would
break the vendor configurator.

### 2.2 Space for the latch

`.text` was at 98 % of the flash hole, so cold-only handlers were moved out:

| Section | Address | Size (used/limit) | Contents |
|---|---|---|---|
| `.cold_adc` | `0x08005CA4` | 384 / 388 | `handle_led_effect`, LED helpers |
| `.dead_exit` | `0x080063D4` | 152 / 180 | `handle_led_memset` |
| `.dead2` | `0x08005784` | 74 / 108 | `handle_indicator_led`, `put_le32` |

`patch.ld`, `Makefile` and `hooks.py` (size validation + splice) all know about
`DEAD2`. The `Makefile` was made Windows-friendly (`mingw32-make`, explicit
Python/LLVM paths).

### 2.3 Build / validate / flash

```powershell
cd firmwares\2304-v309\patch
mingw32-make clean
mingw32-make            # hook.elf + hook.bin + cold_adc/dead_exit/dead2 bins
mingw32-make patch      # splices into ..\fw_at32_patched.bin
python hooks.py validate
```

Expected tail of `make patch`:

```
Flash: 4272 / 4352 bytes (98%)
  Cold section: 384 / 388 bytes at 0x08005CA4
  Dead-exit section: 152 / 180 bytes at 0x080063D4
  Dead2 section: 74 / 108 bytes at 0x08005784
All hook points validated OK.
```

Flashing (only with the owner's go-ahead — it **wipes app config** and forces a
per-key recalibration):

```powershell
$RY = "..\ry5088-flasher\flasher\target\release\ry-flash.exe"
& $RY --detect --json                                   # expect dev_id 2304
& $RY --image firmwares\2304-v309\fw_at32_patched.bin --arm --json
& $RY --detect --json
```

Expect `{"flashed":true,"match":true,"post_dev_id":2304,"ok":true}`. Keep
`firmwares/2304-v309/fw_at32.bin` (stock) as the fallback image. Never flash a
different dev_id's image.

After flashing, confirm the latch is live:

```powershell
cd iot_driver_linux
.\target\release\monsgeek-web.exe info | Select-String -Pattern 'caps|patch'
# then, during a max sweep:
.\target\release\monsgeek-web.exe calibrate max-progress --raw
```

`--raw` now prints `value=<raw> (<mm> mm) done=<bool>` per key.

---

## 3. Driver changes

### 3.1 `monsgeek-transport`

- `protocol::GET_CAL_LATCH = 0xA3`.

### 3.2 `monsgeek-keyboard`

- `KeyboardInterface::get_cal_latch_progress(page)` — paged latch read.
- `PatchInfo::has_cal_latch()` — capability bit 11 gate.
- `get_magnetism(...)` is now **`pub`** so diagnostics can dump raw pages.
- Existing, unchanged semantics: `set_magnetism` keeps its 4 × 30 ms write
  spacing + `MAGNETISM_SETTLE_MS` (250 ms) and `MAGNETISM_READ_GATE` (2 s) —
  these are real firmware constraints (stale/shifted table reads, see
  `docs/FUN60_PRO.md` §7), not tuning knobs.

### 3.3 `monsgeek-web`

- `BoardContext.patch` is read once at connect and reused by `read_snapshot` /
  `poll_max_calibration` (no repeated identity round-trips).
- `poll_max_calibration` uses `0xA3` when available, else `0xFE`; completion is
  a host heuristic `CAL_DONE_DEPTH_RAW = 300` (3.00 mm), deliberately stricter
  than the firmware's accept rule.
- `apply_key_settings` only performs the omitted-field read (`get_all_triggers`)
  when a field is actually omitted; a full request is one write pass.
- `apply_priority_preset` + `decode_priority_keys` / `encode_priority_key_list`:
  mode 1 = WASD mask, mode 3 = canonical key list padded with `0xFF`, max 5 keys.
- `valid_snaptap_partner(binds, idx, real_keys)` — a pair is reported only when
  the binding is **mutual** between two real analog keys.
- New diagnostics: `mag-raw <subcmd> --pages N --repeat M` (raw page dump),
  `raw-adc <key> --repeat N` (newest 8 unfiltered ADC ring samples per key via
  patch command `0xA4`, for noise/baseline work), `drift --seconds N` (read-only
  idle capture of per-key depth events: events, first/last/min/max/span, for
  quantifying sensor drift before adding any auto-baseline correction), and
  `parse_u8` helper.
- `audit()` — every persistent write is logged to stderr:
  `[write] priority-scan preset=custom mode=3 keys=[9, 21] mask=0x...`,
  `[write] snaptap pair a=9 b=21`, `[write] key [...] act=... rel=...`.

---

## 4. Web UI changes (`monsgeek-web/src/ui.html`)

- **Monochrome design system**: near-black chrome, single white accent;
  colour reserved for warnings/errors. Cards, keycaps, dots, progress bars and
  the toolbar were rebuilt on the new palette.
- **Settings apply latency**: optimistic local update → background HID write →
  deferred reconcile read via `queueRefresh()` (respects the 2 s read gate), with
  rollback on error. `MAGNETISM_SETTLE_MS` and the gate are unchanged.
  Measured before/after on this machine: `POST /api/key` ≈ 400–430 ms,
  `GET /api/status` ≈ 570–1030 ms.
- **Selection UX**: the Multi-Select toggle is gone. Clicking a key always
  toggles it in the selection; clicking the same key again within 400 ms
  isolates it. Toolbar has **Select All** / **Deselect All** (`quickWasdBtn`
  kept). Hint text is count-based.
- **Calibration card**: per-key matrix (`#calRows`), bar fill per key from
  `p.raw_counts`, dashed threshold tick at `CAL_DONE_RAW = 300`,
  `CAL_FULL_RAW = 400`, done-state styling, rest-countdown and poll/finish
  flows rewritten.
- **Priority picker hardening**: `setPriorityPicker()`; arming from Settings
  jumps to the Triggers tab first; cancels on tab change and `Esc`; state is
  always visible in the toolbar.
- **Per-key RGB + image import**: new `/api/rgb` GET/POST on top of the stock
  userpic slot 0 (`SET_USERPIC 0x0C` / `GET_USERPIC 0x8C`). The device's own
  picture is the source of truth, so each paint is a read-modify-write and never
  wipes untouched keys. The toolbar has a paint color, Paint Selected, Clear All
  RGB, Import Image (with crop-borders and gain options, previewed on the
  on-screen keyboard before Apply), and a dedicated Fn swatch (matrix index 71).
  Images cover all 84 matrix positions. Keycaps show their color as a 5 px top
  strip.
- **Flicker-free per-key display**: the stock UserPicture renderer (mode 13)
  flickers one LED on this board. `update_key_colors` renders in mode 13 for
  300 ms and then switches to mode 25 ("Per-Key Color"), which keeps the frame
  without flicker. Mode 25 is not reflected in the LED-params readback (it
  reads 0), so the UI treats a stored picture + mode 0 as mode 25. A slow page
  load re-renders the stored picture because mode 25 keeps the last frame.
- **Turbo vs RGB**: Turbo blanks (on) or freezes at 1/4 (dim) the LED buffer, so
  RGB writes made while it is active were invisible. `/api/led` and `/api/rgb`
  now apply the change first and only then turn Turbo off (order matters: a
  failed write must not silently disable Turbo), returning
  `turbo_disabled: true` so the UI can say so.
- **SnapTap rendering**: legend corrected (white = RT, grey = SnapTap, amber =
  Priority); no dot and no pair entry unless `valid_snaptap_partner` agreed.
- **Layers editor** (new tab, `/api/layers` GET/POST, `/api/hid-usages`): reads
  any of the 4 keymatrix layers or the Fn table (Windows/Mac) for any of the 4
  profiles, draws it on the keyboard, and remaps one key to a HID usage. Reads
  are on demand (8 pages), writes are followed by a bounded read-back poll
  because the device answers the first read after a write with the previous
  state. **Download Backup** exports all 6 views of a profile as JSON.
- Deep-linkable tabs (`#settings`, `#triggers`, …) for screenshots/bookmarks.

---

## 4a. Performance & logic analysis

Measured on the current patched firmware (`bench --ms 1500`): **35,196 Hz**
main loop, **28.41 µs** average per column pass, 104.69 µs worst case. USB is
High-Speed with `bInterval = 1` (125 µs), so a key press reaches the host in
roughly **0.2–0.5 ms**. Where the remaining cost sits, and what is worth doing:

| Area | Finding | Action |
|---|---|---|
| ADC filter | 4-sample trimmed mean + 3-tier EMA is O(1) per key; the 1/8 rest tier cut synthetic threshold crossings ~113 → ~4 without changing speed consistency | done (flashed) |
| Priority scan | Strict 1:1 interleave, one column per pass. With P priority columns the priority period is `2P` passes and background `2(14-P)`. More than 5 priority *columns* makes priority keys slower | keep ≤5 columns; 8 keys only with a column cap |
| Cal latch | Samples 6 entries per column only while max-cal is active | fine |
| Raw ADC diag | One HID round trip per key, range-validated with retry | diagnostics only |
| Web snapshot | Serial HID reads dominate (~0.6–1 s). Fetching only the tables the active tab needs is the remaining win | TODO |
| Layers editor | Reads one view per action; a batch remap should write all keys then poll once | TODO |
| Analog SDK daemon | Event-driven depth reads + seqlock shared memory, no per-report allocation | design below |

**Analog SDK and latency.** Such a daemon does *not* sit in the keyboard's
input path: the OS still receives the normal HID reports directly, so typing
and gaming latency is unchanged. It reads the separate depth stream (EP2) and
publishes values. Only an application that chooses to consume analog values
pays the extra user-space hop (~50–200 µs) plus scheduling; the shared-memory
read itself is sub-microsecond. The real risks are device ownership (one
process must own the handle, or Windows sharing flags must allow several),
CPU cost of continuous reads (well under 1%), and keycode→physical-key mapping.

**Other feature gaps found locally** (no web access this session): the vendor
app also exposes an **Axis Type** (switch profile) setting, DKS/mod-tap key
types, and 4 key layers × 4 Fn layers. The driver already models DKS slots and
Fn layers, so these are UI work; Axis Type needs its vendor command discovered
and dumped before anything is written.

---

## 5. What was actually measured on hardware

- `mag-raw 0x09 --pages 2 --repeat 3` → `ff` × 84, identical on every run, so
  **no SnapTap binding exists on the device**.
- `mag-raw 0x07 --pages 2` → all `00` (all keys mode 0, i.e. no RT, no snap).
- `mag-raw 0x00 --pages 3` → plausible u16 travel table (values like `0x0118`
  = 280 → 2.80 mm), which is why 0xFE/0x00 misreads are subtle rather than
  obviously broken.
- Priority Scan before → `0xffffffffff021509` (`09 15 02 FF FF FF FF FF` =
  A, D, **Tab**); after removing only Tab → `0xffffffffffff1509` (A, D).
  Entry was restored to A+D afterwards because it was intentional.
- Patch identity on the running device after the flash: `MONSMOD`, version 1,
  caps `0x0E80` (cal latch present). Before the flash it reported `0x0680`.
  Same read: 8000 Hz, 60 keys, Turbo `dim`, RT flavour `standard`, Priority
  Scan reset to the WASD default by the config wipe.

---

## 6. Open work

1. **Flash the new firmware** (owner approval required) → `0x0E80` caps →
   recalibrate every key → verify `0xA3` during a max sweep.
   Note: after flashing, the UI must show the *latch* path; if `0x0680` is still
   reported, the flash did not take.
2. **Live calibration validation**: rest + max sweep with the new image, check
   the matrix reaches 60/60 while keys are released (that is the whole point of
   the latch) and that the stock app can still calibrate afterwards.
3. **Single-key regression pass** per `AGENTS.md` §4 (actuation/disarm/chatter
   on one key at a time) — the firmware patch itself was not changed in this
   session beyond the latch and section moves, but a reflash wipes config, so
   the pass is required before trusting the device.
4. Optional: expose per-key calibration numbers in `/api/status` JSON (today
   only the calibration poll returns `raw_counts`).
5. Optional: make the audit log a ring buffer readable over HTTP
   (`/api/audit`) instead of stderr only.

---

## 7. Constraints and gotchas (learned the hard way)

- **`GET_MULTI_MAGNETISM` has no command echo.** Only the *length* is checked,
  so a foreign/zeroed 64-byte report looks like a valid page. Anything that
  interprets those pages must validate the decoded values (see
  `valid_snaptap_partner`), or it will invent settings.
- **Reads right after a magnetism write are fiction** for ~2 s. Never write back
  a value that was just read inside that window.
- **Stock v309 has no handler** for `0x1F/0x9F/0x20/0xA0/0x21/0xA1/0x22/0xA2/0xA3`;
  those are patch-only, which is how a stored priority mask proves a
  driver/UI/CLI writer.
- **Single-key testing only** (`AGENTS.md` §4): no global RT/deadzone/polling
  changes, no multi-key holds until each key is verified in isolation.
- **Do not read `/dev/hidraw*` directly** — it locks the device handle.
- Running `monsgeek-web.exe serve` locks `target/release/monsgeek-web.exe`;
  `Stop-Process monsgeek-web` before rebuilding.
- `make` is not on PATH → use `mingw32-make`. The repo pins Rust 1.97 (MSVC
  fails) → build with
  `rustup run stable-x86_64-pc-windows-gnullvm cargo build --release -p monsgeek-web`.
  That rustup invocation prints to stderr and reports exit code 1 in PowerShell
  even when it prints `Finished release profile` — check for `error[` instead.
- No `git` CLI on this machine: treat the working tree as the source of truth.
- Server used for testing: `.\target\release\monsgeek-web.exe serve --port 19309 --no-open`
  (stderr carries the `[write]` audit lines).

---

## 8. File map

Firmware / patch:

- `firmwares/2304-v309/patch/handlers.c` — RT hooks, priority `0x21`/`0xA1`,
  cal latch (`CAL_PROGRESS_TABLE 0x200020D8`, `CAL_MAX_ACTIVE_ADDR 0x20002919`,
  `CAL_KEY_COUNT 84`), capability bits.
- `firmwares/2304-v309/patch/hooks.py` — hook table, binary patches, section
  size validation, splice into the image.
- `firmwares/2304-v309/patch/patch.ld`, `Makefile` — `.cold_adc`, `.dead_exit`,
  `.dead2` sections and the Windows build.
- `firmwares/2304-v309/fw_at32_patched.bin` - built and flashed (caps 0x0E80).

Driver / UI:

- `iot_driver_linux/monsgeek-transport/src/protocol.rs` — `GET_CAL_LATCH`.
- `iot_driver_linux/monsgeek-keyboard/src/lib.rs` — latch read, capability
  gate, public `get_magnetism`.
- `iot_driver_linux/monsgeek-web/src/board.rs` — snapshot/SnapTap validation,
  priority encode/decode, calibration polling, per-key apply.
- `iot_driver_linux/monsgeek-web/src/server.rs` — routes + `audit()`.
- `iot_driver_linux/monsgeek-web/src/main.rs` — `mag-raw`, `priority`,
  `calibrate --raw`.
- `iot_driver_linux/monsgeek-web/src/ui.html` — palette, toolbar, selection,
  calibration card, optimistic apply.

Docs touched:

- `docs/FUN60_PRO.md` — §5 (`0xFE` progress-table semantics, `0xA3` latch),
  §7.1/7.2 (phantom SnapTap, real priority state + audit log), §8 status table.
- `docs/RAPID_TRIGGER_DEADZONE.md` — extended hook table (`0x21`/`0xA1`,
  `0x1E`/`0xA3`), section budget, change record rows for latch/UI.
- `docs/FIRMWARE_PATCH.md` — capability bits 10/11, current FUN60 Pro mask,
  pointer to the 2304 patch tree.
- `docs/HANDOFF_ANTIGRAVITY.md` — this file.
