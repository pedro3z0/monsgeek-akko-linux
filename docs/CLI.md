# CLI Reference

Complete command reference for `iot_driver`.

## Global Flags

These flags work with any command:

| Flag | Description |
|------|-------------|
| `--monitor` | Enable transport monitoring (prints all HID commands/responses) |
| `--file <FILE>` | Use pcap file instead of real device (passive replay) |
| `--hex` | Show raw hex dump alongside decoded output |
| `--filter <FILTER>` | Filter output: `all`, `events`, `commands`, or `cmd=0xNN` |
| `--all` | Include standard HID reports (keyboard, consumer, NKRO) |

**Examples:**
```bash
iot_driver --monitor info           # Trace HID traffic while getting info
iot_driver --file capture.pcap      # Replay pcap file (no device needed)
iot_driver --hex --filter cmd=0x87 led  # Show 0x87 commands in hex
```

## Key selectors

Commands that take keys (`set-key-trigger`, `set-snaptap`, `set-modtap-time`,
`dks`, `remap`, `keymatrix`) accept any of these, comma-separated to address
several at once:

| Form | Means |
|------|-------|
| `A`, `RShift`, `comma` | the key with that name **on the board you have connected** |
| `#9` | matrix position 9 — for keys this board has no name for |
| `0..9` | positions 0 through 9 |
| `alpha`, `digit`, `alnum` | every letter / digit / both |
| `modifier`, `function`, `nav`, `punct`, `special`, `all` | by class |
| `!RShift` | subtract the match (only useful combined with a class) |

Names are matched against the connected board's own layout, so `RShift` is your
board's RShift. This matters: the built-in fallback table is the M1 V5 TKL
layout, where `RShift` sits at position 82 — on a 60% board it is at 76, and
silently using the wrong one would configure the wrong key. A name the board
does not have is an error (with the class list attached), never a guess; use
`#N` when you mean a specific position.

Punctuation that is awkward in a shell has a name: `comma`, `period`/`dot`,
`slash`, `backslash`, `minus`/`dash`, `equal`, and the bracket/quote keys.

## Query Commands

Commands that read device state without modifying it.

### info

Get device ID and firmware version.

```bash
iot_driver info
```

**Aliases:** `version`, `ver`, `v`

### profile

Get current profile (0-3).

```bash
iot_driver profile
```

**Aliases:** `prof`, `p`

### led

Get LED settings (mode, brightness, speed, color).

```bash
iot_driver led
```

**Aliases:** `light`, `l`

### debounce

Get debounce time in milliseconds.

```bash
iot_driver debounce
```

**Aliases:** `deb`, `d`

### rate

Get polling rate in Hz.

```bash
iot_driver rate
```

**Aliases:** `poll`, `hz`

### options

Get keyboard options (OS mode, Fn layer, anti-mistouch, RT stability, WASD swap).

```bash
iot_driver options
```

```
Keyboard Options:
  OS Mode:        0 (Windows)
  Fn Layer:       1
  Anti-Mistouch:  OFF
  RT Stability:   0 ms (level 0/5)
  WASD Swap:      OFF
```

**Aliases:** `opts`, `opt`, `o`

### features

Get supported features and precision.

```bash
iot_driver features
```

**Aliases:** `feat`, `f`

### benchmark

Run the hardware DWT profiler on MONSMOD-patched firmware: scan rate, jitter,
scan/post-scan split, pass-period percentiles, per-column and per-handler cost,
press→IN latency, ISR durations, post-tick wait and the decoded HCLK.

```bash
iot_driver benchmark        # 2 s (default)
iot_driver benchmark -d 5   # 5 s
```

**Aliases:** `bench`

### sleep

Get sleep time settings (idle + deep sleep for BT and 2.4GHz).

```bash
iot_driver sleep
```

**Aliases:** `s`

### all

Show all device information.

```bash
iot_driver all
```

**Aliases:** `a`

### battery

Get battery status (for 2.4GHz wireless dongles).

```bash
iot_driver battery           # Normal output
iot_driver battery -q        # Quiet (percentage only)
iot_driver battery -w        # Watch mode (updates every 1s)
iot_driver battery -w 5      # Watch mode (updates every 5s)
iot_driver battery --vendor  # Use vendor HID (skip kernel power_supply)
iot_driver battery --hex     # Show full vendor response
```

