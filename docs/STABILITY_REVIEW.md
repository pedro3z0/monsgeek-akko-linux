# Stability, parity and performance review

Working notes from a deep pass over the docs and the Rust/web codebase. Each
entry is either **fixed** (with the evidence that it is fixed) or **open**
(with what would settle it). Line numbers drift; the surrounding text is the
handle.

## 1. Verified fixes

| # | Area | Problem | Fix |
|---|---|---|---|
| 1 | `monsgeek-web/src/ui.html` | `ensureHidUsages` was declared twice. The later declaration wins in JS, and it returned `undefined` on a cache hit; the DKS/Mod-Tap editor iterates the return value, so its output dropdowns threw and stayed empty. | One loader that always returns the `Map` and only fills the Layers dropdown when it is empty. `node scripts/check-web-ui.js` reports `script syntax: OK`, `duplicate functions: none`. |
| 2 | `monsgeek-web/src/board.rs` | `apply_options` clamped RT stability to `3`, but the firmware accepts `0..=5` (`RT_STABILITY_MAX`) and the CLI/docs advertise up to 125 ms. Levels 4-5 were silently ignored. | Clamp to `RT_STABILITY_MAX`. |
| 3 | `monsgeek-web/src/board.rs` | `priority_mask_helpers_cover_wasd_and_five_key_list` asserted that mode 4 decodes as a key list. The firmware (`handlers.c::apply_priority_state`) only treats mode 3 as a list; every other non-zero mode is a 64-bit mask (unknown mask modes are canonicalised to `0xFF` on read). The test was failing. | Test now pins the firmware semantics (mode 3 = list, mode 4 = mask). `cargo test -p monsgeek-web` → 18 passed. |
| 4 | `monsgeek-transport/src/discovery.rs` | `usb_bus_location` returned the *first* USB port component and rejected port names containing `.`. Behind a hub (`1-2/1-2.3/...`) it returned the hub port `1-2` for every child, so two keyboards on different sub-ports looked like the same device and could be paired with each other's input interface. | Pure `usb_port_segment()` keeps the deepest port (`1-2.3`) and is unit-tested for root, hub, and two-child cases. `cargo test -p monsgeek-transport` → 65 passed. |
| 5 | `monsgeek-web/src/board.rs` | Restoring a layer wrote every key with `commit = true`, i.e. one flash-dirty commit + settle per key, and then trusted a single read that the docs say can be one command stale. | Batch writes commit once on the last entry, then poll the read-back (bounded) until the restored entries appear. |
| 6 | `monsgeek-web/src/ui.html` | Re-previewing an imported image did not clear the previous preview, so a pixel that became transparent kept its old color. | Each preview restarts from `keyColorsBeforePreview`. |
| 7 | `monsgeek-web/src/ui.html` | A queued reconcile refresh was dropped whenever another refresh was in flight. | `refresh()` remembers the pending request and runs it when the current one finishes. |
| 8 | `monsgeek-web/src/ui.html` | RT flavour dropdown had only modes 0/1 (and labelled 1 as "relative"). Mode 2 could not be selected and mode 1 was mislabelled; the firmware supports 0/1/2. | All three options, with 1 = continuous CRT and 2 = relative. |
| 9 | `monsgeek-web/src/ui.html` | LED mode dropdown listed 10 of the 26 modes, and mode 25 was offered although `apply_led_settings` rejected it. | Full 0-25 list; mode 25 (live per-key frame) is handled explicitly in `apply_led_settings`. |
| 10 | `monsgeek-web/src/*` | Precision was hardcoded as `/100` in calibration/drift/depth displays, so every non-0.01 mm board was misreported. | `StatusSnapshot.precision_factor` is sent to the UI; CLI and UI use the board precision. |
| 11 | `monsgeek-web/src/main.rs` | The `set-key` CLI accepted bottom deadzone but not top deadzone, although `apply_key_settings` supports it. | `--top-deadzone` added (and covered by the CLI parse test); `triggers` prints it too. |
| 12 | `monsgeek-transport/src/hid_wired.rs` | `read_report` sliced `resp[1..]` unconditionally; a zero-length feature reply panicked. The dongle transport already guarded this. | Same guard as the dongle path. |
| 13 | `monsgeek-web/src/server.rs` | `/api/layers` used `?` on `std::io::Error` inside the request match, aborting the connection with no HTTP reply for an out-of-range profile/layer; `fn` was truncated with `as u8` (256 became Windows). | The arm validates all three as `u8` and returns a normal JSON 400 on bad input. |
| 14 | `monsgeek-web` server/UI | Sleep timeouts and debounce were supported by the driver but not exposed in the web UI. | `/api/sleep`, `/api/debounce` and a "Power & Input Timing" card. |
| 15 | `driver_extract/extract-devices.js`, `data/devices.json` | The vendor's per-model fields (`travelSetting`, `sleep24`/`sleepBT`, `knobKeyCodes`, `supportedSwitchTypes`, `screen`, `membranceSwitchKeyHidCodeSet`) were parsed but dropped by `normalizeDevice`/merge. | Both keep the fields. A merge with the committed database gives 1075 devices (4 new), 0 removed/changed existing fields, 422 devices with new fields. |
| 16 | `monsgeek-keyboard/src/lib.rs` + all frontends | `max_travel_mm()` assumed 4.0 mm for everything except dev_id 2304, although the vendor database records real travel for 87 devices. | `KeyboardInterface::set_max_travel_mm()`; `iot_driver` (CLI + TUI) and `monsgeek-web` feed it from `travelSetting.travel.max`. |
| 17 | `monsgeek-web` server/UI | The web UI had no macro editor although the driver can write text macros and assign them to keys. | `/api/macro` GET/POST and a Macro editor in Advanced Key Features: text quick path, explicit frame list (add/copy/delete, per-frame key/down-up/delay, loop count), combo-key insertion and JSON export/import. |
| 18 | `monsgeek-keyboard`, `monsgeek-web` | Axis Type was unavailable even though `0xFC` exists in the protocol and the switch enum is in the vendor bundle. The official app reads 2 pages and writes the paged form. | `SWITCH_TYPES` global enum + `get_axis_types`/`set_axis_types`/`set_axis_type_key`; per-key Axis Type selector in the web UI (global indices), plus `--axis-type` on `set-key`. |
| 19 | `monsgeek-web/src/ui.html` | Per-key RGB could only be painted as one picture; there was no frame list to build a multi-frame light effect. | Light Frames editor: up to 16 frames, add/copy/delete/clear, load the stored picture, on-screen playback at 1-30 fps, one-shot write per frame, plus named presets stored locally, JSON export/import for sharing and a built-in effect library (Static White, Wave, Breathing Blue, Rainbow, Fire). Device looping is deliberately not offered because each frame is a userpic flash write. Per-key write/read/restore was verified on the FUN60 (key #1 `#000000 -> #123456 -> #000000`). |
| 20 | `monsgeek-web` Layers editor | The Fn table could only be written as a single HID usage, so special Fn actions (hold/toggle/lock, OS mode, NKRO/knob mode) were unreachable. | `/api/layers` accepts a full 4-byte `raw` config and the Fn view has an Fn-action picker (14 presets, `[10, sub, b2, b3]`). Tests pin uniqueness/type and the request shape. |
| 21 | `monsgeek-keyboard`, `monsgeek-web` | The screen/TFT commands existed only as protocol numbers: no capability detection, framing or editor. | `screen` module with the vendor page/header encoding and pre-write handshake; device `screen` metadata is exposed in `/api/status`; the web UI has an image editor with preview, a multi-frame animation list (add/copy/delete, per-frame delay), single/all-frame writes in order, clock sync, language switch and an OLED-version read (`/api/screen`). Tests cover page numbering, chunk length, RGB565/24-bit command choice and pixel order, frame sequencing/page budgets, the handshake request layout, clock field offsets and metadata parsing; the editor also has pen/eraser drawing with color and brush size and a built-in screen-effect library (Color Bars, Gradient Sweep, Checkerboard, Plasma). |
| 22 | `monsgeek-web` Layers editor | The four onboard keymatrix layers and the two Fn tables could only be edited key by key; there was no way to copy or swap a whole view. | `/api/layers/copy` and `/api/layers/copy-fn` + Copy/Swap controls. Keymatrix copy uses the vendor's 9-page `SET_KEYMATRIX` bulk form; Fn uses the 10-page `SET_FN` form (pages 0-8 data, page 9 empty commit). Tests pin the paged headers/commit pages and request parsing. |
| 23 | `monsgeek-keyboard`, `monsgeek-web` | Comfort / Sensitive / Gaming magnetic response presets were not exposed, although the vendor implements them as a global setting on `0x1D`/`0x9D`. | `MagnetismMode` enum, `get/set_magnetism_mode`, `/api/magnetism-mode` and a Settings selector. Tests pin the enum round-trip and the `0x1D` payload. |
| 24 | `monsgeek-web` Advanced Key Features | Rapid Fire (`[11,0,0,0]`) and Disable Key (`[0,0,0,0]`) had no one-click editor, although the vendor's special-function table defines both. | Added as advanced modes that write the raw keymatrix config (`/api/layers`); Disable Key asks for confirmation. The UI's mapping is exercised by `scripts/check-web-ui.js`. |
| 25 | `monsgeek-web` backup/restore | The layer backup covered the six keymatrix views and trigger settings, but not Axis Type, macros or light frames, and had no schema. | `/api/axis-types` and `/api/macros` (GET/POST), raw macro writes, and a versioned `monsgeek-profile` JSON schema (v2) that round-trips layers, triggers, Axis Type, macros and light frames. Legacy schema-less backups still load; foreign/newer schemas are rejected. `parseProfileBackup`/`buildProfileBackup` are tested for round-trip, legacy accept and rejection. |
| 26 | `monsgeek-keyboard` | `start_magnetism_report` / `stop_magnetism_report` changed the refcount and sent enable/disable without serialization, so a concurrent start could leave the stream enabled after the last stop. | The refcount change and report are under one mutex. Test: two starts + one stop keeps it enabled, the last stop disables it, and an extra stop does not underflow. |
| 27 | `driver_extract`, `data/devices.json`, `monsgeek-web` | Device `lightLayout` references were only recorded as a boolean, so the UI offered every LED effect to every model. | The extractor resolves each minified alias to its layout object and maps its `Light*` types through the vendor effect enum. 497 devices now carry `lightEffects` (25 distinct modes). The web UI disables unsupported LED modes and lists the supported ones. |
| 28 | `scripts/hardware_smoke.py` | The hardware-only writes had no repeatable check. | Starts `monsgeek-web serve` and exercises battery (read-only), the master LED switch (`0x05`/`0x85`), dazzle polarity, effect option, `KBOPTION` Fn layer/OS mode, a single-key layer raw write, a full layer copy/restore, a per-key RGB write/restore, a macro kind/slot write+restore, Axis Type (`0xFC`, change one key + read back + restore), magnetic mode (`0x1D`/`0x9D`), and a screen frame when the model has a screen. Every write is restored in a `finally` (Turbo is restored globally at the end). `--read-only` dumps state without writing; no device exits cleanly as a skip. On a FUN60 Pro all round-trips passed except magnetic read-back, which reported `0` regardless of the write. |
| 29 | `monsgeek-web` CLI/UI | A stubbed `GET 0x9D` looked like a real “Comfort” value, and there was no way to inspect a raw vendor reply. | Added a `raw <cmd> [--data ...]` diagnostic, a model read-back capability flag (`readback:false` for the FUN60), and a UI note that the selector is write-only there. The Apply path re-reads and warns instead of echoing success. Raw `0x9D` is an echo with a zero payload. |
| 30 | `monsgeek-web` Advanced Key Features | Only a handful of vendor special functions were reachable. | Added a “Special Function” library with 53 confirmed entries from the vendor `specialBasicFnc`/`mouseKeyTable` tables: media, volume, browser, profile next/cycle/specific, LED, mouse buttons/wheel/movement, DPI, mic toggle, program launch, recoil control, gun switch, and system power/sleep/wake/lock. Each shows its raw config; the UI check validates uniqueness, byte ranges and 8 config-type families. |
| 31 | `monsgeek-web` LED effect list | Per-device effects were labelled by stripping the `Light` prefix (`LightPressAction` → “PressAction”). | Added the vendor i18n display-name table (`Shadow`, `Flowing Light`, `Custom`, …); unknown types still fall back to the stripped name. Tested for lookup, fallback and duplicate type keys. |
| 32 | `driver_extract`, `monsgeek-web` | Effect capability metadata (max speed, RGB, dazzle, options) was dropped, so speed/color/rainbow were always enabled. | `lightEffects` entries now carry `maxValue`, `maxSpeed`, `options`, `rgb` and `dazzle` (497 devices). The UI gates speed/color/rainbow per selected mode and shows effect options; `ledControlState` is tested. |
| 33 | `monsgeek-keyboard`, `monsgeek-web` | The master LED switch was not exposed and its write polarity was unconfirmed. | `get_led_on`/`set_led_on` (inverted wire value), `/api/led-power`, Settings toggle, and a mock test. Hardware on the FUN60: on → off → on read back and restored. |
| 34 | `monsgeek-keyboard`, `monsgeek-web` | Side lighting existed only in the driver API; the web UI had no controls. | `/api/sideled` GET/POST and a Settings row shown for the 246 models with `hasSideLight` (mode, brightness, speed, color). A mock test pins the vendor layout and confirms side speed is not inverted. |
| 35 | `monsgeek-transport`, `monsgeek-web` | `DAZZLE_ON`/`DAZZLE_OFF` were swapped (7/8), so the web UI's rainbow toggle was inverted. | The vendor's `setLightSetting` uses `DAZZLE = 8`, `NORMAL = 7`; the constants are swapped back and pinned by a test. Hardware on the FUN60: writing option 7 read back 7, then 8 read back 8, and the original 8 was restored. |
| 36 | `monsgeek-web` Settings/CLI | `KBOPTION` carries OS mode and Fn layer, but only anti-mistouch, RT stability and WASD swap were exposed. | Added `--os-mode`/`--fn-layer` to the CLI and selectors to Settings (also included in profile backup restore). Hardware on the FUN60: OS mode 0↔1 and Fn layer 1↔0 were written, read back, and restored. |
| 37 | `monsgeek-keyboard`, `monsgeek-web` | Auto OS detection (`0x17`/`0x97`) was not exposed. | `get/set_auto_os`, `/api/auto-os`, a Settings toggle, backup inclusion and a mock test. Hardware on the FUN60: `SET 0x17` echoed 1 and 0, but `GET 0x97` stayed 0, so its read-back is stubbed/unconfirmed; the UI now warns instead of pretending. |
| 38 | `monsgeek-transport`, `monsgeek-web` | The LED option high nibble (effect option, e.g. wave direction) was dropped on write. | `SetLedParams` carries `effect_option`; `LedParams` round-trips the raw high nibble; the web UI fills an option select from per-device metadata and sends it. Hardware on the FUN60: mode 4 with option `0x18` read back, then the original mode 15 / option `0x08` was restored. |
| 39 | `driver_extract`, `monsgeek-web` | Side-light effect lists were not extracted; the side mode selector just reused the main strip's modes. | The extractor resolves `sideLightLayout` aliases too: 130 devices now carry `sideLightEffects`, and the side selector uses the model's own list with the main-strip list as fallback. |
| 40 | `monsgeek-web` macro editor | A macro was always assigned with kind 0 (repeat), so toggle and hold-to-repeat playback were unreachable. | The editor exposes repeat/toggle/hold, the board validates 0-2 and passes it to `assign_macro_to_key`, and export/import carries it. A mock test pins the keymatrix bytes `[9, kind, slot, 0]`. Hardware on the FUN60: kind 1 was written to key #83, read back, and both the key config and macro slot 0 were restored. |
| 41 | `monsgeek-web` | The effect-option select could not show the device's stored option: `LedSnapshot` dropped the option high nibble. | `LedSnapshot` now carries `option` in `/api/status` and write responses, and the UI selects the stored value. `hardware_smoke.py` writes an effect option, reads it back from the status API, and restores the original mode/option; the final raw `0x87` confirmed the restore. |
| 42 | `monsgeek-keyboard`, `monsgeek-web` | Side light was driven with the main strip's `LedMode` ids, but the vendor side strip uses its own compact 0-6 enum; option/dazzle were not exposed. | `SideLedMode` enum + raw get/set, `SideLedSnapshot` with option/rainbow, and a UI that lists the side enum and edits both nibbles. Mock test pins Snake = 5 (not the main strip's 7) with option `0x28`. |
| 43 | `monsgeek-keyboard`, `monsgeek-web` | Every status snapshot re-read the firmware version and patch identity just to decide whether the top deadzone is safe: two HID round trips per poll. | `get_all_triggers_with_top_support(bool)` lets the web layer reuse its cached identity. Measured `/api/status` median on the FUN60: **599.9 ms → 565.0 ms** (9 samples each). |
| 44 | `monsgeek-web` | Battery status existed in the driver API but not the web UI or the `monsgeek-web` CLI. | Added `GET /api/battery`, a header battery pill (30 s poll) and a `battery` CLI command. On the wired FUN60 it reports `100% online`; wireless uses the existing dongle/BLE path. |
| 45 | `monsgeek-keyboard`, `monsgeek-web` | Writing a per-key animation to the keyboard (`SET_USERGIF 0x12`) was not implemented. | Added the vendor page encoder (126 RGB positions, 7 pages, short last page), `write_user_gif_frame`, `/api/usergif` and a confirmed “Write Animation” action in the light editor. Tests pin the header, page count, short last page and black padding. Not hardware-tested: the stored animation cannot be read back or restored. |
| 46 | `monsgeek-web` | The screen clock/language buttons were always shown, even when the model metadata says the screen does not support them. | `ScreenSnapshot` carries `canSetClock`, `canSwitchLanguage` and `canSyncSystemInfo` from the vendor `date`/`canSwitchLanguage`/`canSyncSystemInfo` fields, and the UI hides unsupported controls. The metadata test covers explicit and absent values. |
| 47 | `monsgeek-keyboard`, `monsgeek-web` | The OLED system-info display (disk/memory/CPU/network) was not editable. | `encode_oled_sysinfo` writes the 14 vendor payload bytes after the checksum slot, `set_oled_sysinfo` sends `0x22`, and `/api/screen/sysinfo` backs a UI form gated by `canSyncSystemInfo`. The encoder test pins every field offset. Hardware is not tested (FUN60 has no screen). |
| 48 | `monsgeek-web` | Keymatrix/Fn reads returned 128 slots, but the firmware only addresses 126; restoring a full backup failed at key 126 with HTTP 400. | `read_layer` truncates to 126, restore filters legacy 128-entry backups, `write_layer_raw` rejects out-of-range keys, and `copy_layer` uses the vendor's 9-page bulk `SET_KEYMATRIX`. Hardware: a full restore returned OK, and layer 1→3 copy + layer 3 restore both passed. |
| 49 | `monsgeek-transport` | `probe_devices` preferred Bluetooth before wired (and `open_preferred` inherited it), adding latency when several interfaces responded. | `transport_rank` orders Wired > Dongle > Bluetooth, matching `monsgeek-web`'s own connect preference; a test pins the order. |
| 50 | `monsgeek-keyboard` | Raw macro restore wrote a short final page, leaving the previous macro's tail bytes in flash. | `set_macro_raw` pads every page to 56 bytes like the vendor writer; the test asserts the final page is full and zero-filled. A hardware probe also confirmed the GET_MACRO stride bug on the FUN60. |
| 51 | `driver_extract`, `monsgeek-web` | `specialSwitchDisplayName` was dropped, so the Axis Type selector showed raw switch names. | Extracted it (52 devices) and applied it in `switch_type_options`; the FUN60 PRO now shows `0=炫光` instead of `0=高特`. The test pins the override and that unknown switch names are dropped. |
| 52 | `monsgeek-web` | `write_layer_raw` returned the last mismatched read as success after 8 attempts. | It now returns an explicit error with the expected and device bytes. The hardware layer raw write/read/restore still passes. |
| 53 | `monsgeek-web` | The RT stability select offered only levels 0-3 with unverified millimetre labels, although the firmware accepts 0-5. | All six levels are generated from `rtStabilityOptions()` with generic 25 ms/level labels; `check-web-ui.js` validates the values and unique labels. |
| 54 | `monsgeek-web` | The GET_MACRO stride bug was confirmed on hardware, but the backup still read unreliable slots with no opt-in workaround. | Added `macro_read_index` and `?stride=half` (even stored slots via half index, odd slots reported unreadable) plus a backup checkbox. Test pins the mapping; on the FUN60 workaround slot 2 matched raw GET slot 1 and odd slots were reported unreadable. |
| 55 | `monsgeek-transport`, `monsgeek-web` | Brightness options above an effect's `maxValue` stayed selectable, and `LightScreenColor` kept a stale option byte. | The UI caps brightness per effect metadata, and `SetLedParams` forces option 0 for ScreenSync, matching the vendor. Tests pin the option byte and the capability helper. |
| 56 | `monsgeek-web` | The web UI always used one implicitly chosen interface, while the official app lists devices. | Added `/api/devices`, `/api/select-device`, a header device selector, and a `WebState` that keeps the chosen path across reconnects. `choose_device` is tested for explicit-path and wired preference; on hardware it listed the FUN60 and selecting it reconnected successfully. |
| 57 | `monsgeek-web` side light | Side controls ignored the model's side-effect capabilities, and the whole stored option byte was sent back as the option nibble. | `side_led_modes` joins the compact side enum with `sideLightEffects` (speed/RGB/dazzle/options/max brightness), the UI gates controls and splits the option high nibble from dazzle, and a test pins the join. |
| 58 | firmware ADC filter | `scripts/adc_filter_sim.py` modelled an older diff-based filter, so tuning decisions were not measurable against the shipped code. | Moved the filter math into `adc_filter_core.h` (used by both `handlers.c` and a host C harness), rewrote the Python model to mirror it, and added `check_adc_model.py` (80 configurations: 20 random streams × 4 top-deadzones, 200,000 samples, C and Python identical) plus multi-speed/multi-seed `--check`. Measured 0.80 mm crossing spread across 12–200-sample press ramps **53 → 27 counts** with the newest-two-sample fast tier, worst chatter unchanged and jitter **0.93 → 0.89**. The patch builds (`.text` 3804/4352) but is not flashed. |
| 59 | firmware stuck-key watchdog | The documented 0.10/0.20 mm depth-source case had no model, so it was unclear whether a longer debounce fixes it. | `scripts/watchdog_sim.py` showed debounce alone cannot: even 1024 scans releases a steady 0.15 mm hold. The decision logic moved into `watchdog_core.h` (shared with a host C harness); `check_watchdog_model.py` matches C and Python on 20,820 events across 20 random scenarios, including a drifting rest baseline. `handlers.c` learns a per-key rest baseline (one column per scan, EMA) and skips the forced release while raw > `baseline + 20`; an unlearned baseline keeps the old behaviour. Hardware `raw-scan` shows rest means span 2078–2239 (σ≈51), so a fixed threshold cannot work. The patch was flashed; after the baseline fix the owner reported that duplicate typing stopped. |
| 60 | firmware RT band/state machine | `std_rt_hysteresis` and the bounded-RT transitions were local C with no independent check. | Moved both to `rt_core.h`, shared by `handlers.c` and host harnesses. `check_rt_model.py` compares C and Python on 10,420 band edge cases and 60,600 state-machine samples over 200 random sequences, asserting the clamp invariants and that ARMs only happen at/after actuation. Patch rebuilt, spliced and hook-validated; not flashed. |
| 61 | firmware priority scheduler | The column-selection logic was local C, and the documented no-back-to-back guard only covered the priority branch. A shared C/Python model showed the background sequence can scan the same column twice after a priority pass. | Moved scheduling and canonicalisation to `prio_core.h`, fixed by skipping `col_done` in the background branch, and added `check_prio_model.py`: rate analysis shows the per-column boost falls from **6.50x** (1 column) to **1.48x** (13) but never drops below background, and mode-3 packing/presets/dedupe match on 2,004 cases. Patch rebuilt, spliced and hook-validated (`.text` 4090/4352); not flashed. |
| 62 | firmware calibration latch | The peak-hold sampler was local C with no independent check, and whether it should zero the stock progress table is unresolved. | Moved the sampler and GET page fill to `cal_latch_core.h`, shared with a host harness; `check_cal_model.py` matches C and Python on 20 sequences / 10,000 events, asserts the peaks equal per-position maxima, and checks all four 32-entry GET pages (zero past the table). The stock-table write is kept but explicitly flagged as an open question. Patch rebuilt, spliced and validated (`.text` 3418/4352); not flashed. |
| 63 | firmware benchmark clock | The DWT conversion assumed 216 MHz while other docs said 144 MHz. | Measured independently using the existing bench command: 7,374 average cycles × 146,703 samples over a host-timed 5 s window = **216.36 MHz**, ruling out 144 MHz (the small excess is USB command overhead). `ASSUMED_CLOCK_HZ` stays 216 and `--clock-mhz` remains available for comparison. |
| 64 | firmware top-deadzone table | The `0x65`/`0xE5` sub-`0xFB` table update and GET paging were local C with no independent check. | Moved to `topdz_core.h`, shared with a host harness; `check_topdz_model.py` matches C and Python on 3,000 random per-key/paged SETs and GETs, including out-of-range pages. Patch rebuilt, spliced and validated (`.text` 4194/4352); not flashed. |
| 65 | firmware SnapTap decision | The partner/latch logic was local C with no independent check, and the patch had only 10 bytes of `.text` headroom. | Moved the decision to `snaptap_core.h`, shared with a host harness; `check_snaptap_model.py` matches C and Python on 20,000 random states and asserts the partner/latch invariants. Cold config/priority init code moved to `.text2`, restoring headroom: Flash **3418/4352 (78%)**. Patch rebuilt, spliced and validated; not flashed. |
| 66 | firmware config NVS | The append-only config log accepted a torn record (power loss) as valid, and the append pointer could overwrite a torn record's erased word, corrupting the priority mask. | Moved parse/slot logic to `cfg_nvs_core.h`, shared with a host harness. Parse now ignores records with erased trailing words; `next_slot` detects a torn record and forces an erase. `check_cfg_nvs_model.py` matches C and Python on 603 logs. The cold config writer moved to `.text2` (Cold **70/388**, Text2 2190/32768). Patch rebuilt, spliced and validated; not flashed. |
| 67 | firmware matrix scan | The row-gate bounds/disabled/priority checks and the ring-counter advance were local C with no independent check. | Moved both to `scan_core.h`, shared with a host harness; `check_scan_model.py` matches C and Python on 5,000 random operations and asserts bounds, disabled/priority skips, and that row 0 never advances. Patch rebuilt, spliced and validated (`.text` 3434/4352); not flashed. |
| 68 | firmware WS2812 dim | The quarter-brightness transform had two logic flaws: the floor was applied whenever the low two bits were zero (16 → 5 instead of 4), and it set bit 1, making the dimmest levels non-monotonic. | Moved to `led_dim_core.h`, shared with a host harness, and fixed the floor to apply only when the shifted value is fully dark, at bit 0. `check_led_dim_model.py` matches the reference for all 256 channel values and 200 random buffers; dimming is monotonic. Patch rebuilt, spliced and validated (`.text` 3422/4352); not flashed. |
| 69 | firmware raw ADC copy | The newest-first ring walk was local C with no independent check; inlining it would have bloated the hot vendor path. | Moved the ordering to `raw_adc_core.h` with a thin noinline cold wrapper, shared with a host harness; `check_raw_adc_model.py` matches C and Python on 400 rings across every ring index and asserts newest-first plus full-ring coverage. Patch rebuilt, spliced and validated (`.text` 3422/4352); not flashed. |
| 70 | firmware Turbo LED latch | The latch state machine and USB wake relatch edge were local C with no independent check. | Moved both to `turbo_core.h`, shared with a host harness; `check_turbo_model.py` matches C and Python on 4,000 operations and asserts the apply values, blank-frame budget, no latch underflow, skip/freeze behavior and the 0→1 USB relatch edge. `handle_led_memset` moved to `.text2` when the refactor overflowed `.dead_exit`: Flash **3394/4352**, Text2 2598/32768. Patch rebuilt, spliced and validated; not flashed. |
| 71 | firmware GET_PATCH_INFO | The capability payload was built inline, and every host feature gates on it. | Moved to `patch_info_core.h`, shared with a host harness; `check_patch_info_model.py` matches C and Python on 524 cases and asserts the magic, version, capability round-trip and `MONSMOD` name. Patch rebuilt, spliced and validated (`.text` 3394/4352); not flashed. |
| 72 | firmware benchmark accumulator | `last_start == 0` was used as the "not started" sentinel, so one interval was dropped whenever the free-running counter wrapped through exactly 0; the accumulator was also inline, untested C. | Moved to `bench_core.h` with an explicit `started` flag, shared with a host harness; `check_bench_model.py` matches C and Python on 3,000 operations including wrap and an exact-zero counter. Patch rebuilt, spliced and validated (`.text` 3410/4352); not flashed. |
| 73 | `scripts/check_firmware_models.py` | The firmware model checks had to be run one at a time. | Auto-discovers and runs every `check_*_model.py`, prints one summary line each, and fails on any regression. |
| 74 | firmware entry column shift | The bit-bang sequence is hardware I/O, with no check that it actually selects the intended column. | Extracted to `entry_shift_core.h` with macro-overridable writes; a host harness replays them as PA4=data / PA5=clock / PA6=latch and confirms all 14 columns produce a one-hot shift value and a latch pulse. `check_entry_shift_model.py` runs it as part of the aggregate checks (15 total). Patch rebuilt, spliced and validated (`.text` 3394/4352); not flashed. |
| 75 | `monsgeek-web` UI layout | Empty Advanced editors looked like broken dropdowns, depth and press cards were split across tabs, Light Frames crowded the trigger page, unsupported LED modes stayed visible, and the 1220 px centred column wasted window space. | Advanced editors now hide until exactly one key is selected; press counts/log moved next to live depth on Diagnostics; Light Frames has its own Lighting tab; unsupported LED modes are hidden (the current mode is always kept); the Fn summary names known actions; the main layout is full-width and denser. |
| 76 | `monsgeek-transport` | Every wired query slept the full 10 ms settle window before a single read, although most commands answer sooner. | Poll for the matching frame inside the window (1 ms steps; stale frames fail the echo check and are skipped). Measured `/api/status` median on the FUN60: **565.0 ms → 249.2 ms** (9 samples); the hardware smoke suite passes and now asserts a wired status median below 500 ms. |
| 77 | `monsgeek-transport` | There was no per-command latency breakdown to guide further work. | Added opt-in `MONSGEEK_QUERY_TRACE` logging. `/api/status` on the FUN60: 24 `GET_MULTI_MAGNETISM` pages = 190.5 ms of 245.6 ms (78%), the other 8 queries = 63 ms, all ~7.94 ms each. That turnaround is device-side, not host sleep (removed in row 76); reducing page count through caching or lazy tables is the next lever. |
| 78 | `monsgeek-web` | `/api/status` re-read host-written tables and host-only scalars every call (deadzones, RT sensitivity, Axis Type, Turbo, RT flavour, Priority) and read SnapTap binds even when no key uses SnapTap. | Cached those tables/scalars in `BoardContext`, invalidated by the corresponding writes, and made the SnapTap read conditional. Profile after: **249.2 → 94.6 ms** (12 HID commands: 8 magnetism pages + 4 scalars); hardware smoke measures **97.0 ms**, and deadzone/RT and Turbo/RT-flavour write/read/restore round-trips pass. |
| 79 | firmware model checks | The remaining vendor-command index bounds were not explicitly pushed to their extremes. | Added extreme cases to the calibration page (255), top-deadzone page/index (255/31), priority payloads (all-ones), row gate (255/255) and raw ADC ring index (255); all pass. One test bug (an unmasked ring index) was fixed. Aggregate: 15 checks pass. |
| 80 | `docs/BRAND_FEATURES.md` | Cross-brand feature research lived only in scattered notes. | Added a Wooting/ASUS/Akko/MonsGeek matrix with our status and ranked candidates: web audio-reactive lighting, macro recording/mouse actions, Wooting export, onboard macro recording, screen menu. |
| 81 | `monsgeek-web` | Audio-reactive lighting existed only in the CLI/TUI. | Added `/api/music-mode` and `/api/audio-viz`, plus a Lighting-tab microphone visualizer (16 log-spaced bands, sensitivity, smoothing, on-screen meters). The driver method handles the USB full-byte and wireless nibble layouts; a mock test pins the USB payload. Hardware smoke set music mode 22, sent a band frame, and restored the LED state. |
| 82 | `monsgeek-web` macro editor | Only keyboard usages were offered, although the vendor encoder also emits mouse-button events. | Mined `MacroUtils.macroEventToByte`: mouse buttons reuse `mouseKeyTable[button][2]` (`0xF0`–`0xF4`, `0xF5` wheel) with the normal `[keycode, flags/delay]` shape. Added them to the macro frame picker, documented the encoding in `PROTOCOL.md`, and added Rust round-trip + UI merge tests. Hardware smoke writes a macro containing `0xF0` and reads it back. |
| 83 | `monsgeek-web` macro editor | Frames had to be added by hand; there was no way to capture a macro from the keyboard. | Added Record/Stop capture of keydown/keyup with timestamps, a `KeyboardEvent.code` → HID usage map, and a pure timestamp → frame converter (delays clamped to u16). The recording feeds the existing write/assign path. UI tests cover the usage map, delay conversion and clamping. |
| 84 | `monsgeek-web` Wooting card | Profiles could be imported but not exported. | `/api/export/wooting` builds Wooting-shaped JSON (60HE positions, remap layer 0, custom actuations, analog RT fields, and `akc` entries for SOCD, Mod-Tap and Toggle) from a live snapshot plus base/layer-1; the UI downloads it. DKS is not exported yet. The inverse keycode mapping and JSON shape are unit-tested; on the FUN60 it produced 60 remap + 60 actuation entries and valid JSON. |
| 85 | firmware + `monsgeek-web` macro editor | On-device macro recording was the last cross-brand backlog item. | Added `record_core.h` (DWT-timed matrix edge capture, 4-byte events, 128-event buffer), a patch-only `0xEB` control/read command, host `record_control`/`record_read_page`, `/api/record` + `/api/record/events`, and Record-on-Device/Import controls in the macro editor. `check_record_model.py` matches C and Python on 4,000 operations. Patch rebuilt, spliced and validated (Flash **3702/4352**, SRAM 1795/4096); not flashed, so the device path is unverified on hardware. |
| 86 | firmware Priority Scan | It was unclear whether Priority Scan costs overall scan rate. | Measured on the FUN60: **28,037 Hz** with WASD priority vs **28,034 Hz** with it off (1,500 ms each), so the loop rate is unchanged; priority only redistributes column scans (model: 6.50x boost at 1 column falling to 1.48x at 13). The WASD setting was restored afterwards. |
| 87 | firmware build | `handlers.o` did not depend on the patch headers, so a header-only change silently reused a stale object (found while reverting the fast-window tier). | `handlers.o` now depends on every local `*.h`, and `clean` also removes `text2.bin`. A clean rebuild produced the expected 3,694/4,352 image. |
| 88 | firmware RT flavour persistence | The NVS stored the 2-bit flavour (0-2) but `patch_slow_init` loaded it as `rt & 1`, so a saved `2` (relative) booted as `0` (bounded) and silently changed the engine after a power cycle. | Normalisation moved to `cfg_nvs_rt_flavour` (0-2 kept, anything else bounded) and used by both the boot path and `SET_RTMODE`. `check_cfg_nvs_model.py` now checks the helper for all 256 inputs and asserts 0/1/2 survive a reload. |
| 89 | firmware ADC filter | On fast presses the trimmed mean reported 0.80 mm only when the true depth was 111 counts (slow: 83), i.e. actuation depended on press speed. | Above 60 counts of accumulated movement the two newest samples are averaged instead, guarded by requiring the newest pair to move with the accumulated direction (a lone spike never moves the accumulator, so it cannot enter). `adc_filter_sim.py --check`: crossing spread over six press speeds **53 → 27 counts**, worst chatter unchanged (114), jitter 0.93 → 0.89. C and Python are identical over 200,000 samples (`check_adc_model.py`). |
| 90 | `monsgeek-analog` C ABI | `monsgeek_analog_publish` called the full-frame `publish`, so publishing one key cleared every other held key. | It calls the per-key `update`. New test `c_abi_publish_keeps_other_held_keys` failed before the fix (`left: 0.0 right: 0.5`) and passes now. |
| 91 | `monsgeek-analog` seqlock | `publish`/`update` assumed one writer, but the device reader and the public C ABI can both write. Two writers could leave the sequence permanently odd (readers spin forever) or let a reader accept a torn frame. | Writers serialise on an `AtomicBool` with a guard that repairs an odd sequence if a writer unwinds. New stress test `concurrent_writers_never_expose_a_torn_frame`; with the lock removed it hung for over 60 s, with the lock it finishes in ~0.12 s. |
| 92 | `iot_driver` CLI/TUI RT flavour labels | The CLI printed flavour `2` as "traditional" and the TUI showed a grey `< 2 >`. | Explicit labels for 0/1/2 in both, matching the firmware's three values. |
| 93 | stock firmware GET_MACRO stride | GET_MACRO (`0x8B`) computed `macroIndex << 9` (512 bytes) while SET_MACRO and playback use 256, so reading index N returned slot 2N and odd slots were unreadable. | Located the handler in the v309 image (`0x08012050`, base `0x0802B800`) and added a validated binary patch at `0x08012064`: `lsls r0,r0,#9` (`0x0240`) -> `#8` (`0x0200`). Rebuilt image disassembles as `lsls r0, r0, #0x8`; `hooks.py patch` reports `[0x4002→0x0002]`. Not flashed. |
| 94 | firmware top deadzone | The top-deadzone Schmitt lived in the ADC filter, comparing raw ADC counts (~2000) with a value in 0.01 mm units (<=400), so it was inert. The depth-unit clamp in the RT/SnapTap hooks was a hard `d <= dz` test with no hysteresis, so +/-1 boundary noise could reset RT state. | Added `topdz_clamp_depth` to `topdz_core.h` (enter at `dz`, leave above `dz+2`, identity at `dz == 0`) and used it in both hooks; removed the dead raw-unit logic and its `dz_low`/`top_dz` parameters from `adc_filter_core.h`. `check_topdz_model.py` now also mirrors the clamp across boundary bands and 2,000 random steps (5,210 operations), checking the hysteresis invariants; all 16 firmware model checks pass. Rebuilt: Flash 3,802/4,352. Not flashed. |
| 95 | firmware watchdog rest learning | The rest baseline learned upward instantly (EMA 1/8 per visit). A light 0.15 mm hover has table depth 0, so it was absorbed as rest; a subsequent real 0.15 mm hold then looked stuck and was force-released after 8 scans. | Upward learning now needs `WD_DRIFT_SCANS` (4096) sustained samples above `baseline + WD_LEARN_MARGIN` (6); downward tracking stays immediate. Added a hover-then-hold scenario to `check_watchdog_model.py` (drift scenario lengthened so it is still adopted): 132,800 events, C and Python identical. With the old rule the model releases the hold at scan 8; with the fix it never does. Rebuilt: Flash 3,862/4,352, SRAM 1,963/4,096. Not flashed. |
| 96 | firmware top deadzone for normal keys | The depth-unit clamp only ran in the RT and SnapTap hooks, so a plain key ignored `0xFB`. | `handle_key_eval_depth` hooks the `0x0800DF18` call to the per-key dispatcher (`0x0800E560`, r0=row/r1=col/r2=depth) and clamps depth with the shared Schmitt helper before the dispatcher stores it at `0x200047B8`. Every mode reads that global (normal mode `0x0800D788`, RT `0x0800E26C`, SnapTap `0x0800F1BC`). Binary patch validated: `0x0800DF18 [BL → 0x08020000] (12f072f8)`; handler lives in `.text2`. Text2 3,030/32,768. Not flashed. |
| 97 | firmware patch image | The framework validates the *original* bytes a patch overwrites, but nothing re-checked the final image, so a stale splice or reverted patch could ship unnoticed. | Added `scripts/check_patch_image_model.py` (auto-run by the aggregate checker): it decodes `0x08012064` (stock `0x0240` = `lsls #9` → patched `0x0200` = `lsls #8`) and the Thumb-2 BL at `0x0800DF18` (stock targets `0x0800E560`). It also imports `hooks.py` and resolves **every** declared BL binary patch (9) against the `hook.elf` symbol table, so a new or moved BL patch is covered automatically. Mutation tests: restoring `0x0240`, or the stock dispatch BL, in a copy of the image each make the check exit 1. Aggregate now 17 checks, all pass. |
| 98 | `monsgeek-unbrick` (Windows DFU tool) | It builds on Windows but had never been linted; its test binary also cannot run because the embedded manifest requires administrator. | `cargo clippy --all-targets -- -D warnings` was failing on 4 lints: two `% 2` checks (`is_multiple_of`), a redundant `&` in a `format!` argument, and a manual checked-add/saturating fallback in `pages_to_erase` (now `saturating_add`, same u32::MAX result). Clippy now exits 0 and `cargo test --no-run` compiles the unit tests; executing them needs an elevated shell. |
| 99 | `monsgeek-web` UI | Tabs were text-only, a key's RGB was only a thin strip, toasts were static, there was no compact launcher, and press/focus feedback was missing. A narrow window also overflowed horizontally (834 px content in 700 px) because grid children kept their min-content width. | Icon tabs with an animated active underline, keycaps tinted by their own RGB with a contrast-chosen label ink (`keyInk`, WCAG contrast against the blended cap colour), animated success/error toasts, a `Ctrl+K` quick-action palette with fuzzy search and arrow/Enter/Esc navigation, press/focus animations and compact responsive spacing. Added `min-width: 0` to the panel/card/frame grid children so the keyboard scrolls inside its frame instead of widening the page. `check-web-ui.js` now also covers `keyInk`, `escapeHtml`, `paletteScore` and tab/palette wiring. A CDP-driven headless Edge session against the live FUN60 passed 18 checks (palette open/filter/ArrowDown/Esc/Enter, toast variants, `panelIn`/`keyPress`/toast transitions, every tab switching, no horizontal overflow at 1600 and 700 px) and captured 14 screenshots. |
| 100 | `monsgeek-web` Layers naming | Layer 0 was labelled "Base", unlike the official app's four uniform layers. Upper layers stored as all-zero (transparent) also looked like missing binds. | Renamed the selectors to Layer 0-3 (copy target too), and explained in the card that layer 0 is the base while a 0 on layers 1-3 is transparent and falls through to the layer below, so Fn and other layer-0 binds stay active. Verified from the device: layer 0 has 61 entries including `Fn` at #71 = `[10,1,0,0]`; layers 1-3 are zero after the config wipe; Fn tables are separate (35/34 entries). |
| 101 | `monsgeek-web` UI (icons, compactness, gamepad, macro preview) | Tab "icons" were Unicode glyphs, the layout stretched edge-to-edge, the gamepad summary bar and "stopped" status looked broken when idle, and the macro editor had no frame playback preview (a documented gap). | Replaced every tab/palette/toast/gamepad-direction glyph with inline SVG from one `ICONS` map (tab markup now carries `data-icon`, and the checker rejects non-ASCII tab labels and missing icon keys). Centred the page at 1180 px and tightened card/row spacing. Hid the gamepad summary bar, turned the status into a dot chip that only shows running/picking/error, and styled bound/armed controls. Added a Play/Stop frame preview that highlights the active frame and shows the current usage/delay. Verified with the CDP check: 23/23 pass, including SVG tab icons (7), hidden gamepad status and summary bar, 12 SVG directional controls, and the macro preview starting, highlighting and stopping. |
| 102 | `monsgeek-web` key/switch/settings UI | `.two-col` items stretched to the tallest column (dead space under Axis Type), the Advanced card stayed open with no key selected, the Fn summary duplicated the Layers tab on the main page, switch types were raw Chinese vendor names, and wired-only boards showed wireless sleep timers and a stub battery. | `align-items: start` on the columns; the Advanced card hides unless exactly one key is selected; the Fn summary card moved into Layers. Switch names are translated with a short explanation (`SWITCH_INFO`, checked in `check-web-ui.js`). A `WIRED_ONLY_DEV_IDS` capability hides the BT/2.4G sleep rows and battery badge on the FUN60, skips their reads/writes, and keeps debounce. Also added a macro preset library (built-ins + saved presets) and a Play/Stop frame preview. CDP check: 32/32 pass, including readable switch labels, hidden sleep/battery, Fn card in Layers, hidden Advanced card, macro preset round-trip and no overflow at 1600/700 px. |
| 103 | `monsgeek-web` key readout + feature gating | Keycaps lost their numbers, switch type was only in the inspector, Turbo and RGB could contradict each other (RGB silently turned Turbo off), and RT sensitivity stayed editable with Rapid Trigger off. | Restored per-key readouts in the official style: switch-type pill, green actuation / blue release, and the yellow RT pair instead of them when RT is on (two values per key, no overflow). Added Advanced shortcut chips (DKS, Mod-Tap, Toggle, Macro, Special) next to Key Type, a Turbo-RGB notice with one-click "Turn Turbo off", and RT sensitivity disabled while RT is unchecked. Per-device gating already hides sleep/battery on wired-only boards and only shows switch type, screen, side-light, priority and RT-flavour controls the model reports. Live CDP suite passes (colored readouts, 60 switch pills, Turbo notice, RT gating, no overflow). |
| 104 | `monsgeek-web` key readout + DKS editor | An RT key showed only its RT pair, losing the actuation value; the DKS table was four unlabeled rows of five selects with no way to tell what a configuration would do. | RT keys now show green actuation plus the yellow RT press/lift. The DKS editor has labeled columns for the four press phases, per-row output labels, an action legend (single / until next / across / none), and a live per-phase summary that updates as selects change. Added a plain-language hint for every advanced mode and an explanation of Mod-Tap's tap-vs-hold decision. Verified: `check-web-ui.js` passes and the CDP suite passes with 60 keys showing 2+ colored values, no overflow, and the DKS header/preview rendered. |
| 105 | `monsgeek-web` keycap readout + tint | The third value was clipped on RT keys (the sub needed 57 px in a 52-54 px cap), and the cap was tinted by stored per-key colours even when that picture was not displayed or was gated by Turbo, so WASD looked active red. | The RT pair is now one compact `0.40/0.40` span at 8 px beside the actuation (2 px gap), which fits. The tint is dimmed to 14% when the per-key picture is not the active LED mode or Turbo is on; the exact-colour strip is unchanged. The CDP check now measures both the cap and the `.key-sub` for width and height overflow: all 60 keys pass with `overflow: 0`. |
| 106 | `monsgeek-web` keycap hierarchy | The cap mixed the switch pill, key name and dots on one row, and an RT key only had room for two values. A duplicate `.key-sub` rule also overrode the intended gap. | Matched the official hierarchy: switch-type pill top-left with the RT/SnapTap/Priority dots top-right, the key name centred on its own row, and the values underneath (green actuation/blue release, or a 2x2 block with the yellow RT press/lift when RT is on). Removed the duplicate CSS rule, gave `.key-sub` its natural height and let `.key-mid` absorb the slack; keys are 56 px tall. CDP: every key has 2+ values with no cap or sub overflow. |
| 107 | `monsgeek-web` Fn/layer controls | The "WASD to Arrows" button wrote arrow usages into the normal keymatrix layer (the server log shows `layer=0 fn=None usage=82`), so WASD stopped typing; the bottom deadzone allowed 1.5 mm where the vendor caps 1.0 mm; the Fn summary showed raw `type N` codes. | The button is now "Fn+WASD to Arrows": it toggles the arrow usages in the Fn table, self-heals a normal layer that still has WASD as arrows, and never touches the base layer. The bottom-deadzone range and number inputs max at 1.00 mm. `fnActionLabel` decodes through the vendor special-function library, HID key usages and consumer-page usages, and the Fn card explains the fall-through rule. CDP: the Fn table goes `0 -> 82,80,81,79 -> 0` with the base layer unchanged, and every Fn chip is named (e.g. "C: App: calculator"). |
| 108 | `monsgeek-web` bottom-deadzone cap | The UI used a fixed cap (1.5, then 1.0) regardless of the key's trigger points. The firmware itself accepted 3.3 mm and the server rejects only above the board's 3.3 mm ceiling, so a fixed cap was neither the hardware limit nor safe in combination with actuation. | The deadzone slider max now follows `travel - max(actuation, release)`, taking the tightest value across the selection. It stays at 1.0 by default and a "Full range" toggle unlocks the physical bound. A live hint shows the usable travel and warns when nothing is left above actuation, and the actuation/release ceilings update from the deadzone and vice versa. Verified on hardware that the firmware stores 1.0-3.3 unchanged; CDP: cap 1.0 -> 1.3 unlocked -> 0.3 with a 3.0 mm actuation. |
| 109 | `monsgeek-web` hints/warnings | Risky combinations were silent: release at/above actuation, a bottom deadzone that leaves no room above actuation, a very tight RT band, RT lift above actuation, and non-zero debounce latency. The bottom-deadzone hint only said it shortens travel. | The key warning line now also flags each of those (amber), and the bottom-deadzone description explains what a larger deadzone is actually good for (uneven bottom-out, noisy full press, steadier RT) and its cost. The debounce row shows a live latency warning above 0 ms. CDP: the debounce warning appears at 5 ms and clears at 0, alongside the dynamic deadzone-cap check. |
| 110 | firmware debounce use | It was unclear whether debounce can truly be 0 or whether the scan enforces a minimum. | Static trace: `SET_DEBOUNCE (0x06)` at `0x11E72` stores the host byte at `config+0x09` (`0x20005EB1`) with no clamp, and `GET_DEBOUNCE (0x86)` returns it. All 23 `#0x9]` accesses in the image were accounted for: the GET/SET pair, a command-buffer checksum, and three unrelated structs/stack buffers. No word-load at `+8` hides the byte either. The v309 scan does not consume it, so debounce appears to be a stored-but-unused setting and 0 is safe. A human tap test cannot resolve an internal minimum (fastest measured re-tap was 103 ms); a runtime trace would be needed for 100% certainty. |

