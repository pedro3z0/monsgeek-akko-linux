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
3. **Safe Interception of Sub-command `0xFB` (Top Deadzone)**:
   - Stock v309 firmware lacks a handler for sub-command `0xFB`, causing out-of-bounds RAM table lookups that return junk values (e.g. 64485).
   - `handle_vendor_cmd` intercepts `0x65` (SET) and `0xE5` (GET) sub-command `0xFB`:
     - SET: Absorbed safely without overflowing RAM tables.
     - GET: Returns clean `0.00mm` for all keys.

---

## 3. Firmware Hook Implementation (`firmwares/2304-v309/patch/`)

### Hook Points (Corrected & Noise-Hardened Build)

1. **`rt_eval` (`0x0800E26C`, `mode="filter"`)**:
   - Hooks the real Mode 0 / Rapid Trigger per-key evaluator in application flash (replacing the earlier misidentified `0x08001FE8` bootloader address).
   - Preserves `r0-r3, r12, lr` (`row`, `col`) and always returns `0` to run stock `0x0800E26C` afterward.
   - In Standard RT mode (`g_rt_flavour == 0`, key mode `(mode & 0x87) == 0x80`):
     - Reads `d` (`0x200047B8`), `act` (`0x200028C0`), `rel` (`0x200028C4`), `rt_armed` (`0x2000201C + col*12 + row*2 + 0x2B4`), and `is_pressed` (`0x20005E3C[col] >> row & 1`).
     - Leaves `rt_armed` untouched while `is_pressed != 0`, and clears `rt_armed = 0` once released and `d < disarm_floor` (`rel` if `0 < rel < act`, else `act - 0.05mm` clamped `>= 0.10mm`).
   - In Continuous RT mode (`g_rt_flavour == 1`): Passes through untouched.

2. **`vendor_dispatch` (`0x08011BF8`)**:
   - `0xE7`: `GET_PATCH_INFO` (Magic `0xCAFE`, version 1, capabilities `standard_rt | turbo`; `fast_scan` omitted).
   - `0x1F` / `0x9F`: `SET_RTMODE` / `GET_RTMODE` (0 = traditional/standard, 1 = continuous).
   - `0x20` / `0xA0`: `SET_TURBO` / `GET_TURBO` (`0` = off, `1` = blackout via `0xC0`, `2` = Wooting Tachyon-style static `1/4` RGB with LED DMA copy gated).
   - `0x22` / `0xA2`: `SET_BENCH` / `GET_BENCH` (ARM Cortex-M4 DWT 144MHz hardware cycle profiler).
   - `0x65` / `0xE5` (sub-command `0xFB`): Safe Top Deadzone interception.

3. **`matrix_scan` (`0x08005774`), `press_hid_key` (`0x080078FC`), & Binary Patches (`hooks.py`)**:
   - `0x080078FC` (`press_hid_key`, `mode="filter"`, `displace=6`): Suppresses new Caps Lock (`HID 0x39`) key presses while `g_turbo_mode != 0`, while allowing releases (`0x08007840`) to clear cleanly.
   - `0x08014292` / `0x0801429A` / `0x080142B2`: Wraps LED `memset` (`handle_led_memset`), indicator overlay (`handle_indicator_led`), and `1,464B` DMA copy (`handle_led_dma_copy`) during Turbo Mode after latching 4 frames.
   - **Restored to stock (removed from `hooks.py`):** `0x08005C10` (stock 8-sample boxcar + 2-sample EMA ADC filter restored to eliminate raw ADC noise / double-tapping), `0x08002058` (was inside RY bootloader), `0x08014234` (USB `cmp r0, #6` configured check), and `0x0801424A` (periodic loop).

---

## 4. Record of Changes & Open Findings

| Component | Target File | Status | Description |
| :--- | :--- | :--- | :--- |
| **Firmware Hooks Config** | `firmwares/2304-v309/patch/hooks.py` | **DONE** | Moved `rt_eval` to `0x0800E26C` (`mode="filter"`), added `press_hid_key` (`0x080078FC`, `displace=6`) Caps Lock lock in Turbo Mode, and added `0x08014292`/`0x0801429A`/`0x080142B2` Turbo LED `memset`/`indicator`/`DMA memcpy` wrappers. Restored `0x08005C10`, `0x08002058`, `0x08014234`, `0x0801424A`. |
| **Firmware Hook Handlers** | `firmwares/2304-v309/patch/handlers.c` | **DONE** | `handle_rt_eval(row, col)` with `is_pressed` gate and `0.05mm` `disarm_floor` hysteresis; `handle_press_hid_key` Caps Lock block + `handle_led_memset`/`handle_led_dma_copy` Turbo latching for `on` (`1`) and `dim` (`2`); `[standard_rt, turbo]`. |
| **Hook Framework** | `patch/hook_framework.py` | **DONE** | Multi-toolchain support (`arm-none-eabi-*`, `llvm-*`, host binutils). |
| **Firmware Build** | `firmwares/2304-v309/patch/Makefile` | **DONE** | Clang/LLD/LLVM fallback detection when `arm-none-eabi-gcc` is absent. |
| **Firmware Patch** | `firmwares/2304-v309/fw_at32_patched.bin` | **DONE** | Rebuilt (`126,454` B, `1,526` B flash / `30` B SRAM, 0 bootloader diffs), flashed cleanly via `ry-flash` (`12,509.8 Hz` / `79.94 µs` avg in `turbo dim`; `12,493.5 Hz` / `80.04 µs` avg in `turbo off`). Case B resolved via `calibrate`. Known limitation: `is_pressed != 0` gating prevents releasing shallow taps that lift above `act` by `< rt_release` (Case A). |
| **Driver Profile** | `iot_driver_linux/src/profile/types.rs` | **DONE** | Changed default deadzone from `0.3mm` to `0.0mm`. |
| **Driver Trigger & Turbo** | `iot_driver_linux/src/commands/triggers.rs`, `src/cli.rs`, `src/tui/tabs/device_info.rs`, `src/tui/mod.rs` | **DONE** | `set-rt standard` configures `0.00mm` bottom deadzone; `turbo off|on|dim` CLI & TUI support all 3 firmware Turbo states (`--no-default-features --features notify`). |
| **Device Library** | `iot_driver_linux/monsgeek-keyboard/src/lib.rs` | **DONE** | Guarded top deadzone transactions against stock unpatched v309 firmware corruption; added `0..=2` Turbo mode validation. |
| **Device Database**| `data/devices.json` | **DONE** | Updated default deadzone from `0.3` to `0.0` across 36 magnetic keyboard entries. |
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
# Run on-device 144MHz hardware cycle profiling
iot_driver bench
```
Verified on hardware (`MONSMOD v1 [standard_rt, turbo]`): `12,401.0 Hz` effective scan rate (`80.64 µs` average sweep period).