**Aliases:** `bat`, `b`

## Set Commands

Commands that modify device settings.

### set-profile

Set active profile.

```bash
iot_driver set-profile 1    # Profile 0-3
```

**Aliases:** `sp`

### set-debounce

Set debounce time in milliseconds.

```bash
iot_driver set-debounce 5   # 0-50 ms
```

**Aliases:** `sd`

### set-rate

Set polling rate.

```bash
iot_driver set-rate 8000    # 8kHz
iot_driver set-rate 1000hz  # 1kHz
iot_driver set-rate 1k      # 1kHz
```

Supported: 125, 250, 500, 1000, 2000, 4000, 8000 Hz

**Aliases:** `sr`, `setpoll`

### set-led

Set LED mode and parameters.

```bash
iot_driver set-led <mode> [brightness] [speed] [r] [g] [b]
```

- `mode`: 0-25 or name (`breathing`, `wave`, `rainbow`, etc.)
- `brightness`: 0-4 (default: 4)
- `speed`: 0-4 (default: 2)
- `r`, `g`, `b`: 0-255 (default: 255)

```bash
iot_driver set-led wave              # Wave mode, defaults
iot_driver set-led 4 4 3             # Mode 4, brightness 4, speed 3
iot_driver set-led constant 4 0 255 0 128  # Purple constant color
```

**Aliases:** `sl`

### set-sleep

Set sleep time settings.

```bash
iot_driver set-sleep --idle 2m --deep 28m        # Both BT and 2.4GHz
iot_driver set-sleep --idle-bt 3m                # BT only
iot_driver set-sleep --deep-24g off              # Disable 2.4GHz deep sleep
iot_driver set-sleep --uniform 2m,28m            # Set idle,deep for all
```

Values: seconds (`120`), minutes (`2m`), hours (`1h`), or `off`/`0`

**Aliases:** `ss`

### set-options

Set keyboard options. Only the flags you pass change — the rest are read back
from the keyboard first, since `SET_KBOPTION` carries the whole option set.

```bash
iot_driver set-options --wasd-swap on        # same toggle as Fn+W
iot_driver set-options --rt-stability 75     # ms, in 25 ms steps (0-125)
iot_driver set-options --anti-mistouch off --fn-layer 1
iot_driver set-options --os mac              # windows|mac|ios|android
```

Booleans accept `on`/`off`, `true`/`false`, `1`/`0`, `yes`/`no`.

Note: `--os` is accepted by the firmware but re-derived from the active
connection, so it does not stick over USB.

**Aliases:** `so`, `setopts`, `setopt`

### priority

Get or set the Priority Scan preset (MONSMOD firmware extension). Selected
columns are scanned more often while every other column keeps its background
sweep; 1-2 priority columns use a 1:1 schedule, more use 2:1. Hardware
measurements: ~13x target boost for 1 column, ~8x for 2, ~3.5x for 3, paid for
by the background columns.

```bash
iot_driver priority          # read current mode/mask
iot_driver priority off
iot_driver priority wasd     # FPS/WASD cluster
iot_driver priority moba
```

The `iot_driver` CLI currently requires Turbo to be enabled before a non-off
preset is accepted; `monsgeek-web priority` does not and also supports a custom
key list.

**Aliases:** `prio`, `priority-scan`, `set-priority`

### reset

Factory reset keyboard.

```bash
iot_driver reset
```

### calibrate

Run min + max calibration.

```bash
iot_driver calibrate
```

**Aliases:** `cal`

## Trigger Commands

Commands for per-key trigger settings.

### triggers

Show current trigger settings.

```bash
iot_driver triggers
```

**Aliases:** `gt`

### set-actuation

Set actuation point for all keys.

```bash
iot_driver set-actuation 2.0    # 2.0mm actuation point
```

**Aliases:** `sa`

### set-rt

Enable/disable Rapid Trigger, set its sensitivity, or write a standard
(non-continuous) RT mapping.

```bash
iot_driver set-rt on                        # Enable, 0.3mm sensitivity
iot_driver set-rt 0.2                       # Enable with 0.2mm sensitivity
iot_driver set-rt off                       # Disable Rapid Trigger
iot_driver set-rt standard 1.5 0.4          # Standard RT: see below
```