New regression test for the discovery fix:

```
usb_port_segment_keeps_the_device_port_not_the_hub ... ok
```

## 2. Open findings (not changed)

These need hardware or a decision, so they are written down rather than
guessed at.

1. **Stuck-key watchdog depth source.** `handlers.c::stuck_key_watchdog`
   compares `CAL_PROGRESS_TABLE[idx]` against `10` (0.10 mm) for 8 scans.
   `docs/FUN60_PRO.md` §5 says the stock progress table zeroes entries below
   20 counts (0.20 mm). If that is true, a key held between 0.10 and 0.20 mm
   (possible with a shallow actuation) is force-released almost immediately.
   A per-key rest-baseline-aware check is now built into the patch (row 59),
   and row 95 adds guarded upward learning so a light 0.15 mm hover cannot
   poison that baseline. The host model covers the documented 0.15 mm hold,
   the hover and a drifting baseline; it is **not flashed or hardware-tested**.
   After approval, verify with `raw-adc`/`depth` while holding a key at ~0.15 mm.
2. **GET_MACRO stride.** `docs/bugs/get_macro_stride_bug.txt`: firmware reads
   macro `N` at `N * 512` while SET/playback use `N * 256`. Confirmed on the
   FUN60 (v309): a distinct macro written to slot 1 read back as slot 2's data
   (empty). Consequence: GET `N` returns stored slot `2N`; even stored slots can
   be read via half index, odd stored slots cannot be read at all. The
   full-profile backup dumps all 16 slots, so its macro data inherits this
   firmware bug. An opt-in workaround (`/api/macros?stride=half` and the backup
   checkbox) reads even stored slots through the half index and reports odd
   slots as unreadable. It is off by default because a fixed firmware would be
   misread. On the FUN60, workaround slot 2 matched the raw GET of slot 1, and
   slots 1,3,...,15 were reported unreadable.
   **Fixed in the MONSMOD patch** (row 93): the v309 handler's index shift at
   `0x08012064` is patched from `<<9` to `<<8`, so raw GET now matches
   SET/playback. Rebuilt and validated; not yet flashed. Do not use the
   half-index workaround on patched firmware.


