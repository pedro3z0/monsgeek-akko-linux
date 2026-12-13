//! Embedded gamepad mapper for the web UI.
//!
//! Each analog key is bound to one gamepad control (stick direction, trigger or
//! face button), so the whole mapping lives in one table. Depth events drive a
//! virtual pad (uinput on Linux, ViGEmBus Xbox 360 on Windows). One runtime at a
//! time, guarded by the module-level `RUNTIME` mutex.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use monsgeek_joystick::mapper::OneEuro;

use monsgeek_joystick::{AxisId, GamepadButton, VirtualJoystick};
use monsgeek_keyboard::{KeyboardInterface, Precision};
use monsgeek_transport::VendorEvent;
use serde::{Deserialize, Serialize};

/// One gamepad control a key can drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamepadControl {
    XPos,
    XNeg,
    YPos,
    YNeg,
    RxPos,
    RxNeg,
    RyPos,
    RyNeg,
    LeftTrigger,
    RightTrigger,
    ButtonA,
    ButtonB,
    ButtonX,
    ButtonY,
    ButtonLb,
    ButtonRb,
    ButtonBack,
    ButtonStart,
    ButtonGuide,
    ButtonL3,
    ButtonR3,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl GamepadControl {
    /// All controls, in UI order.
    pub const ALL: [GamepadControl; 25] = [
        GamepadControl::XPos,
        GamepadControl::XNeg,
        GamepadControl::YPos,
        GamepadControl::YNeg,
        GamepadControl::RxPos,
        GamepadControl::RxNeg,
        GamepadControl::RyPos,
        GamepadControl::RyNeg,
        GamepadControl::LeftTrigger,
        GamepadControl::RightTrigger,
        GamepadControl::ButtonA,
        GamepadControl::ButtonB,
        GamepadControl::ButtonX,
        GamepadControl::ButtonY,
        GamepadControl::ButtonLb,
        GamepadControl::ButtonRb,
        GamepadControl::ButtonBack,
        GamepadControl::ButtonStart,
        GamepadControl::ButtonGuide,
        GamepadControl::ButtonL3,
        GamepadControl::ButtonR3,
        GamepadControl::DpadUp,
        GamepadControl::DpadDown,
        GamepadControl::DpadLeft,
        GamepadControl::DpadRight,
    ];

    /// The virtual-pad button this control drives, if any.
    pub fn button(self) -> Option<GamepadButton> {
        Some(match self {
            Self::ButtonA => GamepadButton::A,
            Self::ButtonB => GamepadButton::B,
            Self::ButtonX => GamepadButton::X,
            Self::ButtonY => GamepadButton::Y,
            Self::ButtonLb => GamepadButton::Lb,
            Self::ButtonRb => GamepadButton::Rb,
            Self::ButtonBack => GamepadButton::Back,
            Self::ButtonStart => GamepadButton::Start,
            Self::ButtonGuide => GamepadButton::Guide,
            Self::ButtonL3 => GamepadButton::L3,
            Self::ButtonR3 => GamepadButton::R3,
            Self::DpadUp => GamepadButton::DpadUp,
            Self::DpadDown => GamepadButton::DpadDown,
            Self::DpadLeft => GamepadButton::DpadLeft,
            Self::DpadRight => GamepadButton::DpadRight,
            _ => return None,
        })
    }
}

/// A key bound to a gamepad control.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamepadBinding {
    pub key: u8,
    pub control: GamepadControl,
}

fn default_bindings() -> Vec<GamepadBinding> {
    vec![
        GamepadBinding { key: 21, control: GamepadControl::XPos }, // D
        GamepadBinding { key: 9, control: GamepadControl::XNeg },  // A
        GamepadBinding { key: 14, control: GamepadControl::YPos }, // W
        GamepadBinding { key: 15, control: GamepadControl::YNeg }, // S
    ]
}

