# Rapid Trigger & Zero-Deadzone Architecture

Technical documentation of the high-precision magnetic switch signal pipeline, Standard Rapid Trigger engine, and zero-deadzone architecture implemented for RongYuan RY5088 keyboards (specifically the MonsGeek FUN60 Pro, device ID `2304`, firmware `v309`).

---

## 1. Overview & Core Distinctions

Magnetic Hall-effect switches measure magnetic flux density continuously using analog-to-digital converters (ADCs), producing an analog position stream (typically 0.00mm to 4.00mm travel depth) rather than digital binary contact closures.

### Continuous Rapid Trigger (CRT) vs. Standard Rapid Trigger (Strict Actuation Range)

The stock firmware and our enhanced `MONSMOD` patch support two distinct operational modes:

| Mode | Trigger Mechanic | Behavior Across Stroke | Best Used For |
| :--- | :--- | :--- | :--- |
| **Continuous Rapid Trigger (CRT)** | Directional Extrema | Re-arms anywhere across the entire switch stroke once initially pressed past the release floor. | Rhythm games (e.g. *osu!*) requiring rapid multi-taps anywhere in the key travel. |
| **Standard Rapid Trigger** *(Strict Actuation Range)* | Bounded Dynamic Trigger | Rapid Trigger is **strictly bounded below the actuation threshold** ($d \ge act$). The instant the switch rises above the actuation point ($d < act$), the key is immediately disarmed, marked released, and reset. | FPS counter-strafing (*Valorant*, *CS2*) and typing, preventing accidental activations while resting fingers. |

---

## 2. Zero-Deadzone Architecture

### The Physics of Zero Deadzones
On analog switches, a naive spatial deadzone of `0.00mm` is normally vulnerable to two physical phenomena:
1. **Resting Baseline Flutter (Top of Stroke)**:
   - Normal finger weight, hand tremors, power rail ripple, and temperature drift cause the raw ADC value to fluctuate by $\pm 1$ to $\pm 3$ LSBs ($\approx \pm 0.01\text{mm}$ to $\pm 0.03\text{mm}$).
   - With an unfiltered zero deadzone and ultra-shallow actuation, this causes phantom inputs or stuck keys.
2. **Bottom-Out Mechanical Bounce (Bottom of Stroke)**:
   - Smashed keypresses flex the switch housing and PCB slightly ($0.05\text{mm} - 0.1\text{mm}$).
   - With zero bottom deadzone and sensitive release thresholds, housing flex rebound can falsely register as an upstroke lift.

### How MONSMOD Solves Both with Maximum Input Accuracy

```mermaid
flowchart TD
    A["Raw 1-Sample ADC Conversion (~170µs Latency)"] --> B{"Current Travel Depth (d)"}
    B -->|d < 0.04mm and Idle| C["Adaptive Rest Baseline Stabilizer: Clamp to 0.00mm"]
    B -->|d >= 0.04mm| D["Linear Stroke Mapping (0.00mm to 4.00mm)"]
    D --> E{"State Evaluation (handle_rt_eval)"}
    E -->|Flavour 0: Standard RT & d < act| F["Immediate Disarm: Clear Armed Mask (0x834) & Active Mask (0x818)"]
    E -->|d >= act| G["Dynamic Rapid Trigger Re-fire / Release"]
    G --> H{"Bottom-Out Zone (d >= 3.80mm)"}
    H -->|At Mechanical Floor| I["Bottom-Out Bounce Guard: Absorb Housing Flex"]
    H -->|Normal Travel| J["blo Exact Boundary Evaluation"]
```

1. **Adaptive Rest Baseline Stabilizer**:
   - Replaces artificial spatial deadzones with velocity-aware noise suppression:
     - When the switch is idle near rest ($d < 0.04\text{mm}$ / $< 4$ raw counts), depth is anchored firmly at `0.00mm`.
     - The moment deliberate physical movement begins ($d \ge 0.04\text{mm}$), the stabilizer disengages with zero hysteresis and 1-sample speed.
   - This provides a **true 0.0mm deadzone** with zero risk of resting misfires.
2. **Bottom-Out Bounce Guard**:
   - The driver and firmware default to `0.00mm` bottom deadzone (allowing active tracking down to the physical bottom).
   - Rebound dampening prevents stem flex from registering as an accidental lift when hitting the mechanical stop hard.