## 3. Web UI vs the official web driver

The official bundle (`app.monsgeek.com/index.*.js`) contains 484 distinct
English UI strings. Features it exposes that the local web UI does not yet:

- **Macros**: text + frame editing exists (add/copy/delete frames, per-frame
  key/down-up/delay, loop count), playback kind (repeat/toggle/hold), combo-key
  insertion, frame playback preview and JSON export/import. Still missing vs
  the official app: a community macro library.
- **Light editor**: a per-key frame editor now exists (frame add/copy/delete,
  playback-speed preview, one-shot frame writes, named presets, JSON
  export/import, five built-in effects, and a confirmed device-side animation
  write). The minified `lightLayout` aliases are now resolved by the extractor,
  so the UI disables LED modes a model does not support, lists the supported
  ones with the vendor display names, and gates speed/color/rainbow per effect
  from the vendor capability metadata. Still missing: the vendor's exact effect
  set. The animation write overwrites stored animation storage and cannot be
  read back, so it is host-side tested only.
- **Screen editor**: image + multi-frame animation editing now exists
  (capability detection, preview, RGB565/RGB24 encoding, column/row order,
  add/copy/delete frames with per-frame delay, write one or all frames in order
  with the vendor handshake, clock sync, language switch, OLED version read).
  Pixel read-back is not a gap we can close from the vendor logic: its GET
  image command is only a prepare handshake. Pen/eraser drawing (color, brush
  size) and a built-in screen-effect library are implemented. The vendor
  bundle calls `setScreenMenu`/`setOLEDBrightness` but never defines either, so
  there is no official menu logic to port; the on-device menu editor remains
  unavailable.