**`standard <actuation-mm> <sensitivity-mm>`** writes a traditional RT mapping
for every key: the release point is set to *actuation − sensitivity* (1.50/0.40
→ release 1.10), so the key fully un-arms and needs a real return before it can
re-fire. The vendor presets instead leave a much lower release point (1.50/0.50
at 0.40 sensitivity), which is the continuous variant where the key keeps
firing inside the band. RT itself is only the `0x80` flag; the behaviour comes
from this relationship. The values are derived from the *rounded* raw units, so
the printed release point is exactly what is stored, and inputs that would
leave no usable release point are refused rather than written.

**Aliases:** `rapid-trigger`, `rt`

### rt-flavour

Pick the Rapid-Trigger flavour on either firmware.

```bash
iot_driver rt-flavour                # show the current flavour
iot_driver rt-flavour traditional    # bounded: releases just under actuation, holds until re-press
iot_driver rt-flavour continuous     # CRT: stock relative engine
iot_driver rt-flavour relative       # peak/valley tracking with Schmitt re-arm (patched fw)
```

On custom (ry5088-flasher) firmware this flips the real engine switch
(`SET_RTMODE`/`GET_RTMODE`, opcode 0x1F/0x9F). Stock firmware has no such
switch — its engine is continuous by construction — so the flavour is read
from the travel table instead (traditional ⇔ release sits exactly one
sensitivity under actuation) and a write stores the equivalent mapping
(*press 1.50 / lift 1.10 or 0.50 / rt 0.40*), key by key through the same
per-key writes the vendor web app uses. The all-keys paged SET the board
silently drops is not used. Only keys that differ are touched, and the write
is read back after the firmware's ~2 s commit settle, so the report is the
table the board actually serves.

For true Standard Rapid Trigger (traditional bounded trigger zone), the keyboard can run the
patched firmware (`firmwares/2304-v309/patch/`), which disarms RT whenever travel
rises above actuation. See [docs/FUN60_PRO.md](FUN60_PRO.md) §6.

### set-release

Set release point for all keys.

```bash
iot_driver set-release 1.5     # 1.5mm release point
```

**Aliases:** `srl`

### set-bottom-deadzone

Set bottom deadzone for all keys.

```bash
iot_driver set-bottom-deadzone 0.2
```

**Aliases:** `sbd`

### set-top-deadzone

Set top deadzone for all keys.

```bash
iot_driver set-top-deadzone 0.1
```

**Aliases:** `std`

### set-key-trigger

Set trigger settings for a specific key. Only the flags you pass change — the
rest are read back from the keyboard first, so this can adjust one key without
disturbing the rest of the board.

```bash
iot_driver set-key-trigger A --actuation 1.5
iot_driver set-key-trigger RShift --release 1.0
iot_driver set-key-trigger A --mode rt
iot_driver set-key-trigger Q --actuation 1.0 --mode dks
iot_driver set-key-trigger A --rt-press 0.4 --rt-lift 0.4   # per-key RT sensitivity
iot_driver set-key-trigger W RShift --standard 1.5 0.4       # standard RT, two keys
```

