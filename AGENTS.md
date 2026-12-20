# AGENTS.md — MonsGeek/Akko Linux Driver (RY5088)

> Target board: **MonsGeek FUN60 Pro (wired Hall)**, VID `0x3151` / PID `0x502d`, **dev_id 2304**, firmware **v309** (AT32F405RCT7, 0.01 mm travel units, raw = mm × 100).
> Patched firmware lives at `firmwares/2304-v309/fw_at32_patched.bin`.

## 1. Project layout (relevant folders)

| Path | Purpose |
|------|---------|
| `firmwares/2304-v309/` | FUN60 Pro v309 firmware: `fw_at32.bin` (stock), `fw_at32_patched.bin` (patched), `patch/` (hook source) |
| `firmwares/2304-v309/patch/` | Patch source: `handlers.c` (RT/vendor/matrix-scan hooks), `hooks.py` (hook config + binary patches), `Makefile`, `patch.ld`, `hooks_gen.S`, `hook.elf`, `hook.bin` |
| `patch/hook_framework.py` | Shared Thumb-2 hook framework (repo root) |
| `iot_driver_linux/` | Rust userspace driver/CLI/TUI/gRPC (`cargo run -- <cmd>`) |
| `iot_driver_linux/src/flash.rs` | RY bootloader HID-DFU flash engine |
| `iot_driver_linux/src/cli.rs` | CLI: `firmware flash <file> --yes`, `set-rt`, `rt-flavour`, etc. |
| `docs/RAPID_TRIGGER_DEADZONE.md` | RT architecture + change record |
| `docs/FUN60_PRO.md` | Model-specific verified notes |
| `tests/scripts/` | Shell-based integration tests |
| `ry5088-flasher/` (sibling project) | `ry-flash` binary: `ry5088-flasher/flasher/target/release/ry-flash` |
## 2. How the firmware patch is built & applied (this project's core fix)

The patch fixes Rapid Trigger key chatter during multi-key typing:

1. **Actuation-point lookup** (`handlers.c`): `act` was read from `s + 0x1A`, which is the *upper 16 bits of depth* (always 0 because depth is 0–400). This made `d < act` never true, so the Standard RT disarm never ran and the stock CRT re-fire logic ran on every key → chatter. Fixed by reading the real per-key actuation threshold from the SRAM table:
   - low byte: `0x2000101C + 0x38b5 + key_idx`
   - high byte: `0x2000101C + 0x3935 + key_idx`
   - via `get_actuation_point(key_idx)`. If `act == 0` (no valid SRAM entry), the hook passes through to stock.

2. **Per-key RT state machine with hysteresis** (`handlers.c`): 3-state machine (IDLE → PRESSED → DISARMED → IDLE) stored in patch BSS, with 0.20mm hysteresis band (`RT_HYST = 20` counts):
   - **IDLE** (at rest, d ≤ 4): does NOT disarm; rearms and lets stock fire on press (`d >= act`).
   - **PRESSED** (d >= act): stock CRT handles firing. Stays PRESSED through the hysteresis band (`d ∈ [act-HYST, act)`), so noise dips don't disarm a held key.
   - **DISARMED** (d < act - HYST): clears armed mask, skips stock CRT entirely. Re-arms **only on full release** (`d <= 4`) — no quick re-arm on `d >= act`. Column-switch noise during multi-key typing can make a held key's reading transiently dip; re-arming immediately would cause key-up/key-down chatter, so full release is required before the key can fire again.
   - Hysteresis prevents column-switch transients from causing brief dips below actuation that produce key-up/key-down chatter.

3. **Binary patch `0x08002058` reverted `blo` → stock `bls`** (`hooks.py`): the earlier `blo` made the downward RT path hypersensitive to column-switch transients; stock `bls` exits the loop on threshold-equal noise.