- **Advanced key functions**: Axis Type is covered (per-key selector on models
  the vendor marks hot-swappable), and Comfort / Sensitive / Gaming / Custom
  are covered as the global magnetic response mode (`0x1D`/`0x9D`). The
  vendor's “Press and Click” text describes Mod-Tap (tap vs hold), “Anti-Touch”
  is the anti-mistouch option, “SnapKey” is SnapTap and “Quick Remap” is normal
  remapping. Rapid Fire (`[11,0,0,0]`) and Disable Key (`[0,0,0,0]`) are now
  one-click advanced modes, and a 53-entry special-function library covers
  media, browser, profile next/cycle/specific, LED, mouse buttons/wheel/move,
  DPI, mic, program launch, recoil, gun switch and system actions. “Tap Wave” is an i18n
  label only: it has no code identifier, is absent from the vendor’s own
  `Light*` type list, and no keymatrix config type references it, so there is
  nothing confirmed to implement. The English string occurs exactly once in
  the bundle (the i18n table), and the vendor's 36-entry `Light*` list has no
  Tap Wave member.
- **Fn layer settings**: special Fn actions are now editable in the Fn view.
  The vendor's "Static Layer" string belongs to the light/screen editor
  (it sits next to "Light Edit" and "Write to Custom Layer" in the i18n), not
  to a key layer, so it is not a missing key-layer feature.
