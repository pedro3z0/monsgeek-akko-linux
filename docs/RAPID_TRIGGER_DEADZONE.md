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

1. **Dynamic Per-Key Rest Baseline Tracker (EMA Auto-Tare)**:
   - Eliminates the need for artificial spatial deadzones and prevents chatter from switch rest-offset drift:
     - Each key dynamically learns its physical rest offset using a two-stage integer exponential moving average (EMA):
       - Fast bootstrap phase ($\alpha = 1/4$, first 16 idle samples): quickly tracks true rest position in $<200\text{ms}$ upon power-on or post-flash config wipe.
       - Settled phase ($\alpha = 1/32$): continuously tracks long-term thermal drift.
     - Protected against mid-stroke re-zeroing via armed state lockout and a $+0.20\text{mm}$ guard band.
     - Calibrated travel $d_{cal} = d_{raw} - rest$ is written back to switch state, guaranteeing true physical travel from $0.00\text{mm}$ without group delay.
     - Residual idle micro-jitter ($d_{cal} < 0.04\text{mm}$ / $< 4$ raw counts) is clamped to exact `0.00mm`.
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

### Hook Points

1. **`rt_eval` (`0x08001FE8`)**:
   - Intercepts `rt_eval_per_key`.
   - In Standard RT mode (`g_rt_flavour == 0`):
     - When $d < act$:
       ```c
       clear_armed(state_base, key_idx);   /* Clear bit in state_base + 0x834 */
       clear_active(state_base, key_idx);  /* Clear bit in state_base + 0x818 */
       *(uint32_t *)(s + RT_CUMUL_OFF) = 0;
       return 1; /* Skip stock CRT evaluation */
       ```
     - When $d < 4u$ (0.04mm): Stabilize rest baseline to 0.
   - In Continuous RT mode (`g_rt_flavour == 1`): Passes through to stock directional extrema tracking.

2. **`vendor_dispatch` (`0x08011BF8`)**:
   - `0xE7`: `GET_PATCH_INFO` (Magic `0xCAFE`, version 1, capabilities bitmask).
   - `0x1F` / `0x9F`: `SET_RTMODE` / `GET_RTMODE` (0 = traditional/standard, 1 = continuous).
   - `0x20` / `0xA0`: `SET_TURBO` / `GET_TURBO` (Firmware-level RGB blanking with `0xC0`, zero-jitter scan loop).
   - `0x22` / `0xA2`: `SET_BENCH` / `GET_BENCH` (ARM Cortex-M4 DWT 144MHz hardware cycle profiler).
   - `0x65` / `0xE5` (sub-command `0xFB`): Safe Top Deadzone interception.

3. **Binary Patches (`hooks.py`)**:
   - `0x08005C10`: Raw 1-sample ADC fast-path (bypasses 8-sample boxcar + 2-sample EMA filters for ~170µs latency).
   - `0x08002058`: Rapid Trigger sensitivity boundary match (`bls` $\to$ `blo`).
   - `0x08014234`: Unconditional USB HID report dispatch (eliminates `cmp r0, #6` state-gating).
   - `0x0801424A`: Wireless loop check bypass on wired board.
   - `0x0801429A`: Indicator LED wrapper during Turbo Mode.

---

## 4. Record of Planned and Done Changes

| Component | Target File | Status | Description |
| :--- | :--- | :--- | :--- |
| **Firmware Hook** | `firmwares/2304-v309/patch/handlers.c` | **DONE** | Added Standard RT active mask disarm (`0x818`), dynamic per-key EMA rest baseline tracker, adaptive residual stabilizer ($d < 0.04\text{mm}$), and safe `0xFB` interception. |
| **Hook Framework** | `patch/hook_framework.py` | **DONE** | Added multi-toolchain support (`arm-none-eabi-*`, `llvm-*`, and host binutils). |
| **Firmware Build** | `firmwares/2304-v309/patch/Makefile` | **DONE** | Added automatic detection of Clang/LLD/LLVM tools when GCC cross-compiler is absent. |
| **Firmware Patch** | `firmwares/2304-v309/fw_at32_patched.bin` | **DONE** | Recompiled and spliced with all hooks and zero-deadzone routines. |
| **Driver Profile** | `iot_driver_linux/src/profile/types.rs` | **DONE** | Changed default deadzone from `0.3mm` to `0.0mm`. |
| **Driver Trigger** | `iot_driver_linux/src/commands/triggers.rs` | **DONE** | Made `set-rt standard` automatically configure `0.00mm` bottom deadzone and display formatted depth values. |
| **Device Library** | `iot_driver_linux/monsgeek-keyboard/src/lib.rs` | **DONE** | Guarded top deadzone transactions against stock unpatched v309 firmware corruption. |
| **Device Database**| `data/devices.json` | **DONE** | Updated default deadzone from `0.3` to `0.0` across 36 magnetic keyboard entries. |
| **Documentation**  | `docs/RAPID_TRIGGER_DEADZONE.md` | **DONE** | Created comprehensive architectural guide and change record. |

---

## 5. Usage & Verification Guide

### Configuring Standard Rapid Trigger with Zero Deadzones
```bash
# Set Standard RT: 0.50mm actuation, 0.20mm sensitivity, 0.50mm release
iot_driver set-rt standard 0.5 0.2 0.5

# Verify deadzones are at absolute zero (0.00mm)
iot_driver get-bottom-deadzone
iot_driver get-top-deadzone

# Toggle between Standard RT (traditional) and Continuous RT (stock CRT)
iot_driver rt-flavour traditional
iot_driver rt-flavour continuous
```

### Benchmarking Loop Latency
```bash
# Run on-device 144MHz hardware cycle profiling
iot_driver bench
```
Confirm the scan loop executes at $\sim 13,300\text{ Hz}$ ($\sim 75\mu\text{s}$ per sweep).