/// Wire-friendly gamepad settings edited by the web UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamepadSettings {
    pub enabled: bool,
    pub deadzone_percent: f32,
    pub curve_exponent: f32,
    /// 0 = exponent curve, 1 = smoothstep S-curve.
    #[serde(default)]
    pub curve_mix: f32,
    /// Rest baseline in mm. Normally 0 after calibration; raise it if resting
    /// fingers keep the key partly depressed (visible as axis drift at
    /// deadzone 0).
    #[serde(default = "default_min_travel")]
    pub min_travel_mm: f32,
    /// Calibrated full travel for normalization.
    #[serde(default = "default_max_travel")]
    pub max_travel_mm: f32,
    #[serde(default = "default_bindings")]
    pub bindings: Vec<GamepadBinding>,
    /// 1€ filter minimum cutoff (Hz). 0 disables smoothing.
    #[serde(default = "default_smoothing_hz")]
    pub smoothing_hz: f32,
    /// 1€ filter speed coefficient.
    #[serde(default = "default_smoothing_beta")]
    pub smoothing_beta: f32,
}

fn default_smoothing_hz() -> f32 {
    10.0
}

fn default_smoothing_beta() -> f32 {
    0.3
}

fn default_min_travel() -> f32 {
    // Calibration zeroes the released position, so true rest is ~0 (measured
    // ~0.06 mm). Raise this only if fingers resting on the light spring push
    // the key down and keep an axis slightly off-centre.
    0.0
}
fn default_max_travel() -> f32 {
    3.4
}

impl Default for GamepadSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            deadzone_percent: 5.0,
            curve_exponent: 1.0,
            curve_mix: 0.0,
            min_travel_mm: default_min_travel(),
            max_travel_mm: default_max_travel(),
            bindings: default_bindings(),
            smoothing_hz: default_smoothing_hz(),
            smoothing_beta: default_smoothing_beta(),
        }
    }
}

impl GamepadSettings {
    /// Where the web UI's gamepad settings are persisted.
    fn path() -> Option<std::path::PathBuf> {
        dirs::config_dir().map(|d| d.join("monsgeek").join("gamepad.json"))
    }