3. **Per-key top deadzone (sub-command `0xFB`)**:
   - Stock v309 firmware lacks a handler for sub-command `0xFB`, causing out-of-bounds RAM table lookups that return junk values (e.g. 64485).
   - `handle_vendor_cmd` keeps a per-key table in patch SRAM for `0x65` (SET, both paged and per-key forms) and serves it on `0xE5` (GET).
   - `handle_adc_filter` clamps the reported depth to zero below the per-key value and passes travel above it unchanged, so it removes rest noise without adding pre-travel or shrinking the usable travel. The filter state stays on the raw estimate, so changing the deadzone cannot skew its velocity tier.

### Measured rest behaviour (FUN60 Pro, 2026-12-13)

- Over 20 s of idle depth polling, the firmware produced **no depth events**: it only
  reports changes, and resting keys did not move by a reportable amount.
- Raw 12-bit ADC samples (`GET_RAW_ADC` via `/api/raw-adc`, 80 calls x 8 samples per
  key) sit on a ~2200-count baseline with σ ≈ 1-4 counts. The full travel span is on
  the order of 2000 counts, so electrical noise is roughly 0.002-0.007 mm.
- The baseline is also **not uniform across keys**: a hardware `raw-scan` of all 60
  analog keys measured per-key rest means spanning roughly 2078-2239 counts
  (standard deviation of the means ~51). A fixed raw threshold therefore cannot
  separate a shallow press on a low-baseline key from rest on a high-baseline
  key; any raw-depth-aware watchdog needs a per-key rest baseline.
- Consequence: at 0.1 mm actuation the failure mode is the ~0.06 mm rest offset and
  mechanical movement, not sensor noise. A top deadzone that covers the offset
  removes it; a smaller one cannot help. The firmware's 0.10 mm rest gate also means
  RT at ≤0.1 mm actuation can never leave the IDLE state.

### Calibration persistence across flashes

- Calibration is stored at flash `0x08032000` and survives a factory reset
  (`docs/PROTOCOL.md` memory map), but a firmware flash enters the bootloader,
  which wipes app config; in practice every flash is followed by a full
  recalibration.
- No HID command exposes a backup or restore of that table: `0x1C`/`0x1E` only
  start and stop a sweep, and `0xFE` reads calibration values on some targets but
  is the live-depth table here. Restoring it would need bootloader-level flash
  access, so it is not implemented.
- `scripts/release_probe.py` exists to settle the remaining release-point
  question on hardware: it prints the depth at which a key actually releases for
  several release settings, distinguishing an absolute point from a band.

### Release-point probe (key A, actuation 2.00 mm, 2026-12-13)

Final run, with the depth-stream lag corrected against the first press (a known
ground truth: the firmware fires exactly at actuation):

| configured release | observed release depths (mm) | observed press depths (mm) |
|---|---|---|
| 2.80 | 2.87, 2.83, 2.76 | 2.06, 1.99, 2.01 |
| 1.50 | 1.46, 1.47, 1.55 | 2.06, 2.02, 2.04 |
| 1.00 | 1.01, 1.11, 0.95 | 2.10, 2.06, 2.04 |

**Conclusion: the stock release point is absolute** (`d <= rel`), within about
0.1 mm. A hysteresis band below actuation would have put the releases at
1.8/0.5/1.0, which is ruled out by the first two phases. The band is only our own
Rapid Trigger model, where Wooting's RT sensitivity is relative to actuation.

Earlier runs were inconclusive for a documented reason: polling every 30 ms and
uncorrected depth-stream lag both biased the release depth low or high depending
on lift speed. The corrected run needs only normal presses.

### Release-algorithm comparison (model, act 0.80 / rtl 0.20 / floor 0.60)

Wooting-style RT tracks the deepest point of the press and releases after lifting
by the release sensitivity; after release it tracks the valley and re-presses
after descending by the press sensitivity. Stock v309 CRT already does this
(`peak` at `0x200021D4`, `rt_press` at `0x200028C8`, `rt_lift` at `0x200028CC`),
which is flavour 2. Our bounded engine (flavour 0) instead releases at the
absolute floor `act - h` and never looks at the peak.