- **Onboard/static layers**: the vendor's "Onboard 1-4" is its four profile
  slots, which the profile switcher already addresses. Whole-view copy/swap is
  now available for the four keymatrix layers and both Fn tables. "Static
  Layer" is a light-editor concept (see above), not a key layer.
- **Wakeup settings**, BT/2.4G backlight-off and deep-sleep times (the sleep
  part is now added).
- **Firmware upgrade** from the browser (the CLI has it).

Already covered locally: triggers/RT/DKS/Mod-Tap/Toggle, SnapTap/SOCD,
deadzones, layers and Fn table, calibration, per-key RGB, gamepad mapping,
Wooting import, profile switching, polling rate, LED modes, sleep timeouts,
debounce, text/frame macros, Axis Type, magnetic response presets, Fn special
actions, vendor special functions, side lighting, multi-frame per-key light
editing, screen image/animation writing with clock/language sync, battery
status and web device selection.

## 4. Other brands / features in the same vendor bundle

The official app defines 1075 devices across MonsGeek, Akko, AttackShark,
VKMS, EWEADNV, Epomaker, FreeWolf, Keydous, Royalaxe, Delux, Syntech,
Mambasnake, XinMeng, AJAZZMOUSE, TITANHUB and others. The extractor now keeps
the vendor's per-model capability fields:

| Vendor field | Present for | What it enables |
|---|---|---|
| `travelSetting` (`travel`/`deadzone`/`firePress`/`fireLift` ranges) | 87 devices | Real travel span (wired into `max_travel_mm`) and later slider bounds/defaults. |
| `supportedSwitchTypes` (GaoTe, Magnetic Jade, Jade Pro, Jade Gaming, Heavenly King, Magneto, mechanical, ...) | 159 devices | The Axis Type selector (`0xFC`); FUN60 Pro lists six magnetic types. |
| `specialSwitchDisplayName` | 52 devices | Vendor relabel of an axis type (FUN60 PRO: 高特 → 炫光). |
| `lightLayout` (effect type list + per-effect capabilities) | 497 devices | Per-device LED mode filtering and control gating; FUN60 Pro supports 23 modes. |
| `sideLightLayout` (effect type list) | 130 devices | Side-strip mode filtering. |
| `sleep24` / `sleepBT` | 321 / 320 devices | Vendor sleep defaults in the sleep UI. |
| `knobKeyCodes` | 76 devices | Encoder/knob key mapping. |
| `screen` (size, mode, layers) | 89 devices | Screen/OLED/TFT feature detection. |
| `membranceSwitchKeyHidCodeSet` | 0 (the value is a `new Set(...)`, which the AST extractor does not evaluate) | Correct HID codes for membrane/mechanical variants. |

