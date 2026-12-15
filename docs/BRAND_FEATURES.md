# Cross-brand feature research

What Wooting, ASUS ROG, Akko/MonsGeek and the other RY5088 rebrands expose,
compared with this driver. This is a feature-class comparison, not a
per-SKU specification.

Legend: **●** commonly supported, **◐** partial or model-specific, **?** not
verified, **–** not a feature of that family.

## Matrix

| Feature | Wooting | ASUS ROG | Akko / MonsGeek | This driver |
|---|---|---|---|---|
| Analog key values | ● | ● (HE models) | ● | ● analog SDK + Wooting plugin |
| Per-key actuation | ● | ● | ● | ● web/CLI |
| Rapid Trigger | ● | ● | ● | ● bounded / continuous / relative |
| Per-key RT sensitivity | ● | ● | ● | ● |
| Continuous RT (full-travel re-fire) | ● | ● | ● | ● flavour 1 |
| DKS (dynamic keystroke) | ● | ● | ● | ● editor |
| Mod-Tap | ● | ● | ● | ● editor |
| Toggle (hold / dots) | ● | ● | ● | ● |
| SOCD / SnapTap | ● | ● (“Speed Tap”) | ● | ● |
| Gamepad / analog output | ● | ● | ◐ | ● web mapper + joystick crate |
| Onboard profiles | ● | ● | ● (“Onboard 1-4”) | ● 4 profiles |
| Layers + Fn table | ● | ● | ● | ● 4 keymatrix + Fn Win/Mac |
| Macros | ● | ● | ● | ◐ text/frame editor, mouse buttons/wheel, web + onboard key recording (onboard built, unflashed) |
| Per-key RGB | ● | ● | ● | ● frames, presets, image import |
| Light effect library | ● | ● | ● | ◐ global effect list + per-device filtering; exact vendor set partial |
| Screen / OLED / TFT | ◐ | ◐ | ◐ | ◐ image, animation, clock, system info; menu missing; hardware unverified |
| Audio-reactive lighting | ● | ● | ● | ● web mic visualizer + CLI/TUI |
| Web configurator | ● | ● | ● | ● local web UI |
| Analog SDK | ● | – | – | ● |
| Profile import/export | ● | ● | ● | ● Wooting import/export + JSON backup/restore |
| Calibration | ● | ● | ● | ● rest/max + latch |
| Per-key deadzones | ● | ● | ◐ | ● bottom + top |
| Polling-rate control | ● | ● | ● | ● (HS USB is already 8 kHz) |
| Hot-swap / Axis Type | ◐ | ◐ | ● | ● `0xFC`, hardware-verified |
| Side lighting | – | ◐ | ● | ● code; no hardware test |
| Battery status | ● | ● | ● | ● dongle/BLE; wired reports full |

## Candidate features, ranked

Implemented this session: **web audio-reactive lighting** (Lighting tab +
`/api/audio-viz`), **mouse buttons/wheel in the macro editor**, **web macro
recording** (capture key events with timestamps into frames),
**Wooting-format profile export** (re-importable JSON download), and
**onboard macro recording** (DWT-timed matrix edges stored in the patch,
imported into the editor; built but not yet flashed).

Remaining candidate:

1. **Screen menu editor** — blocked: the vendor bundle has no implementation
   of `setScreenMenu`, and screen writes still need hardware validation.

## Firmware findings still open

- Benchmark clock: measured at ~216.36 MHz over a host-timed window; the
  firmware image itself has no clock constant.
- Watchdog shallow-hold: baseline-aware fix is built and model-verified, but
  needs a physical 0.15 mm hold after flashing.
- GET_MACRO stride: firmware limitation; an opt-in half-index workaround exists.
- Progress-table zeroing: the stock table zeroes entries below 0.20 mm; the
  latch reset still writes that table (open question).