4. **Calibration latch (`0xA3 GET_CAL_LATCH`, capability bit 11)**: stock `GET_MULTI_MAGNETISM` sub `0xFE` is a *live* depth table whose entries are zeroed below 20 counts (0.20 mm), so a released key reads 0 and a host-side progress meter can never reach 60/60. The patch mirrors the stock progress table (`0x200020D8`, 84 × u16) into patch BSS, samples it on every scan exit while max-cal is active (`0x20002919`), and serves per-key peaks 32 keys/page. Stock `0xFE` is untouched so the vendor app keeps working. `0x1E` resets the latch and otherwise passes through. Capability bit 12 (`bench_hist`) adds a log2 pass-period histogram on `GET_BENCH` page 1, bit 13 (`bench_in_lat`) adds press-edge→USB-IN latency counters on page 2, bit 14 (`bench_col`) adds per-column scan-body maxima on page 3 and bit 15 (`bench_perf`) adds per-handler cycle attribution on page 4, so the built mask is `0xFE80`; a device flashed with the earlier image reports `0x0E80`.

5. **Raw ADC diagnostic (`0xA4 GET_RAW_ADC`)**: returns the newest 8 unfiltered samples from one key's ADC ring (`[col,row]` → 8 LE u16), exposed by `monsgeek-web raw-adc <key> --repeat N`. Read-only; use it to measure noise and baseline drift before changing the filter or calibration.

**Build (clang/LLVM path, no ARM GCC needed):**
```bash
cd firmwares/2304-v309/patch
make clean && make          # builds hook.elf + hook.bin
make patch                  # splices into fw_at32_patched.bin
```
Outputs: `hook.elf`, `hook.bin`, `../fw_at32_patched.bin`. Verify with `python3 hooks.py validate`.

## 3. Flashing the patched firmware (ry5088-flasher)

Use the sibling `ry-flash` tool (pre-built). It is variant-safe: reads `dev_id`, refuses mismatched images, and verifies re-enumeration.

All paths below are relative to this repo root (`$REPO_ROOT`, the directory containing this `AGENTS.md`). Derive them at runtime rather than hardcoding:

- Patched image: `$REPO_ROOT/firmwares/2304-v309/fw_at32_patched.bin`
- Stock image:   `$REPO_ROOT/firmwares/2304-v309/fw_at32.bin`
- ry-flash binary: `$REPO_ROOT/../ry5088-flasher/flasher/target/release/ry-flash` (sibling project)

```bash
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")/.." && pwd)"  # or set manually to this repo root
RYFLASH="$REPO_ROOT/../ry5088-flasher/flasher/target/release/ry-flash"
FW_PATCHED="$REPO_ROOT/firmwares/2304-v309/fw_at32_patched.bin"

# 1) Read-only identify (safe, no device changes)
$RYFLASH --detect --json

# 2) Flash the patched image (DANGEROUS — overwrites firmware; wipes app config)
$RYFLASH --image "$FW_PATCHED" --arm --json

# 3) Confirm device is back in normal mode
$RYFLASH --detect --json
lsusb | grep 3151   # expect 3151:502d MonsGeek Keyboard
```

The device is normally `3151:502d`; during flash it enters RY-DFU `3151:502a`.

Expect `{"flashed":true,"match":true,"post_dev_id":2304,"ok":true}`. After flashing, actuation + calibration must be re-set in the app (config is wiped by the bootloader).

**Do not** flash a different dev_id's image — it breaks key-scan. Recovery ladder if stuck: normal mode → `ry-flash --auto --arm`; RY-DFU `3151:502a` → `ry-flash --image <stock> --arm`; ROM-DFU `2e3c:df11` → `dfu-util`.

## 4. Key testing protocol — SPECIFIC KEYS ONLY (mandatory)

> **Constraint:** Never set or sweep configurations across the entire key matrix/keyboard. All configuration changes and all validation tests must target **specific, individual keys only**.