The four devices the merge adds are `FUN87 HE` and three `M1 V5 TMR ISO`
entries under VID 14574. A semantic diff against `HEAD` shows
`removed: 0`, `changed fields: {}` and `devicesWithNewFields: 422`, so the
update only adds data. `data/key_layouts.json` gains three layouts and loses
none (two existing layout description strings are refreshed from the newer
bundle: `Common61_H60_UK`, `Common82_MOD007BHE`). A webapp-only
`scripts/update-device-db.sh` run would still drop
vendor-only devices (the fresh webapp extraction has 628), which is why the
database was updated by merging instead.

## 5. Remaining gaps and hardware validation

Host-side work that is done: Axis Type encoding (`0xFC` paged write), screen
page/clock encoding, Fn-table paging, macro/light frame editors, layer copy and
swap, travel limits, the device database fields (including per-device light
effect lists) and a versioned profile backup/restore covering layers, triggers,
Axis Type, macros and light frames.

Still open:

- **Official effect library and on-device menu**: built-in light and screen
  effect generators exist and light frames are shareable as JSON. The vendor's
  exact effect set is not replicated, and its screen menu code is incomplete:
  `setScreenMenu` / `setOLEDBrightness` are called but never defined in the
  bundle, so there is no protocol implementation to port.
- **Stock HID report assembly (6KRO/NKRO/consumer)**: this lives in the
  keyboard firmware, not the vendor host bundle, and there is no source. The
  disassembly shows it is not a standalone pure function: `0x08007840` is the
  release path (modifier byte at state+`0x30`, six-slot key list at +`0x02`
  with count at +`0x04`, then a pending-report flag `0x20`), `0x080078C2`
  clears the NKRO bitmap bit for `usage >> 3` / `usage & 7`, and `0x080078FC`
  is the press entry. These mutate stock SRAM and HID buffers directly, so a
  clean host model would be a reimplementation of the stock state machine, not
  an extraction. It needs hardware injection or deeper RE. The host-side
  parser is hardened with a deterministic fuzz test over arbitrary report ids
  and lengths.