    fn load() -> Option<Self> {
        let path = Self::path()?;
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = Self::path() else {
            return Ok(()); // no config dir: run without persistence
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }
}

/// Maximum number of bindings kept (matrix positions are far fewer).
const MAX_BINDINGS: usize = 32;

/// Bipolar axis from two unipolar key depths, with deadzone and response curve.
/// Apply the response curve to an already-deadzoned value.
fn shape_axis(v: f32, curve: f32, mix: f32) -> i32 {
    let sign = v.signum();
    let x = v.abs().clamp(0.0, 1.0);
    let exp = x.powf(curve);
    let s = x * x * (3.0 - 2.0 * x);
    let m = mix.clamp(0.0, 1.0);
    let curved = sign * (exp * (1.0 - m) + s * m).clamp(0.0, 1.0);
    (curved * 32767.0).round() as i32
}

/// Percent (0-100) to a 0.0-0.99 deadzone fraction.
fn deadzone_fraction(percent: f32) -> f32 {
    (percent / 100.0).clamp(0.0, 0.99)
}

/// Circular deadzone with a Schmitt band (a per-axis one leaves a square hole).
/// Returns the rescaled vector; `active` carries the hysteresis between calls.
fn radial(dx: f32, dy: f32, dz: f32, active: &mut bool) -> (f32, f32) {
    let mag = (dx * dx + dy * dy).sqrt();
    let eff = if *active { dz * 0.8 } else { dz };
    if mag <= eff {
        *active = false;
        (0.0, 0.0)
    } else {
        *active = true;
        let scale = ((mag - eff) / (1.0 - eff).max(1e-6)) / mag;
        (dx * scale, dy * scale)
    }
}

/// Unipolar trigger position (-32767..32767, the pad backend maps it to 0..255).
fn trigger_value(depth: f32) -> i32 {
    let d = depth.clamp(0.0, 1.0);
    (-32767.0 + d * 65534.0).round() as i32
}

struct GamepadRuntime {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GamepadRuntime {
    fn start(
        kb: Arc<KeyboardInterface>,
        settings: GamepadSettings,
        precision: Precision,
    ) -> Result<Self, String> {
        let mut joystick = VirtualJoystick::new(
            "MonsGeek Gamepad",
            &[
                AxisId::X,
                AxisId::Y,
                AxisId::Z,
                AxisId::RZ,
                AxisId::RX,
                AxisId::RY,
            ],
        )
        .map_err(|e| format!("virtual gamepad: {e}"))?;
        let mut events = kb
            .subscribe_events()
            .ok_or("keyboard has no vendor event channel")?;
        kb.start_magnetism_report()
            .map_err(|e| format!("enable depth reporting: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let factor = precision.factor() as f32;
        let bindings = settings.bindings;
        let deadzone = settings.deadzone_percent;
        let curve = settings.curve_exponent;
        let curve_mix = settings.curve_mix;
        let smoothing_hz = settings.smoothing_hz;
        let smoothing_beta = settings.smoothing_beta;
        let max_travel = settings.max_travel_mm;
        let min_travel = settings.min_travel_mm;
        // Per-key calibrated full travel (raw units) beats one global value.
        let per_key_max = lock(&PER_KEY_MAX).clone();
        let min_raw = (min_travel * factor).max(0.0);
        let default_max_raw = (max_travel * factor).max(min_raw + 1.0);

        let handle = thread::Builder::new()
            .name("monsgeek-gamepad".into())
            .spawn(move || {
                let mut depths = [0f32; 128];
                // Center sticks, release triggers and buttons: used on exit so a
                // stopped/failed runtime never leaves a control toggled.
                let neutral_axes = [
                    (AxisId::X, 0),
                    (AxisId::Y, 0),
                    (AxisId::Z, trigger_value(0.0)),
                    (AxisId::RZ, trigger_value(0.0)),
                ];
                let neutral_buttons: Vec<_> = GamepadButton::ALL
                    .iter()
                    .map(|&b| (b, false))
                    .collect();
                let mut radial_active = false;
                let mut radial_active_r = false;
                let mk = || OneEuro::new(smoothing_hz, smoothing_beta, 1.0);
                let (mut fx, mut fy, mut frx, mut fry, mut flt, mut frt) =
                    (mk(), mk(), mk(), mk(), mk(), mk());
                let mut last_tick = Instant::now();
                while !flag.load(Ordering::Relaxed) {
                    match events.try_recv() {
                        Ok(ts) => {
                            if let VendorEvent::KeyDepth {
                                key_index,
                                depth_raw,
                            } = ts.event
                            {
                                let pk = per_key_max
                                    .get(key_index as usize)
                                    .copied()
                                    .unwrap_or(0) as f32;
                                let max_raw = if pk > 50.0 { pk } else { default_max_raw };
                                let depth = ((depth_raw as f32 - min_raw)
                                    / (max_raw - min_raw).max(1.0))
                                    .clamp(0.0, 1.0);
                                depths[key_index as usize & 127] = depth;

                                let mut sticks = [0f32; 8]; // X+, X-, Y+, Y-, RX+, RX-, RY+, RY-
                                let mut triggers = [0f32; 2]; // LT, RT
                                let mut buttons = [false; GamepadButton::COUNT];
                                for b in &bindings {
                                    let v = depths[b.key as usize & 127];
                                    if let Some(gb) = b.control.button() {
                                        buttons[gb.index()] |= v >= 0.5;
                                        continue;
                                    }
                                    match b.control {
                                        GamepadControl::XPos => sticks[0] = sticks[0].max(v),
                                        GamepadControl::XNeg => sticks[1] = sticks[1].max(v),
                                        GamepadControl::YPos => sticks[2] = sticks[2].max(v),
                                        GamepadControl::YNeg => sticks[3] = sticks[3].max(v),
                                        GamepadControl::RxPos => sticks[4] = sticks[4].max(v),
                                        GamepadControl::RxNeg => sticks[5] = sticks[5].max(v),
                                        GamepadControl::RyPos => sticks[6] = sticks[6].max(v),
                                        GamepadControl::RyNeg => sticks[7] = sticks[7].max(v),
                                        GamepadControl::LeftTrigger => {
                                            triggers[0] = triggers[0].max(v)
                                        }
                                        GamepadControl::RightTrigger => {
                                            triggers[1] = triggers[1].max(v)
                                        }
                                        _ => {}
                                    }
                                }

                                // deadzone is a percentage; treating 5 as a
                                // 0-1 fraction clamped it to 0.99 and made
                                // every nonzero setting feel dead.
                                let dz = deadzone_fraction(deadzone);
                                let (nx, ny) = radial(
                                    sticks[0] - sticks[1],
                                    sticks[2] - sticks[3],
                                    dz,
                                    &mut radial_active,
                                );
                                let (nrx, nry) = radial(
                                    sticks[4] - sticks[5],
                                    sticks[6] - sticks[7],
                                    dz,
                                    &mut radial_active_r,
                                );
                                let now = Instant::now();
                                let dt = now
                                    .duration_since(last_tick)
                                    .as_secs_f32()
                                    .clamp(0.0002, 0.05);
                                last_tick = now;
                                let smooth = |f: &mut OneEuro, v: f32| {
                                    if smoothing_hz > 0.0 { f.filter(v, dt) } else { v }
                                };
                                let axes = [
                                    (AxisId::X, shape_axis(smooth(&mut fx, nx), curve, curve_mix)),
                                    (AxisId::Y, shape_axis(smooth(&mut fy, ny), curve, curve_mix)),
                                    (AxisId::RX, shape_axis(smooth(&mut frx, nrx), curve, curve_mix)),
                                    (AxisId::RY, shape_axis(smooth(&mut fry, nry), curve, curve_mix)),
                                    (AxisId::Z, trigger_value(smooth(&mut flt, triggers[0]))),
                                    (AxisId::RZ, trigger_value(smooth(&mut frt, triggers[1]))),
                                ];
                                let btns: Vec<_> = GamepadButton::ALL
                                    .iter()
                                    .map(|&b| (b, buttons[b.index()]))
                                    .collect();
                                if joystick.update(&axes, &btns).is_err() {
                                    let _ = joystick.update(&neutral_axes, &neutral_buttons);
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                            // 2ms cost up to 2ms of input latency per event;
                            // 250us is still cheap on a dedicated thread.
                            thread::sleep(Duration::from_micros(250));
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                            // Events were dropped, so a release may be lost and
                            // a key would stay stuck. Forget all depths and
                            // center the pad; later events rebuild state.
                            depths = [0f32; 128];
                            let _ = joystick.update(&neutral_axes, &neutral_buttons);
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                    }
                }
                let _ = joystick.update(&neutral_axes, &neutral_buttons);
                let _ = kb.stop_magnetism_report();
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for GamepadRuntime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

static SETTINGS: LazyLock<Mutex<GamepadSettings>> =
    LazyLock::new(|| Mutex::new(GamepadSettings::load().unwrap_or_default()));
static RUNTIME: Mutex<Option<GamepadRuntime>> = Mutex::new(None);

/// Highest matrix position we keep a calibrated travel for.
const MAX_POSITIONS: usize = 128;

/// Per-key full-travel values (raw 0.01 mm units) captured by the max
/// calibration sweep. Index = matrix position. Empty/zero entries fall back to
/// the global Max Travel setting.
static PER_KEY_MAX: LazyLock<Mutex<Vec<u16>>> =
    LazyLock::new(|| Mutex::new(load_per_key_max()));

fn per_key_path() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join("monsgeek").join("calibration_max.json"))
}

fn load_per_key_max() -> Vec<u16> {
    let Some(path) = per_key_path() else {
        return vec![0; MAX_POSITIONS];
    };
    let Ok(bytes) = std::fs::read(path) else {
        return vec![0; MAX_POSITIONS];
    };
    let mut v: Vec<u16> = serde_json::from_slice(&bytes).unwrap_or_default();
    v.resize(MAX_POSITIONS, 0);
    v
}

/// Merge a calibration sweep's peaks into the stored per-key travel table.
pub fn set_per_key_max(peaks: &[(u8, u16)]) -> Result<(), String> {
    let mut guard = lock(&PER_KEY_MAX);
    if guard.len() < MAX_POSITIONS {
        guard.resize(MAX_POSITIONS, 0);
    }
    for &(idx, value) in peaks {
        let i = idx as usize;
        if i < MAX_POSITIONS {
            guard[i] = guard[i].max(value);
        }
    }
    if let Some(path) = per_key_path() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_vec(&*guard).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Whether at least one key has a plausible calibrated full travel.
pub fn has_per_key_max() -> bool {
    lock(&PER_KEY_MAX).iter().any(|&v| v > 50)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn get_settings() -> GamepadSettings {
    lock(&SETTINGS).clone()
}

pub fn is_running() -> bool {
    lock(&RUNTIME).is_some()
}

/// Validate, store and (re)start the mapper. Passing `enabled = false` stops it.
///
/// The caller must not hold the board request lock across this call: the
/// background thread uses the same transport.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_percent_is_scaled_to_a_fraction() {
        assert!((deadzone_fraction(5.0) - 0.05).abs() < 1e-6);
        assert_eq!(deadzone_fraction(0.0), 0.0);
        // Never reaches 1.0 (that would divide by zero when rescaling).
        assert_eq!(deadzone_fraction(200.0), 0.99);
    }
}

pub fn apply(
    settings: GamepadSettings,
    kb: Arc<KeyboardInterface>,
    precision: Precision,
) -> Result<(), String> {
    if settings.bindings.len() > MAX_BINDINGS {
        return Err(format!("at most {MAX_BINDINGS} bindings are supported"));
    }
    if settings.enabled {
        let max = kb.matrix_positions();
        let mut seen = std::collections::HashSet::new();
        for b in &settings.bindings {
            if b.key >= max {
                return Err(format!(
                    "key index {} out of range (max {})",
                    b.key,
                    max.saturating_sub(1)
                ));
            }
            if !seen.insert(b.key) {
                return Err(format!("key #{} is bound twice", b.key));
            }
        }
        if !settings.deadzone_percent.is_finite() || !(0.0..100.0).contains(&settings.deadzone_percent)
        {
            return Err("deadzone must be 0-99%".into());
        }
        if !settings.curve_exponent.is_finite() || !(0.1..=5.0).contains(&settings.curve_exponent) {
            return Err("curve exponent must be 0.1-5.0".into());
        }
        if !settings.curve_mix.is_finite() || !(0.0..=1.0).contains(&settings.curve_mix) {
            return Err("curve shape must be 0-1".into());
        }
        if !settings.smoothing_hz.is_finite() || !(0.0..=60.0).contains(&settings.smoothing_hz) {
            return Err("smoothing must be 0-60 Hz".into());
        }
        if !settings.smoothing_beta.is_finite() || !(0.0..=5.0).contains(&settings.smoothing_beta) {
            return Err("smoothing speed must be 0-5".into());
        }
        if !settings.max_travel_mm.is_finite() || !(0.5..=4.0).contains(&settings.max_travel_mm) {
            return Err("max travel must be 0.5-4.0mm".into());
        }
        if !settings.min_travel_mm.is_finite()
            || settings.min_travel_mm < 0.0
            || settings.min_travel_mm >= settings.max_travel_mm
        {
            return Err("rest travel must be >= 0 and below max travel".into());
        }
    }

    // Stop any previous runtime before replacing the settings.
    *lock(&RUNTIME) = None;
    if !settings.enabled {
        *lock(&SETTINGS) = settings.clone();
        settings.save()?;
        return Ok(());
    }

    let runtime = GamepadRuntime::start(kb, settings.clone(), precision)?;
    *lock(&RUNTIME) = Some(runtime);
    *lock(&SETTINGS) = settings.clone();
    settings.save()?;
    Ok(())
}