### Why
The fix is per-key (actuation is read per `key_idx` from the SRAM table). Testing must be scoped to single keys so a regression on one key cannot be masked by whole-matrix settings, and so chatter on a specific key is attributable to that key's actuation lookup, not a global mode change.

### Allowed (single-key scope)
- Read/set **one key's** actuation point, release point, sensitivity via per-key vendor transactions.
- **Deadzone**: configurable per key via `set_magnetism_simple` (BOTTOM_DEADZONE=0x06, TOP_DEADZONE=0xFB subcommands per `key_idx`), though the CLI currently exposes only global `set-bottom-deadzone` / `set-top-deadzone`. Setting deadzone to 0 is required for clean RT testing. Global deadzone 0 covers all keys including WASD.
- Probe **one key's** depth reports (`GET_MAGNETISM_REPORT` / vendor travel report) while pressing only that key.
- Verify **one key's** press → release → re-press behavior (no chatter) in isolation.
- Confirm `d < act` disarms for that single key: press past actuation, lift above actuation, confirm release; then tap lightly and slam hard on that same key only.

### Forbidden
- Do **not** run `set-rt` / deadzone / polling-rate commands that apply to the whole keyboard.
- Do **not** enable Rapid Trigger globally across all keys at once.
- Do **not** sweep actuation values across the full matrix.
- Do **not** hold multiple keys simultaneously during basic single-key validation (multi-key typing is the failure mode to fix *after* single-key behavior is confirmed per key).

### Validation sequence per key
1. With only that key engaged, read depth `d` at rest (should be ~0, clamped < 4 counts).
2. Press slowly past the configured actuation `act` (e.g. 80 counts = 0.80 mm); confirm key registers once.
3. Lift above `act`; confirm `d < act` disarms RT (key releases, no re-fire).
4. Light tap and hard slam on that same key only; confirm no double-trigger / chatter.
5. Move to the next specific key; repeat. Do not carry a global config between keys.

## 5. Rust driver commands (single-key scoping reminders)

Build/run from `iot_driver_linux/`:
```bash
cd iot_driver_linux
cargo run --release -- info              # identify board (dev_id/version)
cargo run --release -- firmware validate $REPO_ROOT/firmwares/2304-v309/fw_at32_patched.bin   # dry-run validate only
```

Always build `monsgeek-web` in release mode (`cargo build --release -p monsgeek-web`); debug builds are for tests only. On Windows with the pinned MSVC toolchain use `rustup run stable-x86_64-pc-windows-gnullvm cargo build --release -p monsgeek-web`.
Trigger/magnetism commands (`set-rt`, `set-actuation`, etc.) are **global** — do not use them for validation. Use per-key vendor transactions only, targeting one `key_idx` at a time.

## 6. Safety rules

- **IMPORTANT:** Avoid reading from `/dev/hidraw*` directly — it locks tool processes. Use the driver/ry-flash HID API instead.
- **IMPORTANT:** Do not print full device paths in `printf` (agents may speculatively read them).
- Flashing overwrites firmware and wipes app config. Always `--detect` first and confirm `dev_id == 2304` before `--arm`.
- Keep a known-good stock image handy: `firmwares/2304-v309/fw_at32.bin` (or re-fetch via `ry-flash --fetch 2304`).
- The bootloader preserves Hall calibration at `0x08032000` but wipes app config; re-calibrate per-key after flashing.
- Do not run multi-key hold-down tests until single-key behavior is confirmed on each tested key.

## 7. Key files touched by the RT-fix commit

- `firmwares/2304-v309/patch/handlers.c` — `get_actuation_point()`, SRAM-table actuation lookup, armed-only disarm
- `firmwares/2304-v309/patch/hooks.py` — `0x08002058` binary patch reverted to stock `bls`
- `firmwares/2304-v309/fw_at32_patched.bin` — rebuilt patched image (flashed to device)
- `docs/RAPID_TRIGGER_DEADZONE.md` — change record updated (SRAM-table lookup, `bls` revert, armed-only disarm)
- `docs/FUN60_PRO.md` — §8 table corrected (armed-mask only, SRAM-table actuation, not `s + 0x1A`)
- `AGENTS.md` — this file