| rule | release threshold | lift needed from 1.40 mm peak | 2.20 mm | 3.20 mm |
|---|---|---|---|---|
| bounded (flavour 0) | `act - h` = 0.60 | 0.81 | 1.60 | 2.64 |
| peak-relative (Wooting-style, flavour 2) | `peak - rtl` | 0.21 | 0.21 | 0.26 |

Holding a noisy key at 3.20 mm for 2000 samples: neither rule produced a
spurious release at `rtl >= 0.10 mm` and sigma 2. At the minimum `rtl` 0.05 mm
and sigma 4, the peak-relative rule averaged 0.3 releases per trial while
bounded produced none.

Conclusion: bounded trades release speed for a release depth that is
independent of how hard the key was hit; peak-relative is Wooting-like and
releases after roughly `rtl`, with stability that only degrades at the minimum
band and high noise. Both already exist on the device (`0x1F`/`0x9F`,
`rt-flavour`), so this is a user choice rather than a missing feature.

---

## 3. Firmware Hook Implementation (`firmwares/2304-v309/patch/`)

### Hook Points (Corrected & Noise-Hardened Build)

1. **`rt_eval` (`0x0800E26C`, `mode="filter"`) & `snaptap_eval` (`0x0800F1BC`, `mode="filter"`)**:
   - Hooks both Mode 0 (`rt_eval`) and Mode 7 (`snaptap_eval`, with partner-key restoration `[0x4AC/0x5A8/0x52A/0x14AC]`) in application flash.
   - Preserves `r0-r3, r12, lr` (`row`, `col`) and always returns `0` to run stock evaluation afterward.
   - In Standard RT mode (`g_rt_flavour == 0`, key mode `(mode & 0x87) == 0x80` or `0x87`):
     - Reads `d` (`0x200047B8`), `act` (`0x200028C0`), `rel` (`0x200028C4`), and `KEY_PRESSED_BITMAP` (`0x20005E3C`). The per-key latch is the RT one (`0x2000201C + col*12 + row*2 + 0x2B4`) in the mode-0 hook and the SnapTap one (`0x2000101C + col*6 + row + 0x2B4`) in the mode-7 hook.
     - The bounded engine (`rt_core.h`) arms the stock engine at actuation, keeps a held key through the hysteresis band (`act - h`), force-releases at the band floor (`0x08010A44(col, row, 0, 0)`, clearing `KEY_PRESSED_BITMAP`), and re-arms only on a real re-press.
   - In Continuous (`g_rt_flavour == 1`) and Relative (`2`) modes: Passes through untouched to the stock CRT engine.

2. **`vendor_dispatch` (`0x08011BF8`)**:
   - `0xE7`: `GET_PATCH_INFO` (Magic `0xCAFE`, version 1, capabilities `standard_rt | turbo | priority_scan | cal_latch | bench_hist | bench_in_lat | bench_col | bench_perf`, i.e. `0xFE80`; `fast_scan` omitted).
   - `0x1F` / `0x9F`: `SET_RTMODE` / `GET_RTMODE` (0 = bounded, 1 = continuous, 2 = relative).
   - `0x20` / `0xA0`: `SET_TURBO` / `GET_TURBO` (`0` = off, `1` = blackout via `0xC0`, `2` = static `1/4` RGB with LED DMA copy gated).
   - `0x21` / `0xA1`: `SET_PRIORITY_MASK` / `GET_PRIORITY_MASK` (mode byte + 8-byte LE key list or 64-bit mask, persisted to patch NVS).
   - `0x22` / `0xA2`: `SET_BENCH` / `GET_BENCH` (ARM Cortex-M4 DWT 216MHz hardware cycle profiler).
   - `0x1E`: `SET_MAGNETISM_MAX_CAL` — passthrough to stock, but resets the calibration latch when the sweep starts.
   - `0xA3`: `GET_CAL_LATCH` - paged latched max-travel table (32 keys/page, 64 bytes at `cmd_buf[2]`), added so a progress meter survives key release; stock `0xFE` semantics stay untouched for the vendor app.
   - `0xA4`: `GET_RAW_ADC` - newest 8 raw ADC ring samples for one key (`[col, row]` -> 8 LE u16). Read-only diagnostic for noise/baseline work, exposed by `monsgeek-web raw-adc <key> --repeat N`.
   - `0x65` / `0xE5` (sub-command `0xFB`): Safe Top Deadzone interception.