- **Hardware validation**: the `0xFC` Axis Type write was verified on a
  FUN60 Pro with `scripts/hardware_smoke.py` (key #1 `0 -> 1`, read back, then
  restored to `0`). The master LED switch (`0x05`/`0x85`) was also verified
  on → off → on with read-back and restore, as were OS mode and Fn layer
  (`KBOPTION`). The LED effect option (option high nibble) was also written and
  read back, with the original mode/option restored. Auto-OS (`0x17`) accepted
  the write but `GET 0x97` stayed 0.
  Magnetic mode `0x1D` is accepted but `GET 0x9D` reports
  `0` on the FUN60 even after writing `1`. A raw `0x9D` reply is
  `9d 00 00 00 00 00 00 62` + zeros: an echo with a zero payload and a valid
  checksum, i.e. a stub; whether the SET changes anything internally is not
  observable.
  The screen frame write still needs a screen-equipped model (the FUN60 has
  none), and side lighting is likewise absent on it (mock-tested encoding
  only). The firmware findings in section 2 (watchdog depth source, row-0 ring
  counter, benchmark clock, GET_MACRO stride) also remain open.

## 6. Commands used

```bash
# scoped builds/tests on Windows (the workspace pin is 1.97/MSVC)
rustup run stable-x86_64-pc-windows-gnullvm cargo test -p monsgeek-web
rustup run stable-x86_64-pc-windows-gnullvm cargo test -p monsgeek-keyboard
rustup run stable-x86_64-pc-windows-gnullvm cargo test -p monsgeek-transport

# UI script syntax + duplicate function check
node scripts/check-web-ui.js

# Firmware ADC filter: Python metrics and C/Python equivalence
python scripts/adc_filter_sim.py --check
python scripts/check_firmware_models.py   # every model check in one run
python scripts/check_adc_model.py
python scripts/watchdog_sim.py
python scripts/check_watchdog_model.py
python scripts/check_rt_model.py
python scripts/check_prio_model.py
python scripts/check_cal_model.py
python scripts/check_topdz_model.py
python scripts/check_snaptap_model.py
python scripts/check_cfg_nvs_model.py
python scripts/check_scan_model.py
python scripts/check_record_model.py
python scripts/check_led_dim_model.py
python scripts/check_raw_adc_model.py
python scripts/check_turbo_model.py
python scripts/check_patch_info_model.py
python scripts/check_bench_model.py

# Hardware smoke test (read-only first; writes restore their original values)
python scripts/hardware_smoke.py --read-only
python scripts/hardware_smoke.py --skip-screen
```