## 8. Current state (December 2026)

- **RT engine** (patch, `0x1F`/`0x9F` = `SET_RTMODE`/`GET_RTMODE`): three flavours.
  `0` bounded (default) is the 3-state `IDLE → PRESSED → HELD` machine; the
  hysteresis band comes from the configured RT sensitivity (clamped
  0.05–0.50 mm) and a released key stays disarmed until a real re-press past
  actuation. `1` continuous and `2` relative both pass through to the stock CRT
  engine, which already does relative press/lift tracking (the patch's own
  relative engine was removed as redundant). All three values persist across a
  reboot via `cfg_nvs_rt_flavour`. The web UI, `rt-flavour` and the TUI expose
  all three on patched firmware; `get_rt_flavour` masks 2 bits.
- **Patch layout**: code spans `.text` (0x0801E700–0x0801F7FF), `.text2`
  (0x08020000+, the erased gap inside the app region before config at
  0x08028000), and the stock holes `.cold_adc`, `.dead_exit`, `.dead2`.
  `hooks.py` splices all of them; `.text2` is padded with 0xFF to its offset.
- **ADC filter**: 4-sample trimmed mean plus an adaptive EMA whose tier follows
  accumulated same-direction movement, not the instantaneous sample delta.
- **Config NVS saves are deferred** to an idle scan pass so a flash page erase
  cannot swallow a keystroke.
- **Host additions**: `monsgeek-analog` (seqlock analog table + C ABI),
  `monsgeek-analog-wooting` (Wooting Analog SDK plugin), and web gamepad
  mapping (per-key bindings, persisted to the config dir).
- **Top deadzone** (`0xFB`): the patch keeps a per-key table and clamps depth
  to zero below it with Schmitt hysteresis (enter at `dz`, leave above `dz+2`;
  values above pass unchanged). The clamp runs in the depth-dispatch hook
  (`0x0800DF18`) before the key mode is chosen, so normal keys, RT and SnapTap
  all honour it. Verified `0 -> 0.10 -> 0` mm. The web key inspector edits it
  per key next to the bottom deadzone.
- **Web UI feature editors**: DKS, Mod-Tap and Toggle live in the Advanced Key
  Features card on the main page (`/api/dks`, `/api/modtap`); the Fn table is
  summarized there and edited in the Layers tab, with fixed stock entries
  locked. `WASD -> Arrows` is a layer action, not a firmware option.
- **Wooting importer**: fetches a profile code server-side and imports per-key
  actuation/RT, remap, Mod-Tap, SOCD, DKS and Toggle. The 60HE uses a validated
  position table; other models are matched through the profile's own remap
  (exact for unmodified keys), and remap itself is only imported on the 60HE.
  RGB and gamepad are not imported.
- **Shallow-actuation guidance**: rest is ~0.06 mm and the firmware rest gate is
  0.10 mm, so actuation below ~0.15 mm sits inside the noise band and can cause
  phantom or stuck keys. A top deadzone shifts the zero (if it covers the rest
  offset) but does not add margin above actuation. Prefer actuation >= 0.2 mm,
  recalibrate rest/max after flashing, and use RT with a real hysteresis band
  rather than 0.1 mm fixed actuation.
- **Benchmark telemetry** (patch `0xA2`, capability bits 12-15): `GET_BENCH`
  pages 0-6 cover pass-period min/max/avg/jitter, log2 percentiles,
  press→IN latency split by the post path, per-column cost and pass counts,
  per-handler cost, USB IN and post-tick waits, ISR brackets and the decoded
  HCLK. `docs/LATENCY_RESEARCH.md` records the method and the measured FUN60
  results; `scripts/latency_budget.py` composes the verified models.