3. **`matrix_scan` (`0x08005774`), `press_hid_key` (`0x080078FC`), & Binary Patches (`hooks.py`)**:
   - `0x08005C94..0x08005CA1` (`handle_adc_filter`): Replaces stock 8-sample boxcar + fixed 2-EMA (`0x08005C94..0x08005E28`, `~5.1 ms` group delay) with an adaptive 4-sample trimmed-mean (drops min and max of the 4 newest samples, averaging the middle 2 to reject isolated 1-sample MUX/EMI spikes) + accumulated-movement velocity and a three-speed EMA (`1/4` rest while `|vel| <= 5`, `1/2` for `6..12`, `3/4` above; velocity decays while still and restarts on direction reversal). Above `60` velocity counts the output is the mean of the newest two raw samples: the 4-sample window's group delay grows with press speed, and the synthetic model measures the 0.80 mm crossing spread across 12–200-sample press ramps dropping from 53 to 27 counts, with threshold chatter and steady-state jitter unchanged.
   - `0x0800DF10` / `0x0800DF22` / `0x0800DF5A` (`0x14 -> 0x0A`): Lowers the depth-evaluation entry/exit gate and `0x1B` depth telemetry threshold from `0.20mm` to `0.10mm` to match `rt_eval`'s `0.10mm` (`0x0A`) floor while keeping `0.00–0.09mm` rest jitter clamped to `0`.
   - `0x0800DFC0` (`0x1E -> 0x08`): Restricts dynamic rest-baseline re-zeroing (`[r4, #0x3E0]`) to true mechanical rest `<= 0.08mm` instead of `0.30mm`, preventing baseline creep while feathering a finger at `0.10–0.30mm`.
   - `0x0800E7A0..0x0800E7A7` (`nop` x4): Honors `--anti-mistouch false` consistently across multi-key holds (`>= 2` keys past `0.30mm`) instead of silently overriding actuation/RT floors.
   - `0x08010F34` / `0x0801255A` (`0x0A -> 0x04`): Lowers `rt_stability == 0` direction-reversal hold floor from `0.10mm` to `0.04mm` (above the resting jitter floor, without stalling micro-lifts across reversals).
   - `0x080078FC` (`press_hid_key`, `mode="filter"`, `displace=6`): Suppresses new Caps Lock (`HID 0x39`) key presses while `g_turbo_mode != 0`, while allowing releases (`0x08007840`) to clear cleanly.
   - `0x08014292` / `0x0801429A` / `0x080142B2`: Wraps LED `memset` (`handle_led_memset`), indicator overlay (`handle_indicator_led`), and `1,464B` DMA copy (`handle_led_dma_copy`) during Turbo Mode after latching 4 frames.
   - **Restored to stock (removed from `hooks.py`):** raw 1-sample bypass (`0x08005C10` NOP), `0x08002058` (inside RY bootloader), `0x08014234` (USB `cmp r0, #6` configured check), and `0x0801424A` (periodic loop).
   - **Section budget:** the added code lives in stock-flash holes, so cold handlers were moved out of `.text` to make room for the calibration latch — LED effect/memset into `.cold_adc`/`.dead_exit`, indicator overlay and `put_le32` into a new `.dead2` (`0x08005784`, 108 B). `hooks.py` validates every section's size before splicing.

---

## 4. Record of Changes & Open Findings