Keys are named (`A`, `RShift`, `comma`), or given as a class (`alpha`, `mods`),
a position (`#9`) or a range (`0..9`) — see [Key selectors](#key-selectors).

`--rt-press` / `--rt-lift` set this key's Rapid-Trigger sensitivity only
(`set-rt` remains the board-wide fan-out).

**`--standard <actuation-mm> <sensitivity-mm>`** applies the same standard
(non-continuous) RT mapping that `set-rt standard` applies board-wide, but only
to the selected keys — see [set-rt](#set-rt) for what the mapping is. The
release point is derived as actuation − sensitivity, so it is not given here;
every selected key gets identical raw values, and each confirmation line states
the release point it landed on.

```bash
iot_driver set-key-trigger W --standard 1.5 0.4               # one key
iot_driver set-key-trigger alpha --standard 1.2 0.3           # a whole class
iot_driver set-key-trigger 0..9 --standard 1.5 0.4            # a row
```

It implies `--rt true` and leaves each key's base mode alone, so a SnapTap or
DKS key keeps its mode. It cannot be combined with `--actuation`, `--release`,
`--rt-press`, `--rt-lift` or `--rt`, since it derives those values — give either
the plan or the individual fields, not both. The values are validated once
before the first write, so a rejected mapping leaves every selected key
untouched.

Modes: `normal`, `rt`, `dks`, `snaptap`

**Aliases:** `skt`

## Color Commands

### set-color-all

Set all keys to a single color.

```bash
iot_driver set-color-all 255 0 0        # Red
iot_driver set-color-all 0 255 0 -l 1   # Green on layer 1
```

**Aliases:** `color-all`, `sc`

## Remapping Commands

### remap

Remap a key.

```bash
iot_driver remap A B              # A outputs B
iot_driver remap CapsLock Escape  # CapsLock -> Escape
iot_driver remap 42 0x29 -l 1     # By matrix index, layer 1
```

**Aliases:** `set-key`

### reset-key

Reset a key to default.

```bash
iot_driver reset-key A
iot_driver reset-key CapsLock -l 1
```

**Aliases:** `rk`

### swap

Swap two keys.

```bash
iot_driver swap A S
iot_driver swap CapsLock Escape -l 0
```

### fn-arrows

Bind (or clear) hardware `Fn + W/A/S/D` to `Up/Left/Down/Right` in the active
profile's Fn layer (works persistently on hardware without any daemon running):

```bash
iot_driver fn-arrows          # Show current Fn+WASD binding state & saved preference
iot_driver fn-arrows on       # Map Fn+W/A/S/D -> Up/Left/Down/Right across Fn/OS layers & remember
iot_driver fn-arrows off      # Reset Fn+W/A/S/D to fall-through & remember
iot_driver fn-arrows apply    # Reapply saved Fn+WASD preference if needed
```

**Aliases:** `wasd-arrows`, `fn-wasd`
```

### keymatrix

Show key matrix mappings.

```bash
iot_driver keymatrix       # Layer 0
iot_driver keymatrix 1     # Layer 1
```

**Aliases:** `km`

## Macro Commands

### macro

Get macro for a key.

```bash
iot_driver macro F1
```

**Aliases:** `get-macro`

### set-macro

Set a text macro for a key.

```bash
iot_driver set-macro F1 "Hello World"
iot_driver set-macro F2 "git status"
```

**Aliases:** `set-text-macro`

### clear-macro

Clear macro from a key.

```bash
iot_driver clear-macro F1
```

## Animation Commands

### gif

Upload GIF animation to keyboard memory.

```bash
iot_driver gif animation.gif
iot_driver gif image.gif tile      # Tile mode
iot_driver gif --test              # Test rainbow animation
iot_driver gif --test --frames 30 --delay 100
```

Mapping modes: `scale` (default), `tile`, `center`, `direct`

### gif-stream

Stream GIF animation in real-time.

```bash
iot_driver gif-stream animation.gif
iot_driver gif-stream animation.gif --loop
iot_driver gif-stream video.gif center
```

### mode

Set LED mode by name or number.

```bash
iot_driver mode wave
iot_driver mode breathing
iot_driver mode 4
iot_driver mode user-picture -l 2   # Layer 2 for per-key modes
```

### modes

List all available LED modes.

```bash
iot_driver modes
```

## Demo Commands

Real-time animation demos (stream from host).

### rainbow

Real-time rainbow sweep animation.

```bash
iot_driver rainbow
```

### checkerboard

Checkerboard pattern demo.

```bash
iot_driver checkerboard
```

**Aliases:** `checker`

### sweep

Sweeping line animation demo.

```bash
iot_driver sweep
```

### red

Set all keys to red (demo).

```bash
iot_driver red
```

### wave

Real-time wave animation demo.

```bash
iot_driver wave
```

## Audio Commands

### audio

Run audio reactive LED mode.

```bash
iot_driver audio                    # Spectrum mode (default)
iot_driver audio -m solid           # Solid color pulse
iot_driver audio -m gradient        # Gradient effect
iot_driver audio --hue 180          # Base hue (0-360)
iot_driver audio --sensitivity 1.5  # Sensitivity (0.5-2.0)
```

Modes: `spectrum`, `solid`, `gradient`

### audio-test

List available audio capture devices.

```bash
iot_driver audio-test
```

### audio-levels

Show real-time audio levels (terminal visualizer).

```bash
iot_driver audio-levels
```

## Screen Commands

### screen

Run screen color reactive LED mode (requires `screen-capture` feature).

```bash
iot_driver screen           # 2 FPS default
iot_driver screen -f 10     # 10 FPS
```

**Aliases:** `screencolor`

## Debug Commands

### test-transport

Test transport abstraction layer.

```bash
iot_driver test-transport
```

**Aliases:** `tt`

### depth

Monitor real-time key depth (magnetism).

```bash
iot_driver depth            # Normal output
iot_driver depth -r         # Raw hex bytes
iot_driver depth -z         # Show zero-depth reports
iot_driver depth -v         # Verbose status
iot_driver depth -t         # Tare: released keys read 0.00mm (see below)
```

The switches rest ~0.3mm depressed and the firmware reports absolute travel,
so a fully released key shows 0.3–0.4mm — a hardware characteristic, not a
calibration error (see [docs/FUN60_PRO.md](FUN60_PRO.md) §6). `--tare`
subtracts each key's resting value so released keys read 0.00 and presses
measure from the rest position instead.

**Aliases:** `keydepth`

## Firmware Commands

Firmware tools: validate and dry-run are read-only; `firmware flash <file> --yes`
actually writes the device (and wipes its config).

### firmware info

Show current device firmware version.

```bash
iot_driver firmware info
```

**Aliases:** `fw i`

### firmware validate

Validate a firmware file.

```bash
iot_driver firmware validate firmware.bin
iot_driver firmware validate firmware.zip
```

**Aliases:** `fw val`

### firmware dry-run

Simulate firmware update (no actual flashing).

```bash
iot_driver firmware dry-run firmware.bin
iot_driver firmware dry-run firmware.bin -v   # Verbose
```

**Aliases:** `fw dr`

### firmware check

Check for firmware updates from MonsGeek server.

```bash
iot_driver firmware check
iot_driver firmware check --device-id 12345
```

**Aliases:** `fw chk`

### firmware download

Download firmware from MonsGeek server.

```bash
iot_driver firmware download
iot_driver firmware download -o my-firmware.zip
iot_driver firmware download --device-id 12345
```

**Aliases:** `fw dl`

## Utility Commands

### list

List all HID devices.

```bash
iot_driver list
```

**Aliases:** `ls`

### raw

Send raw command byte (for debugging).

```bash
iot_driver raw 8f          # Send 0x8F command
iot_driver raw 87          # Send 0x87 command
```

**Aliases:** `cmd`, `hex`

### serve

Run gRPC server on port 3814 (compatible with app.monsgeek.com).

```bash
iot_driver serve
```

**Aliases:** `server`

### tui

Run interactive terminal UI.

```bash
iot_driver tui
```

### joystick

Run joystick mapper (maps magnetic keys to virtual joystick axes).

```bash
iot_driver joystick
iot_driver joystick -c ~/.config/monsgeek/joystick.toml
iot_driver joystick --headless
```

**Aliases:** `joy`

## LED Mode Reference

| # | Mode | Description |
|---|------|-------------|
| 0 | Off | LEDs disabled |
| 1 | Constant | Static color |
| 2 | Breathing | Pulsing effect |
| 3 | Neon | Neon glow |
| 4 | Wave | Color wave |
| 5 | Ripple | Ripple from keypress |
| 6 | Raindrop | Raindrops |
| 7 | Snake | Snake pattern |
| 8 | Reactive | React to keypress (stay lit) |
| 9 | Converge | Converging pattern |
| 10 | Sine Wave | Sine wave |
| 11 | Kaleidoscope | Kaleidoscope |
| 12 | Line Wave | Line wave |
| 13 | User Picture | Custom per-key (4 layers) |
| 14 | Laser | Laser effect |
| 15 | Circle Wave | Circular wave |
| 16 | Rainbow | Rainbow/dazzle |
| 17 | Rain Down | Rain downward |
| 18 | Meteor | Meteor shower |
| 19 | Reactive Off | React briefly |
| 20 | Music Patterns | Audio reactive patterns |
| 21 | Screen Sync | Ambient screen color |
| 22 | Music Bars | Audio reactive bars |
| 23 | Train | Train pattern |
| 24 | Fireworks | Fireworks |
| 25 | Per-Key Color | Dynamic animation (GIF) |

## Per-Key Mode Reference

| Mode | Description |
|------|-------------|
| Normal | Standard actuation/release points |
| Rapid Trigger (RT) | Dynamic actuation based on movement |
| DKS | Dynamic Keystroke (4-stage trigger) |
| Mod-Tap | Different action for tap vs hold |
| Toggle Hold | Toggle on hold |
| Toggle Dots | Toggle on double-tap |
| Snap-Tap | SOCD resolution (bind to another key) |

## Notification Commands

LED notifications via the on-device animation engine. Requires patched firmware with `anim_engine` capability. The daemon programs keyframe animations on the keyboard; firmware ticks them at ~100Hz autonomously.

### notify-daemon

Start the notification daemon (D-Bus server + animation programmer).

```bash
iot_driver notify-daemon
iot_driver notify-daemon --power-budget 200   # limit LED power to 200mA
```

**Aliases:** `nd`

| Flag | Description |
|------|-------------|
| `--power-budget <mA>` | LED power budget in milliamps (default: 400, 0 = unlimited) |

### notify

Post a notification to the daemon.

```bash
iot_driver notify <KEY> <EFFECT> [options]
```

**Aliases:** `n`

| Argument | Description |
|----------|-------------|
| `KEY` | Target key: name (`Esc`, `F1`), group (`frow`, `letters`, `row0`), range (`Q..U`), index (`#42`), or text (`text:hello`) |
| `EFFECT` | Effect preset name from `~/.config/monsgeek/effects.toml` |

| Flag | Description |
|------|-------------|
| `--var <name=value>` / `-v` | Variable binding (repeatable). Special: `stagger=<ms>` sets per-key delay |
| `--priority <N>` | Priority (higher wins key conflicts, default 0) |
| `--ttl <ms>` | Time-to-live (-1 = use effect default, 0 = no expiry) |

**Examples:**
```bash
iot_driver notify Esc breathe --var color=cyan
iot_driver notify frow police
iot_driver notify "text:hello world" typewriter --var stagger=150 --var color=red
iot_driver notify letters solid --var color=green --priority -10
iot_driver notify F1 pulse --var color=white --var decay=400
```

**Text targets**: `text:` prefix maps characters to key positions. Repeated keys (e.g. "hello" has two L's) are handled via timed wave splitting — each occurrence triggers independently.

### notify-ack

Dismiss notifications.

```bash
iot_driver notify-ack --id 42         # by notification ID
iot_driver notify-ack --key Esc       # by key
iot_driver notify-ack --source tmux   # by source
iot_driver notify-ack --all           # clear all
```

### notify-list

List active notifications.

```bash
iot_driver notify-list
```

### notify-clear

Clear all notifications.

```bash
iot_driver notify-clear
```

### anim-status

Query the firmware animation engine state.

```bash
iot_driver anim-status
# → 2 active
# →   def[0]: 3KF pri=0 12keys loop
# →   def[7]: 2KF pri=127 12keys one-shot
```

Shows active definition slots, keyframe counts, priorities, assigned key counts, and animation mode.

## Effect Presets

Effects are defined in `~/.config/monsgeek/effects.toml`. Built-in presets:

| Name | Description | Key Variables |
|------|-------------|---------------|
| breathe | Smooth fade in/out | `color` (default: cyan), `half` (default: 1000ms) |
| flash | On/off blink | `color` (yellow), `on`/`off` (500ms each) |
| pulse | Instant flash + exponential decay | `color` (white), `decay` (800ms) |
| solid | Constant color | `color` (green) |
| police | Red/blue alternating | `flash` (200ms) |
| rainbow | Hue rotation | — |
| typewriter | Keypress flash + decay | `color` (red), `decay` (800ms) |
| build-status | Ramp up, hold, fade out | `status` (green), TTL 3000ms |

Custom effects support `t=` (absolute ms) or `d=` (segment duration) timing, per-keyframe color overrides, and easing functions: Hold, Linear, EaseIn, EaseOut, EaseInOut, EaseInExpo, EaseOutExpo.