| Component | Target File | Status | Description |
| :--- | :--- | :--- | :--- |
| **Firmware Hooks Config** | `firmwares/2304-v309/patch/hooks.py` | **DONE** | Moved `rt_eval` to `0x0800E26C` (`mode="filter"`), added `press_hid_key` (`0x080078FC`, `displace=6`) Caps Lock lock in Turbo Mode, and added `0x08014292`/`0x0801429A`/`0x080142B2` Turbo LED `memset`/`indicator`/`DMA memcpy` wrappers. Restored `0x08005C10`, `0x08002058`, `0x08014234`, `0x0801424A`. |
| **Firmware Hook Handlers** | `firmwares/2304-v309/patch/handlers.c` | **DONE** | `handle_rt_eval(row, col)` releases via `0x08010A44` and disarms `rt_armed` below `disarm_floor` (`0.05mm` hysteresis); `handle_press_hid_key` Caps Lock block + `handle_led_memset`/`handle_led_dma_copy` Turbo latching for `on` (`1`) and `dim` (`2`); `[standard_rt, turbo]`. |
| **Hook Framework** | `patch/hook_framework.py` | **DONE** | Multi-toolchain support (`arm-none-eabi-*`, `llvm-*`, host binutils). |
| **Firmware Build** | `firmwares/2304-v309/patch/Makefile` | **DONE** | Clang/LLD/LLVM fallback detection when `arm-none-eabi-gcc` is absent. |
| **Firmware Patch** | `firmwares/2304-v309/fw_at32_patched.bin` | **DONE** | Rebuilt (`0` bootloader diffs), flashed cleanly via `ry-flash` (`12,509.8 Hz` / `79.94 µs` avg in `turbo dim`; `12,493.5 Hz` / `80.04 µs` avg in `turbo off`). Case A (immediate release + disarm below `disarm_floor`) and Case B (`calibrate`) resolved. |
| **Driver Profile** | `iot_driver_linux/src/profile/types.rs` | **DONE** | Changed default deadzone from `0.3mm` to `0.0mm`. |
| **Driver Trigger & Turbo** | `iot_driver_linux/src/commands/triggers.rs`, `src/cli.rs`, `src/tui/tabs/device_info.rs`, `src/tui/mod.rs` | **DONE** | `set-rt standard` configures `0.00mm` bottom deadzone; `turbo off|on|dim` CLI & TUI support all 3 firmware Turbo states (`--no-default-features --features notify`). |
| **Device Library** | `iot_driver_linux/monsgeek-keyboard/src/lib.rs` | **DONE** | Guarded top deadzone transactions against stock unpatched v309 firmware corruption; added `0..=2` Turbo mode validation. |
| **Device Database**| `data/devices.json` | **DONE** | Updated default deadzone from `0.3` to `0.0` across 36 magnetic keyboard entries. |
| **Calibration Latch (firmware)** | `firmwares/2304-v309/patch/handlers.c`, `hooks.py`, `patch.ld`, `Makefile` | **FLASHED** | `0x1E` resets a mirror of the stock progress table (`0x200020D8`) and samples it on every scan exit while max-cal is active; `0xA3` serves the latched peaks (32 keys/page) so released keys keep their achieved travel. Capability bit 11 `cal_latch`. Cold handlers moved to `.cold_adc`/`.dead_exit`/`.dead2` for space. `hooks.py validate` passes; flashed 2026-12-12 via `ry-flash` and the device now reports `caps=0x0E80`. A live max sweep with the latch is still to be validated on hardware. |
| **Calibration Latch (driver)** | `iot_driver_linux/monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/board.rs` | **DONE** | `get_cal_latch_progress(page)`, `PatchInfo::has_cal_latch()`, `CMD 0xA3`; the web poller uses the latch when present and falls back to stock `0xFE` otherwise. Completion stays a host heuristic (`CAL_DONE_DEPTH_RAW = 300` / 3.00 mm). |
| **Web UI** | `iot_driver_linux/monsgeek-web/src/ui.html`, `server.rs` | **DONE** | Monochrome redesign, per-key calibration matrix with peak fill, optimistic setting apply + deferred reconcile read (no more 2 s save-then-freeze), auto multi-select with Select All/Deselect All, scoped priority picker, phantom SnapTap validation, and a `[write]` audit log for persistent changes. |
| **ADC filter synthetic study** | `scripts/adc_filter_sim.py` | **FLASHED** | Models the filter as a pure function of the per-sweep sample stream. Keeping the 4-sample trimmed mean but raising the rest-state EMA from `1/4` to `1/8` cut synthetic threshold crossings from ~113 to ~4 at σ=2 ADC counts and from ~206 to ~29 at σ=3, while depth-at-0.80mm-crossing for slow/mid/fast presses (86/98/111 counts) and single-spike rejection (0 overshoot) were unchanged. `1/16` and a wider rest band add little. Flashed 2026-12-12; a physical single-key chatter test is still pending. |
| **ADC fast-window tier** | `adc_filter_core.h`, `scripts/adc_filter_sim.py`, `scripts/check_adc_model.py` | **BUILT, NOT FLASHED** | The filter math is a shared header compiled by both the firmware and a host harness; the Python model mirrors it and matches the C on 80 configurations (20 random streams × 4 top-deadzones, 200,000 samples). Above 60 counts of accumulated movement the two newest samples are averaged, guarded by matching the last sample pair with the movement direction so a lone spike cannot enter. `--check` asserts the 0.80 mm crossing spread across six press speeds falls from 53 to 27 counts, worst-case threshold chatter over five seeds is unchanged (114) and jitter improves 0.93 → 0.89. Patch builds at `.text` 3788/4352; flashing needs the owner's go-ahead because it wipes app config. |
| **Per-key top deadzone (firmware)** | `firmwares/2304-v309/patch/handlers.c`, `hooks.py`, `fw_at32_patched.bin` | **FLASHED (pre-hysteresis)** | `0x65/0xFB` stores a per-key table (paged and per-key wire forms) and `0xE5/0xFB` serves it. `handle_key_eval_depth` hooks the `0x0800DF18` call to the per-key dispatcher (`r0=row, r1=col, r2=depth`) and clamps depth with `topdz_clamp_depth` (`topdz_core.h`, enter at `dz`/leave above `dz+2`) before `0x0800E560` stores it at `0x200047B8`; every mode reads that value, so normal keys are covered too. The inert raw-count copy in the ADC filter was removed. Earlier hard-clamp version flashed 2026-12-13 and verified: key 9 round-trips `0 -> 0.10 -> 0` mm. The hysteresis + normal-mode version is host-checked only. The table is persisted in the patch config NVS (a `HAS_TOPDZ` record extension) and reloaded at init. |
| **Per-key top deadzone (driver/web)** | `iot_driver_linux/monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/{board,server}.rs`, `ui.html` | **DONE** | `set_top_deadzone_key` (guarded like the all-keys setter), `top_deadzone_mm` per key in the snapshot, carried through `/api/key` and profile backup/restore, edited next to bottom deadzone in the key inspector. |
| **DKS / Mod-Tap / Toggle editors** | `iot_driver_linux/monsgeek-web/src/{board,server}.rs`, `ui.html` | **DONE** | `/api/dks` (travel, four output rows, phase roles, RT) and `/api/modtap` (decision time, optional tap/hold outputs); Advanced Key Features card on the main page. Verified a DKS write/read/restore round-trip on CapsLock. |
| **Fn layer editor** | `iot_driver_linux/monsgeek-web/src/ui.html` | **DONE** | Stock Fn table shown on the main page; entries with complex vendor actions (media/system) and Fn+Esc are locked and rendered red, matching the official app. Right Fn is a non-analog matrix position with no actuation to calibrate. |
| **Wooting profile importer** | `iot_driver_linux/monsgeek-web/src/wooting.rs`, `server.rs`, `ui.html` | **DONE** | Fetches `https://wootabase.com/fetch-profile/<code>` server-side and imports per-key actuation/RT (release derived from RT sensitivity), key remap, Mod-Tap and SOCD for 60HE profiles. RGB, DKS and gamepad are reported as not imported. |
| **Input hardening batch** | `firmwares/2304-v309/patch/handlers.c` | **FLASHED** | Top deadzone gained Schmitt hysteresis (enter at `dz`, leave above `dz+2`) so boundary noise cannot toggle the output. The stuck-key watchdog now reads the raw filter estimate instead of the deadzone-clamped depth, and clears `rt_armed` and the RT state on a forced release. The SnapTap partner latch (`0x14AC`) is cleared when the partner is observed up, so a second suppression cycle can re-engage it instead of leaving it stuck. Flashed 2026-12-13; SRAM 24%. |
| **Watchdog rest baseline** | `watchdog_core.h`, `scripts/watchdog_sim.py`, `scripts/check_watchdog_model.py` | **BUILT, NOT FLASHED** | The stock depth table zeroes entries below 0.20 mm, so a key held at 0.15 mm looked stuck. The watchdog learns a per-key rest baseline (one column per scan, EMA) from the filtered raw estimate and skips the forced release while raw is more than 20 counts from it in **either** direction; an unlearned baseline keeps the old table-only behaviour. Changes are adopted only after `WD_DRIFT_SCANS` (4096) sustained samples more than `baseline + 6` away, so a light 0.15 mm hover or an unactuated press ramp no longer poisons the baseline (the stock depth conversion at `0x0800DC64` makes raw **fall** as the key is pressed, so the earlier upward-only guard protected the wrong direction). The C harness and Python model agree on 258,000 events across 20 random scenarios in both polarities (hover, press ramp, drift, shallow holds, stuck keys). Rest means span 2078–2239 counts on the FUN60, so a fixed threshold would not work. Patch: Flash 3862/4352, SRAM 1963/4096. |
| **RT band source** | `firmwares/2304-v309/patch/handlers.c` | **FLASHED** | `std_rt_hysteresis` now takes `rt_lift` (`0x200028CC`, confirmed from disassembly next to act/rel/rt_press) as the band; the absolute release point is only a fallback when RT sensitivity is unset. Editing release no longer silently changes RT behaviour. Flashed 2026-12-13. |
| **RT band/state differential check** | `rt_core.h`, `scripts/check_rt_model.py` | **BUILT, NOT FLASHED** | The band math and bounded-RT transitions are a shared header compiled by both the firmware and host harnesses. C and Python agree on 10,420 band edge cases and 60,600 state-machine samples over 200 random sequences; the test asserts the clamp invariants and that ARMs only happen at/after actuation. Patch: `.text` 4052/4352. |
| **Priority scheduler differential check** | `prio_core.h`, `scripts/check_prio_model.py` | **BUILT, NOT FLASHED** | C and Python schedulers agree over 14,000 passes for every priority column count 1-14. The model found a real back-to-back duplicate after a priority pass, fixed in the shared header. Measured per-column boost: 6.50x with 1 priority column, 2.20x with 5, 1.48x with 13; priority columns always scan more often than background. Mode-3 list packing, presets and dedupe match the Python model on 2,004 cases. |
| **Calibration latch differential check** | `cal_latch_core.h`, `scripts/check_cal_model.py` | **BUILT, NOT FLASHED** | The peak-hold sampler is a shared header compiled by firmware and a host harness. C and Python agree on 20 sequences / 10,000 events, the test asserts the latch equals the per-position maximum, and all four 32-entry GET pages are checked. Zeroing the stock progress table at sweep start is kept but still an open question. Patch: `.text` 3418/4352. |
| **Top-deadzone table differential check** | `topdz_core.h`, `scripts/check_topdz_model.py` | **BUILT, NOT FLASHED** | C and Python agree on 3,000 random per-key/paged SETs and GETs, including pages past the 84-entry table. Patch: `.text` 4194/4352. |
| **SnapTap differential check** | `snaptap_core.h`, `scripts/check_snaptap_model.py` | **BUILT, NOT FLASHED** | C and Python agree on 20,000 random states; the test asserts the partner/latch invariants (release clears the latch, a synthetic partner press only when held and inactive, partner-up clears its latch). Cold config code moved to `.text2`: Flash 3418/4352, Text2 1854/32768. |
| **Bench pass-period histogram** | `bench_core.h`, `handlers.c`, `monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/{board,main}.rs`, `scripts/bench_harness.c`, `scripts/check_bench_model.py` | **BUILT, NOT FLASHED** | `GET_BENCH` (`0xA2`) now takes a page in `cmd_buf[3]`: page 0 is the existing summary, page 1 returns 16 log2 pass-period buckets as raw u32 at `cmd_buf[2]` (no echo). Exposed as capability bit 12 `bench_hist`; the host derives p50/p95/p99 from the bucket upper edges. Max/avg alone were too noisy: the same firmware image measured both ~115 us and ~204 us. C/Python agree on 3,006 operations including every bucket boundary. |
| **Press→USB-IN latency** | `handlers.c`, `hooks.py`, `monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/{board,main}.rs` | **BUILT, NOT FLASHED** | `GET_BENCH` page 2 (capability bit 13 `bench_in_lat`) timestamps the edge at `press_hid_key` (`0x080078FC`, 6-byte hook) and the IN completion in the OTG IN handler at `0x08015CDE` (4-byte hook, just before `bl 0x0801501C`, where `r2` = endpoint and `r3` = length). Per-endpoint max plus EP1 average/count and edge count are returned; the host converts cycles to us. The two hook addresses were verified by disassembling `fw_at32.bin` (IRQ77 vector `0x08010A35` → OTG dispatcher → IN handler). |
| **Per-column scan cost** | `handlers.c`, `monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/{board,main}.rs` | **BUILT, NOT FLASHED** | `GET_BENCH` page 3 (capability bit 14 `bench_col`) returns 14 u32 maxima of the scan body per column, captured at matrix-scan entry and recorded at the exit hook. It shows whether the worst pass is a dense column or interrupt noise. |
| **Per-handler attribution** | `handlers.c`, `monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/{board,main}.rs` | **BUILT, NOT FLASHED** | `GET_BENCH` page 4 (capability bit 15 `bench_perf`) returns `[max, avg, count]` for the ADC filter, RT eval, SnapTap eval, stuck-key watchdog and on-device recorder. The timed wrappers live in `.text2` so the 4 KB patch hole keeps its headroom. |
| **ISR brackets + real HCLK** | `handlers.c`, `hooks.py`, `monsgeek-keyboard/src/lib.rs`, `monsgeek-web/src/board.rs` | **BUILT, NOT FLASHED** | `GET_BENCH` page 5 (shares `bench_perf`; no capability bit is left in the u16 field) returns HCLK plus USB IN (`0x08015C04`→`0x08015D24`) and TIM4 main-path (`0x08011842`→`0x0801187A`) max/avg/count and entry counts. HCLK comes from `0x20000170`, which the stock clock routine fills from the RCC PLL registers; it replaces the assumed 216 MHz for every us conversion unless `--clock-mhz` is given. Flash 4278/4352, SRAM 2436/4096, 14 hooks validated. |
| **Documentation**  | `docs/RECOVERY.md`, `docs/FUN60_PRO.md`, `docs/RAPID_TRIGGER_DEADZONE.md` | **DONE** | Documented PCB `BOOT1`↔`J1` Pin 1 (`3.3V`) Artery DFU recovery, corrected hook analysis, noise-hardening changes, and open missed-input report. |

---

## 5. Usage & Verification Guide

### Configuring Standard Rapid Trigger
```bash
# Run calibration first after flashing (flashing resets config)
iot_driver calibrate --rest-only

# Set Standard RT: 0.50mm actuation, 0.20mm sensitivity, 0.50mm release
iot_driver set-rt standard 0.5 0.2 0.5

# Toggle between Standard RT (traditional) and Continuous RT (stock CRT)
iot_driver rt-flavour traditional
iot_driver rt-flavour continuous
```

### Benchmarking Loop Latency
```bash
# Run on-device 216MHz hardware cycle profiling
iot_driver bench
```
Verified on hardware (`MONSMOD v1 [standard_rt, turbo]`): `12,401.0 Hz` effective scan rate (`80.64 µs` average sweep period).

---

## 6. Engine state (December 2026)

- **Three RT flavours** via `0x1F`/`0x9F`:
  - `0` bounded (default): `IDLE → PRESSED → HELD`. Release when travel leaves
    the actuation band (`act − hyst`), then keep RT disarmed until a real
    re-press past actuation. Hysteresis is the configured sensitivity clamped
    to 0.05–0.50 mm.
  - `1` continuous and `2` relative both pass through to the stock engine: it
    already tracks a per-key reference depth with separate press/lift
    sensitivities. The patch no longer overlays its own relative engine (the
    earlier one was removed as redundant), so the two values are distinct only
    as labels/UI state today.
  - All three values persist across a reboot. The boot path used to mask the
    stored value with one bit, so `2` came back as `0` (bounded).
- **Second code region**: large/cold handlers can live at `0x08020000`
  (`.text2`), inside the app region the bootloader erases and before config at
  `0x08028000`. This removed the 4 KB patch-hole ceiling.
- **ADC filter tier** follows accumulated movement: slow deliberate presses
  reach the faster EMA tiers instead of being smoothed as noise. Above 60
  counts of accumulated movement the two newest samples are averaged directly
  (monotonic guard), which removes the trimmed-mean lag on real press/release
  edges while keeping a lone ADC spike out of the fast path.
- **NVS writes are deferred** to an idle pass, removing the flash-erase input
  stall when changing Turbo / RT flavour / Priority Scan.
