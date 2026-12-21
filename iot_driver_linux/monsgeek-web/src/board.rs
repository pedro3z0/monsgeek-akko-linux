use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use monsgeek_keyboard::{
    BenchmarkTelemetry, DksAction, EdgeToIn, HandlerPerf, InLatency, IsrPerf, KeyMode,
    KeyTriggerSettings,
    KeyboardError, KeyboardInterface, KeyboardOptions, LedMode, ModeByte, PatchInfo, Precision,
    ProtocolFamily, RgbColor, TravelDepth, TriggerSettings,
};
use monsgeek_transport::protocol::{KeymatrixLayer, Layer, MacroSlot, Profile, magnetism as mag_cmd};
use monsgeek_transport::{PollingRate, list_devices_sync, open_device_sync};
use serde::{Deserialize, Serialize};

/// Exact 61-key matrix names (84 matrix slots: 14 cols x 6 rows) for FUN60 Pro (dev_id 2304).
/// Used as a standalone fallback when `data/device_matrices.json` is not on disk.
const FUN60_PRO_2304_NAMES: [&str; 84] = [
    "", "Esc", "Tab", "CapsLock", "LShift", "LCtrl",
    "", "1", "Q", "A", "", "",
    "", "2", "W", "S", "Z", "LMeta",
    "", "3", "E", "D", "X", "LAlt",
    "", "4", "R", "F", "C", "",
    "", "5", "T", "G", "V", "",
    "", "6", "Y", "H", "B", "Space",
    "", "7", "U", "J", "N", "",
    "", "8", "I", "K", "M", "",
    "", "9", "O", "L", ",", "",
    "", "0", "P", ";", ".", "RAlt",
    "", "-", "[", "'", "/", "",
    "", "=", "]", "", "RShift", "Application",
    "", "Backspace", "\\", "Enter", "", "RCtrl",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatricesFile {
    devices: BTreeMap<String, MatrixEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatrixEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    key_count: u16,
    #[serde(default)]
    key_names: Vec<Option<String>>,
    #[serde(default)]
    non_analog_positions: Option<Vec<u8>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DevicesJsonFile {
    devices: Vec<DeviceJsonEntry>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DeviceTravelSetting {
    #[serde(default)]
    travel: Option<DeviceTravelRange>,
}

#[derive(Clone, Deserialize, Default)]
struct DeviceTravelRange {
    #[serde(default)]
    max: Option<f32>,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DeviceScreen {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    size: Option<DeviceScreenSize>,
    #[serde(default)]
    layer: Option<Vec<String>>,
    /// The screen has a settable clock.
    #[serde(default)]
    date: Option<bool>,
    #[serde(default)]
    can_switch_language: Option<bool>,
    #[serde(default)]
    can_sync_system_info: Option<bool>,
}

#[derive(Clone, Deserialize, Default)]
struct DeviceScreenSize {
    #[serde(default)]
    w: u16,
    #[serde(default)]
    h: u16,
}

/// Screen capability resolved from the vendor device database.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ScreenSnapshot {
    pub width: u16,
    pub height: u16,
    /// Vendor color mode string: "16" (RGB565) or anything else (RGB24).
    pub mode: String,
    pub bytes_per_pixel: u8,
    /// On-screen UI layers the firmware exposes.
    pub layers: Vec<String>,
    pub can_set_clock: bool,
    pub can_switch_language: bool,
    pub can_sync_system_info: bool,
}

fn screen_snapshot(s: &DeviceScreen) -> Option<ScreenSnapshot> {
    let size = s.size.as_ref()?;
    if size.w == 0 || size.h == 0 {
        return None;
    }
    let color = monsgeek_keyboard::screen::ScreenColorMode::from_vendor_mode(&s.mode);
    Some(ScreenSnapshot {
        width: size.w,
        height: size.h,
        mode: s.mode.clone(),
        bytes_per_pixel: color.bytes_per_pixel() as u8,
        layers: s.layer.clone().unwrap_or_default(),
        can_set_clock: s.date.unwrap_or(false),
        can_switch_language: s.can_switch_language.unwrap_or(false),
        can_sync_system_info: s.can_sync_system_info.unwrap_or(false),
    })
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceJsonEntry {
    id: i32,
    vid: u16,
    pid: u16,
    #[serde(default)]
    name: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    key_count: Option<u8>,
    #[serde(default)]
    magnetism: Option<bool>,
    #[serde(default)]
    no_magnetic_switch: Option<bool>,
    #[serde(default)]
    report_rate: Option<u16>,
    /// Vendor travel ranges (`travelSetting.travel.max` is the real travel).
    #[serde(default)]
    travel_setting: Option<DeviceTravelSetting>,
    /// Hot-swappable switches: the vendor app only offers Axis Type when set.
    #[serde(default)]
    hot_swap: Option<bool>,
    /// Switch names this model accepts (global indices come from
    /// `monsgeek_keyboard::magnetism::SWITCH_TYPES`).
    #[serde(default)]
    supported_switch_types: Vec<String>,
    /// Vendor display-name overrides, e.g. `{"高特":"炫光"}`.
    #[serde(default)]
    special_switch_display_name: BTreeMap<String, String>,
    /// TFT/OLED geometry and color mode, when the model has a screen.
    #[serde(default)]
    screen: Option<DeviceScreen>,
    /// Light effects this model's firmware supports, resolved from the
    /// vendor `lightLayout` object.
    #[serde(default)]
    light_effects: Vec<DeviceLightEffect>,
    #[serde(default)]
    has_side_light: Option<bool>,
    /// Effects the side strip supports (resolved from `sideLightLayout`).
    #[serde(default)]
    side_light_effects: Vec<DeviceLightEffect>,
}

#[derive(Clone, Deserialize, Default)]
struct DeviceLightEffect {
    #[serde(default)]
    mode: u8,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    max_value: Option<u8>,
    #[serde(default)]
    max_speed: Option<u8>,
    /// Effect-specific option labels (wave direction, music mode, ...).
    #[serde(default)]
    options: Vec<Option<String>>,
    #[serde(default)]
    rgb: Option<bool>,
    #[serde(default)]
    dazzle: Option<bool>,
}

impl DeviceJsonEntry {
    fn has_magnetism(&self) -> bool {
        if let Some(m) = self.magnetism {
            return m;
        }
        if let Some(no_m) = self.no_magnetic_switch {
            return !no_m;
        }
        true
    }

    fn supported_rates(&self) -> Vec<u16> {
        const ALL_RATES: [u16; 7] = [8000, 4000, 2000, 1000, 500, 250, 125];
        match self.report_rate {
            Some(max_hz) => ALL_RATES.into_iter().filter(|&hz| hz <= max_hz).collect(),
            None => Vec::new(),
        }
    }
}

pub struct BoardContext {
    /// Shared so background services (gamepad, calibration) can hold the
    /// device while the request handler keeps serving. The transport
    /// serializes the actual HID exchanges.
    pub kb: std::sync::Arc<KeyboardInterface>,
    pub dev_id: u32,
    /// True when the id could not be read and was guessed from PID 0x502D.
    pub identity_fallback: bool,
    pub version: String,
    pub version_raw: u16,
    pub precision: Precision,
    pub display_name: String,
    pub layout_source: String,
    pub supported_rates: Vec<u16>,
    pub real_keys: BTreeSet<usize>,
    /// Patch identity, read once at connect time. It cannot change without the
    /// keyboard re-enumerating (i.e. without a new `BoardContext`), so caching
    /// it keeps `/api/status` from spending a HID round trip on it every poll.
    pub patch: Option<PatchInfo>,
    /// Usable travel for trigger settings (3.4 mm on the FUN60 Pro's Glare
    /// switches, 4.0 mm elsewhere). Cached: it depends only on the device id.
    pub max_travel_mm: f32,
    /// Ceiling for actuation/release/RT settings. Calibration spans the full
    /// physical travel, but the vendor app reserves the last 0.1 mm because
    /// with no bottom deadzone it cannot be reached reliably (3.3 mm here).
    pub trigger_max_mm: f32,
    /// Whether this model exposes the `0xFC` switch-type table.
    pub axis_type_supported: bool,
    /// Switch types this model accepts, with their global wire indices.
    pub switch_types: Vec<SwitchTypeOption>,
    /// Light effects this model supports (vendor mode id + type name).
    pub light_effects: Vec<LightEffectOption>,
    /// Whether this model has a separately addressable side-light strip.
    pub has_side_light: bool,
    /// Effects the side strip supports (empty when unknown).
    pub side_light_effects: Vec<LightEffectOption>,
    /// Whether GET 0x9D returns a real magnetic response mode. False on models
    /// whose reply is an echo with a zero payload (the FUN60 Pro).
    pub magnetic_mode_readback: bool,
    /// Screen geometry/color mode when the model has a TFT or OLED display.
    pub screen: Option<ScreenSnapshot>,
    /// Cached bottom/top deadzone tables, invalidated on writes.
    pub deadzone_cache: Mutex<Option<(Vec<u16>, Vec<u16>)>>,
    /// Cached switch-type table, invalidated on writes.
    pub axis_types_cache: Mutex<Option<Vec<u8>>>,
    /// Cached RT press/lift sensitivity tables, invalidated on writes.
    pub rt_sensitivity_cache: Mutex<Option<(Vec<u16>, Vec<u16>)>>,
    /// Cached host-only scalar settings (Turbo, RT flavour, Priority),
    /// invalidated when any of them is written.
    pub scalar_cache: Mutex<Option<CachedScalars>>,
}

#[derive(Clone)]
pub struct CachedScalars {
    pub turbo: Option<u8>,
    pub rt_flavour: Option<u8>,
    pub priority: Option<(u8, u64)>,
}

impl BoardContext {
    pub fn invalidate_deadzones(&self) {
        *self
            .deadzone_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn invalidate_axis_types(&self) {
        *self
            .axis_types_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn invalidate_rt_sensitivity(&self) {
        *self
            .rt_sensitivity_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn invalidate_scalars(&self) {
        *self
            .scalar_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Models where `GET_KEY_MAGNETISM_MODE 0x9D` is a stub (echo + zero payload).
/// FUN60 Pro (2304) was verified on hardware: the raw reply is
/// `9d 00 00 00 00 00 00 62` followed by zeros, regardless of the value written.
pub const MAGNETIC_MODE_READBACK_STUB_IDS: &[u32] = &[2304];

pub fn magnetic_mode_readback_supported(dev_id: u32) -> bool {
    !MAGNETIC_MODE_READBACK_STUB_IDS.contains(&dev_id)
}

/// Models with no battery and no wireless sleep timers. Keep this the single
/// source of truth: the server uses it to reject sleep writes and the web UI
/// reads the resulting `wired_only` status flag.
pub const WIRED_ONLY_DEV_IDS: &[u32] = &[2304];

pub fn is_wired_only(dev_id: u32) -> bool {
    WIRED_ONLY_DEV_IDS.contains(&dev_id)
}

/// One supported LED effect: the vendor mode id and its display name.
#[derive(Serialize, Clone)]
pub struct LightEffectOption {
    pub mode: u8,
    pub name: String,
    pub max_value: Option<u8>,
    pub max_speed: Option<u8>,
    pub options: Vec<Option<String>>,
    pub rgb: Option<bool>,
    pub dazzle: Option<bool>,
}

/// Vendor display names for the `Light*` effect types (from the webapp i18n).
pub const LIGHT_TYPE_LABELS: &[(&str, &str)] = &[
    ("LightAPMBreatheCycle", "Breathing"),
    ("LightAlwaysOn", "Constant Light"),
    ("LightBreath", "Breathing"),
    ("LightCircleWave", "Loop"),
    ("LightConverage", "Layers"),
    ("LightDazzing", "Color Grid"),
    ("LightFireWorks", "Endless"),
    ("LightGreedySnake", "Snake Game"),
    ("LightKaleidoscope", "Color Spring"),
    ("LightLaser", "Radiant"),
    ("LightLineWave", "Neon"),
    ("LightMeteor", "Meteor"),
    ("LightMusicFollow", "Music Sync"),
    ("LightMusicFollow2", "Music Sync"),
    ("LightMusicFollow3", "Music Sync 3"),
    ("LightNeon", "Spectrum Cycle"),
    ("LightObliqueWave", "Oblique Wave"),
    ("LightOff", "Off"),
    ("LightPressAction", "Shadow"),
    ("LightPressActionOff", "Silent Snow"),
    ("LightRainDown", "Snowfall"),
    ("LightRaindrop", "Star Dots"),
    ("LightRingWaterFall", "Ring Waterfall"),
    ("LightRipple", "Water Ripple"),
    ("LightRoundRipple", "Fireworks"),
    ("LightScreenColor", "Light Shadow"),
    ("LightSineWave", "Sine Wave"),
    ("LightSingleRipple", "Laser"),
    ("LightSnake", "Flow"),
    ("LightSpectrumCycle", "Spectrum Cycle"),
    ("LightStarry", "Starlight"),
    ("LightTrain", "Train"),
    ("LightUserColor", "Light Effect Edit"),
    ("LightUserPicture", "Custom"),
    ("LightWaterFall", "Waterfall"),
    ("LightWave", "Flowing Light"),
    ("LightYC3123UserPicture", "Custom"),
];

/// Human name for a vendor `Light*` type.
pub fn light_type_label(kind: &str) -> &str {
    LIGHT_TYPE_LABELS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, label)| *label)
        .unwrap_or_else(|| kind.strip_prefix("Light").unwrap_or(kind))
}

/// One selectable switch ("axis") type: global wire index + vendor name.
#[derive(Serialize, Clone)]
pub struct SwitchTypeOption {
    pub index: u8,
    pub name: String,
}

/// Resolve a model's supported switch names to wire indices, applying the
/// vendor's per-model display-name overrides (FUN60 PRO shows 高特 as 炫光).
pub fn switch_type_options(
    supported: &[String],
    special: &BTreeMap<String, String>,
) -> Vec<SwitchTypeOption> {
    supported
        .iter()
        .filter_map(|name| {
            monsgeek_keyboard::magnetism::switch_type_index(name).map(|index| SwitchTypeOption {
                index,
                name: special.get(name).cloned().unwrap_or_else(|| name.clone()),
            })
        })
        .collect()
}

#[derive(Serialize)]
pub struct PatchSnapshot {
    pub version: u8,
    pub capabilities: u16,
    pub name: String,
    pub standard_rt: bool,
    pub turbo: bool,
    pub priority_scan: bool,
    pub bench_hist: bool,
    pub bench_in_lat: bool,
    pub bench_col: bool,
    pub bench_perf: bool,
}

#[derive(Serialize)]
pub struct OptionsSnapshot {
    pub os_mode: u8,
    pub fn_layer: u8,
    pub anti_mistouch: bool,
    pub rt_stability: u8,
    pub wasd_swap: bool,
}

#[derive(Serialize)]
pub struct KeySnapshot {
    pub index: u8,
    pub col: u8,
    pub row: u8,
    pub name: String,
    pub actuation_mm: f32,
    pub release_mm: f32,
    pub rt_press_mm: f32,
    pub rt_lift_mm: f32,
    pub bottom_deadzone_mm: f32,
    pub top_deadzone_mm: f32,
    pub mode: String,
    pub rapid_trigger: bool,
    pub snaptap_partner: Option<u8>,
    /// Global switch-type index (`0xFC` table), 0 when unavailable.
    pub switch_type: u8,
    pub switch_type_name: Option<String>,
}

#[derive(Serialize)]
pub struct LedSnapshot {
    pub mode: u8,
    pub brightness: u8,
    pub speed: u8,
    pub rainbow: bool,
    /// Effect-specific option from the option byte's high nibble.
    pub option: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Serialize)]
pub struct StatusSnapshot {
    pub connected: bool,
    pub dev_id: u32,
    /// The id was guessed from PID 0x502D because the identity read failed.
    pub identity_fallback: bool,
    pub display_name: String,
    pub layout_source: String,
    pub cols: u8,
    pub version: String,
    pub precision: String,
    /// Raw travel units per millimetre (10 / 20 / 100 / 200), so the UI can
    /// render raw counters exactly instead of assuming 0.01 mm units.
    pub precision_factor: f32,
    pub profile: u8,
    pub polling_hz: u16,
    pub supported_rates: Vec<u16>,
    pub turbo_mode: Option<u8>,
    pub rt_flavour: Option<u8>,
    pub led: Option<LedSnapshot>,
    pub priority_mode: Option<u8>,
    pub priority_mask_hex: Option<String>,
    pub priority_keys: Vec<u8>,
    pub priority_cols: Vec<u8>,
    pub patch: Option<PatchSnapshot>,
    pub options: OptionsSnapshot,
    /// Whether the vendor says this model's switches are hot-swappable, which
    /// is the real gate for the Axis Type (`0xFC`) editor.
    pub axis_type_supported: bool,
    /// Switch/axis types this model accepts (empty when not hot-swappable).
    pub switch_types: Vec<SwitchTypeOption>,
    /// Light effects this model supports (empty when unknown).
    pub light_effects: Vec<LightEffectOption>,
    /// Whether this model has a side-light strip.
    pub has_side_light: bool,
    /// Effects the side strip supports (empty when unknown).
    pub side_light_effects: Vec<LightEffectOption>,
    /// The side strip's own compact effect enum.
    pub side_led_modes: Vec<SideLedModeView>,
    /// Screen capability, if this model has a TFT/OLED display.
    pub screen: Option<ScreenSnapshot>,
    pub keys: Vec<KeySnapshot>,
    /// Actuation ceiling for this board (3.4 mm on the FUN60 Pro).
    pub max_travel_mm: f32,
    /// Ceiling the vendor app uses for settable act/release/RT (3.3 mm here).
    pub trigger_max_mm: f32,
    /// Whether the top deadzone (`0xFB`) can be read and written safely. Stock
    /// v309 mis-indexes it, so the UI must not offer the control there.
    pub top_deadzone_supported: bool,
    /// No battery and no wireless sleep timers on this model.
    pub wired_only: bool,
}

#[derive(Serialize)]
pub struct CalProgress {
    pub calibrated: usize,
    pub total: usize,
    pub missing: Vec<String>,
    pub raw_counts: Vec<KeyCalCount>,
    /// Pages whose latch read never repeated exactly; their values are still
    /// reported but may be one poll stale.
    pub unstable_pages: Vec<u8>,
}

/// A key counts as bottomed out for max calibration once its peak travel is
/// at least 3.00 mm (300 raw units, 0.01 mm each). The stock firmware's own
/// acceptance check only rejects clearly-unpressed keys (>500 ADC counts), so
/// the host-side progress indicator is deliberately a little stricter: it
/// wants a real bottom-out, not a half press.
pub const CAL_DONE_DEPTH_RAW: u16 = 300;

#[derive(Serialize)]
pub struct KeyCalCount {
    pub index: u8,
    pub name: String,
    pub value: u16,
    pub done: bool,
}

#[derive(Serialize)]
pub struct DepthSample {
    pub index: u8,
    pub name: String,
    pub depth_raw: u16,
    pub depth_mm: f32,
}

/// One key's depth-event statistics over an idle capture window.
///
/// Read-only: the magnetism report is enabled and disabled, nothing is stored
/// on the keyboard. A key that never moved emits no events, so an empty table
/// means no drift above the firmware's report threshold -- not necessarily
/// zero drift.
#[derive(Serialize)]
pub struct KeyDrift {
    pub index: u8,
    pub name: String,
    pub events: u32,
    pub first_raw: u16,
    pub last_raw: u16,
    pub min_raw: u16,
    pub max_raw: u16,
    pub span_raw: u16,
}

#[derive(Serialize)]
pub struct BenchResult {
    pub duration_ms: u64,
    pub min_us: f64,
    pub max_us: f64,
    pub last_us: f64,
    pub avg_us: f64,
    pub jitter_us: f64,
    pub freq_hz: f64,
    pub samples: u32,
    /// Raw DWT cycle counts, so the timings can be recomputed for another HCLK.
    pub min_cycles: u32,
    pub max_cycles: u32,
    pub avg_cycles: u32,
    pub last_cycles: u32,
    /// Longest/average matrix-scan body. Comparing these with `max_us`/`avg_us`
    /// separates scan work from post-scan main-loop work.
    pub scan_max_cycles: u32,
    pub scan_avg_cycles: u32,
    pub post_max_cycles: u32,
    pub post_avg_cycles: u32,
    pub scan_max_us: f64,
    pub scan_avg_us: f64,
    pub post_max_us: f64,
    pub post_avg_us: f64,
    /// Post-scan split: exit -> 0x0800FB40 entry, and its tail -> next scan.
    pub to_post_max_us: f64,
    pub to_post_avg_us: f64,
    pub post_tail_max_us: f64,
    pub post_tail_avg_us: f64,
    /// Duration of the stock post-scan routine itself.
    pub post_dur_max_us: f64,
    pub post_dur_avg_us: f64,
    /// Log2 pass-period buckets (bucket 0 below 128 cycles, each next doubles).
    pub hist: [u32; KeyboardInterface::BENCH_HIST_BUCKETS],
    /// Approximate percentiles from the histogram (bucket upper edge).
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    /// Press edge -> EP1 IN completion: per-endpoint max in us (index = EP).
    pub in_latency_ep_max_us: [f64; 8],
    pub in_latency_avg_us: f64,
    pub in_latency_samples: u32,
    pub in_latency_edges: u32,
    /// Worst scan-body time per column, in us (index = column).
    pub scan_max_by_col_us: [f64; KeyboardInterface::BENCH_COL_MAX],
    /// How many passes each column got (validates the priority scheduler).
    pub scan_count_by_col: [u32; KeyboardInterface::BENCH_COL_MAX],
    /// Per-handler max/avg in us and sample counts, in [`HandlerPerf::NAMES`]
    /// order: ADC filter, RT eval, SnapTap eval, watchdog, recorder.
    pub handler_max_us: [f64; 5],
    pub handler_avg_us: [f64; 5],
    pub handler_samples: [u32; 5],
    /// HCLK reported by the firmware (0 when the page is unavailable).
    pub hclk_hz: u32,
    /// USB IN handler and TIM4 main-path ISR brackets, in us.
    pub usb_isr_max_us: f64,
    pub usb_isr_avg_us: f64,
    pub usb_isr_samples: u32,
    /// Wait from first new press to the next 200 Hz post tick.
    pub post_wait_max_us: f64,
    pub post_wait_avg_us: f64,
    pub post_wait_samples: u32,
    pub usb_isr_entries: u32,
    pub pending_arms: u32,
    /// Press->IN split by whether the edge happened inside the 200 Hz path.
    pub post_edge_max_us: f64,
    pub post_edge_avg_us: f64,
    pub post_edge_samples: u32,
    pub direct_edge_max_us: f64,
    pub direct_edge_avg_us: f64,
    pub direct_edge_samples: u32,
    /// Full actuation crossing -> EP1 IN completion, in us. This is the
    /// firmware-observed end-to-end number (scan wait + filter + report).
    pub edge_to_in_max_us: f64,
    pub edge_to_in_avg_us: f64,
    pub edge_to_in_samples: u32,
    pub assumed_clock_hz: f64,
}

fn find_data_file(filename: &str) -> Option<PathBuf> {
    let candidates = [
        Path::new("data").join(filename),
        Path::new("../data").join(filename),
        Path::new("../../data").join(filename),
    ];
    for p in candidates {
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let p = ancestor.join("data").join(filename);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn lookup_matrix(vid: u16, pid: u16, dev_id: u32) -> Option<MatrixEntry> {
    let path = find_data_file("device_matrices.json")?;
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: MatricesFile = serde_json::from_str(&text).ok()?;
    let exact = format!("{vid}:{pid}:{dev_id}");
    if let Some(m) = parsed.devices.get(&exact) {
        return serde_json::from_value(serde_json::to_value(MatrixRef {
            name: &m.name,
            display_name: &m.display_name,
            key_count: m.key_count,
            key_names: &m.key_names,
            non_analog_positions: &m.non_analog_positions,
        }).ok()?).ok();
    }
    let suffix = format!(":{dev_id}");
    parsed
        .devices
        .into_iter()
        .find(|(k, _)| k.ends_with(&suffix))
        .map(|(_, v)| v)
}

fn lookup_device(vid: u16, pid: u16, dev_id: u32) -> Option<DeviceJsonEntry> {
    let path = find_data_file("devices.json")?;
    let text = std::fs::read_to_string(path).ok()?;
    let parsed: DevicesJsonFile = serde_json::from_str(&text).ok()?;
    find_device_in_list(&parsed.devices, vid, pid, dev_id).cloned()
}

fn find_device_in_list(
    devices: &[DeviceJsonEntry],
    vid: u16,
    pid: u16,
    dev_id: u32,
) -> Option<&DeviceJsonEntry> {
    let target_id = i32::try_from(dev_id).ok()?;
    devices
        .iter()
        .find(|d| d.id == target_id && d.vid == vid && d.pid == pid)
        .or_else(|| devices.iter().find(|d| d.id == target_id))
}

pub(crate) fn hid_usage_name(code: u8) -> &'static str {
    match code {
        0x04..=0x1D => {
            const LETTERS: [&str; 26] = [
                "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M",
                "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
            ];
            LETTERS[(code - 0x04) as usize]
        }
        0x1E..=0x26 => {
            const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
            DIGITS[(code - 0x1E) as usize]
        }
        0x27 => "0",
        0x28 => "Enter",
        0x29 => "Escape",
        0x2A => "Backspace",
        0x2B => "Tab",
        0x2C => "Space",
        0x2D => "-",
        0x2E => "=",
        0x2F => "[",
        0x30 => "]",
        0x31 => "\\",
        0x32 => "#",
        0x33 => ";",
        0x34 => "'",
        0x35 => "`",
        0x36 => ",",
        0x37 => ".",
        0x38 => "/",
        0x39 => "CapsLock",
        0x3A..=0x45 => {
            const FKEYS: [&str; 12] = [
                "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
            ];
            FKEYS[(code - 0x3A) as usize]
        }
        0x46 => "PrintScr",
        0x47 => "ScrollLock",
        0x48 => "Pause",
        0x49 => "Insert",
        0x4A => "Home",
        0x4B => "PageUp",
        0x4C => "Delete",
        0x4D => "End",
        0x4E => "PageDown",
        0x4F => "Right",
        0x50 => "Left",
        0x51 => "Down",
        0x52 => "Up",
        0x53 => "NumLock",
        0x54 => "KP/",
        0x55 => "KP*",
        0x56 => "KP-",
        0x57 => "KP+",
        0x58 => "KPEnter",
        0x59..=0x61 => {
            const KP: [&str; 9] = ["KP1", "KP2", "KP3", "KP4", "KP5", "KP6", "KP7", "KP8", "KP9"];
            KP[(code - 0x59) as usize]
        }
        0x62 => "KP0",
        0x63 => "KP.",
        0x64 => "NonUS\\",
        0x65 => "App",
        0x66 => "Power",
        0x67 => "KP=",
        0xE0 => "LCtrl",
        0xE1 => "LShift",
        0xE2 => "LAlt",
        0xE3 => "LGUI",
        0xE4 => "RCtrl",
        0xE5 => "RShift",
        0xE6 => "RAlt",
        0xE7 => "RGUI",
        _ => "",
    }
}

/// Decode base-layer key names from a raw `GET_KEYMATRIX` byte buffer (4 bytes/slot).
pub fn decode_keymatrix_names(data: &[u8]) -> Vec<String> {
    let slots = (data.len() / 4).min(126);
    let mut names = Vec::with_capacity(slots);
    for idx in 0..slots {
        let s = &data[idx * 4..idx * 4 + 4];
        let name = if s == [0, 0, 0, 0] {
            ""
        } else if s[0] == 10 && s[1] == 1 {
            "Fn"
        } else if s[0] == 0 && s[2] >= 0x04 {
            hid_usage_name(s[2])
        } else {
            ""
        };
        names.push(name.to_string());
    }
    names
}

/// Pages read for one keymatrix view: 8 x 64 bytes covers the full 126-slot
/// matrix (4 bytes per slot), so no binding ever lands off the end.
pub const LAYER_PAGES: usize = 8;

/// Logical positions in one keymatrix or Fn view. Eight pages read 128 slots,
/// but the vendor table is 126 positions (9 × 56 bytes); the last two slots are
/// padding and the firmware rejects writes to them.
pub const LAYER_POSITIONS: usize = 126;

/// One keymatrix slot as shown by the layers editor.
#[derive(Serialize)]
pub struct LayerEntry {
    pub index: u8,
    pub name: String,
    /// Second config byte: the HID usage for a standard key, 0 for transparent.
    pub code: u8,
    /// "key", "fn", "empty" (all-zero) or "other" (mode/media binding).
    pub kind: String,
    pub raw: [u8; 4],
}

/// Curated `SPECIAL_FN` (config type 10) actions for the Fn-table editor.
///
/// Sub-ids match `iot_driver::key_action::special_fn` (verified against v407
/// `keycode_dispatch` case 10). Entries are `(label, sub, b2, b3)`.
pub const FN_ACTIONS: &[(&str, u8, u8, u8)] = &[
    ("Fn (hold layer)", 1, 0, 0),
    ("Game mode (hold)", 2, 0, 0),
    ("Win lock toggle", 3, 0, 0),
    ("OS mode cycle", 5, 3, 0),
    ("OS mode: Windows", 5, 0, 0),
    ("OS mode: macOS", 5, 1, 0),
    ("OS mode: iOS", 5, 2, 0),
    ("Pair device", 8, 0, 0),
    ("Fn layer toggle", 9, 0, 0),
    ("WASD/arrows swap", 0x0a, 0, 0),
    ("NKRO toggle", 0x0b, 0, 0),
    ("Fn lock", 0x0c, 0, 0),
    ("Report mode toggle", 0x0d, 0, 0),
    ("Knob mode toggle", 0x0e, 0, 0),
];

/// One Fn action as served to the web UI.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FnActionView {
    pub index: u8,
    pub label: String,
    pub sub: u8,
    pub b2: u8,
    pub b3: u8,
    pub raw: [u8; 4],
}

/// All Fn actions with their exact 4-byte config payloads.
pub fn fn_action_list() -> Vec<FnActionView> {
    FN_ACTIONS
        .iter()
        .enumerate()
        .map(|(i, &(label, sub, b2, b3))| FnActionView {
            index: i as u8,
            label: label.to_string(),
            sub,
            b2,
            b3,
            raw: [10, sub, b2, b3],
        })
        .collect()
}

fn decode_keymatrix_entry(s: &[u8]) -> (String, u8, &'static str) {
    if s == [0, 0, 0, 0] {
        (String::new(), 0, "empty")
    } else if s[0] == 10 && s[1] == 1 {
        ("Fn".to_string(), s[2], "fn")
    } else if s[0] == 0 && s[2] >= 0x04 {
        (hid_usage_name(s[2]).to_string(), s[2], "key")
    } else {
        (
            format!("type {} {:02x} {:02x} {:02x}", s[0], s[1], s[2], s[3]),
            s[2],
            "other",
        )
    }
}

/// Read one keymatrix view: a key layout layer (`fn_sys = None`, layer 0-3) or
/// the Fn table (`fn_sys = Some(0|1)` for Windows/Mac).
///
/// Read-only; the returned `index` is the matrix position (`col * 6 + row`).
pub fn read_layer(
    ctx: &BoardContext,
    profile: u8,
    layer: u8,
    fn_sys: Option<u8>,
) -> Result<Vec<LayerEntry>, String> {
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    let data = match fn_sys {
        Some(sys) => ctx.kb.get_fn_keymatrix(prof, sys.min(1), LAYER_PAGES),
        None => {
            let l = KeymatrixLayer::try_from(layer).map_err(|e| e.to_string())?;
            ctx.kb.get_keymatrix(prof, l, LAYER_PAGES)
        }
    }
    .map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(data.len() / 4);
    for (i, chunk) in data.as_chunks::<4>().0.iter().enumerate().take(LAYER_POSITIONS) {
        let (name, code, kind) = decode_keymatrix_entry(chunk);
        out.push(LayerEntry {
            index: i as u8,
            name,
            code,
            kind: kind.to_string(),
            raw: [chunk[0], chunk[1], chunk[2], chunk[3]],
        });
    }
    Ok(out)
}

/// Copy one keymatrix layer onto another in the same profile, or swap them.
///
/// Uses the vendor's paged `SET_KEYMATRIX` form (126 positions, 9 pages), so a
/// whole layer is nine reports instead of 126 per-key writes. Returns how many
/// entries were written. The Fn table is a separate store and is not handled
/// here.
pub fn copy_layer(
    ctx: &BoardContext,
    profile: u8,
    from: u8,
    to: u8,
    swap: bool,
) -> Result<usize, String> {
    if from == to {
        return Ok(0);
    }
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    let src_layer = KeymatrixLayer::try_from(from).map_err(|e| e.to_string())?;
    let dst_layer = KeymatrixLayer::try_from(to).map_err(|e| e.to_string())?;

    let src = ctx
        .kb
        .get_keymatrix(prof, src_layer, LAYER_PAGES)
        .map_err(|e| e.to_string())?;
    let dst = if swap {
        Some(
            ctx.kb
                .get_keymatrix(prof, dst_layer, LAYER_PAGES)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };

    let bytes = KeyboardInterface::KEYMATRIX_TABLE_BYTES;
    ctx.kb
        .set_keymatrix_paged(prof, dst_layer, &src[..bytes])
        .map_err(|e| e.to_string())?;
    let mut written = bytes / 4;
    if let Some(dst) = dst {
        ctx.kb
            .set_keymatrix_paged(prof, src_layer, &dst[..bytes])
            .map_err(|e| e.to_string())?;
        written += bytes / 4;
    }
    Ok(written)
}

/// Copy one Fn table (Windows/Mac) onto the other, or swap them, for a profile.
///
/// Uses the vendor's paged SET_FN form, so a whole table costs one settle
/// rather than one per key.
pub fn copy_fn_view(
    ctx: &BoardContext,
    profile: u8,
    from: u8,
    to: u8,
    swap: bool,
) -> Result<usize, String> {
    if from == to {
        return Ok(0);
    }
    if from > 1 || to > 1 {
        return Err("Fn table index must be 0 (Windows) or 1 (Mac)".to_string());
    }
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    let src = ctx
        .kb
        .get_fn_keymatrix(prof, from, LAYER_PAGES)
        .map_err(|e| e.to_string())?;
    let dst = if swap {
        Some(
            ctx.kb
                .get_fn_keymatrix(prof, to, LAYER_PAGES)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let bytes = monsgeek_keyboard::KeyboardInterface::FN_TABLE_BYTES;
    ctx.kb
        .set_fn_matrix_paged(to, prof, &src[..bytes])
        .map_err(|e| e.to_string())?;
    let mut written = bytes / 4;
    if let Some(dst) = dst {
        ctx.kb
            .set_fn_matrix_paged(from, prof, &dst[..bytes])
            .map_err(|e| e.to_string())?;
        written += bytes / 4;
    }
    Ok(written)
}

/// Keep only entries the firmware can address (positions 0-125).
pub fn valid_layer_entries(entries: &[(u8, [u8; 4])]) -> Vec<(u8, [u8; 4])> {
    entries
        .iter()
        .copied()
        .filter(|(key, _)| (*key as usize) < LAYER_POSITIONS)
        .collect()
}

/// Restore a whole keymatrix/Fn view from a backup (full 4-byte entries).
///
/// Writes every entry first and reads the view back once: a per-key read-back
/// would turn a restore into hundreds of round trips.
pub fn restore_layer_view(
    ctx: &BoardContext,
    profile: u8,
    layer: u8,
    fn_sys: Option<u8>,
    entries: &[(u8, [u8; 4])],
) -> Result<Vec<LayerEntry>, String> {
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    let km_layer = match fn_sys {
        Some(_) => None,
        None => Some(KeymatrixLayer::try_from(layer).map_err(|e| e.to_string())?),
    };
    // Old backups hold 128 slots; positions 126/127 are padding and the
    // firmware rejects them.
    let valid = valid_layer_entries(entries);
    let last = valid.len().saturating_sub(1);
    for (i, (key, raw)) in valid.iter().enumerate() {
        match fn_sys {
            Some(sys) => ctx
                .kb
                .set_fn_config_for_sys(sys.min(1), prof, *key, *raw)
                .map_err(|e| format!("key {key}: {e}"))?,
            None => {
                // The commit flag is the firmware's flash-dirty bit: it persists
                // every RAM write since the last commit. Committing per key made
                // a 100-key restore pay 100 settle delays; commit once at the end.
                let commit = i == last;
                ctx.kb
                    .set_keymatrix_config(
                        prof,
                        *key,
                        km_layer.expect("set when fn_sys is None"),
                        *raw,
                        commit,
                    )
                    .map_err(|e| format!("key {key}: {e}"))?
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    // The board can answer the first read after a write with the previous
    // state, so poll until the restored entries appear (bounded) instead of
    // reporting one possibly-stale read as success.
    let mut last_read = Vec::new();
    for attempt in 0..8 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(90));
        }
        let got = read_layer(ctx, profile, layer, fn_sys)?;
        let matches = valid.iter().all(|(key, raw)| {
            got.iter()
                .find(|e| e.index == *key)
                .is_some_and(|e| e.raw == *raw)
        });
        last_read = got;
        if matches {
            break;
        }
    }
    Ok(last_read)
}

/// Assign a standard HID usage to one key on a keymatrix view, then read it
/// back from the device.
///
/// `usage = 0` writes a transparent entry on overlay layers; on the base layer
/// it disables the key (the UI warns about that).
pub fn write_layer_key(
    ctx: &BoardContext,
    profile: u8,
    layer: u8,
    fn_sys: Option<u8>,
    key: u8,
    usage: u8,
) -> Result<LayerEntry, String> {
    write_layer_raw(ctx, profile, layer, fn_sys, key, [0, 0, usage, 0])
}

/// Write a full 4-byte config to one key of a layer view.
///
/// This is the Fn-action path as well: a `SPECIAL_FN` entry is
/// `[10, sub, b2, b3]`. Reads back until the stored entry matches (bounded),
/// because the board can answer the first read after a write with the
/// previous state.
pub fn write_layer_raw(
    ctx: &BoardContext,
    profile: u8,
    layer: u8,
    fn_sys: Option<u8>,
    key: u8,
    raw: [u8; 4],
) -> Result<LayerEntry, String> {
    if key as usize >= LAYER_POSITIONS {
        return Err(format!(
            "key {key} out of range (max {})",
            LAYER_POSITIONS - 1
        ));
    }
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    match fn_sys {
        Some(sys) => ctx
            .kb
            .set_fn_config_for_sys(sys.min(1), prof, key, raw)
            .map_err(|e| e.to_string())?,
        None => {
            let l = KeymatrixLayer::try_from(layer).map_err(|e| e.to_string())?;
            ctx.kb
                .set_keymatrix_config(prof, key, l, raw, true)
                .map_err(|e| e.to_string())?;
        }
    }
    // Report what the device actually stored, not what we asked for.
    let mut last = None;
    for attempt in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 { 40 } else { 90 }));
        let entries = read_layer(ctx, profile, layer, fn_sys)?;
        let entry = entries
            .into_iter()
            .find(|e| e.index == key)
            .ok_or_else(|| format!("key {key} missing from read-back"))?;
        if entry.raw == raw {
            return Ok(entry);
        }
        last = Some(entry);
    }
    Err(match last {
        Some(entry) => format!(
            "key {key} did not persist: wrote {:?}, device reads {:?}",
            raw, entry.raw
        ),
        None => format!("key {key}: no read-back after write"),
    })
}

/// Every HID usage this firmware's keymatrix decoder knows, for editor pickers.
pub fn hid_usage_list() -> Vec<(u8, String)> {
    (0u16..=255)
        .filter_map(|u| {
            let name = hid_usage_name(u as u8);
            (!name.is_empty()).then(|| (u as u8, name.to_string()))
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MatrixRef<'a> {
    name: &'a str,
    display_name: &'a str,
    key_count: u16,
    key_names: &'a [Option<String>],
    non_analog_positions: &'a Option<Vec<u8>>,
}

/// Rank a transport for "which interface should we talk to".
///
/// Wired is fastest (direct USB), then the 2.4 GHz dongle relay, then BLE.
pub fn device_rank(transport: monsgeek_transport::TransportType) -> u8 {
    use monsgeek_transport::TransportType;
    match transport {
        TransportType::HidWired => 0,
        TransportType::HidDongle => 1,
        TransportType::Bluetooth => 2,
        _ => 3,
    }
}

/// Pick one discovered interface: an explicit path wins, otherwise the fastest
/// transport. Returns `None` when nothing was discovered.
pub fn choose_device<'a>(
    devices: &'a [monsgeek_transport::DiscoveredDevice],
    target: Option<&str>,
) -> Option<&'a monsgeek_transport::DiscoveredDevice> {
    if let Some(path) = target
        && let Some(found) = devices
            .iter()
            .find(|d| d.info.device_path == path)
    {
        return Some(found);
    }
    devices
        .iter()
        .min_by_key(|d| device_rank(d.info.transport_type))
}

/// One selectable interface for the web device switcher.
#[derive(Serialize)]
pub struct DeviceEntry {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub transport: String,
    pub product: Option<String>,
    pub active: bool,
}

/// Every discovered interface, with the one the server would use marked active.
pub fn list_boards(target: Option<&str>) -> Result<Vec<DeviceEntry>, String> {
    let devices = list_devices_sync().map_err(|e| e.to_string())?;
    let preferred = choose_device(&devices, target)
        .map(|d| d.info.device_path.clone());
    Ok(devices
        .iter()
        .map(|d| DeviceEntry {
            path: d.info.device_path.clone(),
            vid: d.info.vid,
            pid: d.info.pid,
            transport: format!("{:?}", d.info.transport_type).to_lowercase(),
            product: d.info.product_name.clone(),
            active: preferred.as_deref() == Some(d.info.device_path.as_str()),
        })
        .collect())
}

pub fn connect_board() -> Result<BoardContext, Box<dyn std::error::Error>> {
    connect_board_at(None)
}

/// Resolve the device id when `GET_USB_VERSION` did not answer.
///
/// PID `0x502D` is shared by dozens of models (FUN60 Pro, FUN60 Ultra, FUN75
/// and many rebrands), so forcing 2304 is a last-resort guess for the board
/// this project targets. The returned flag lets the UI say the identity was
/// inferred instead of read.
fn resolve_dev_id(probed: u32, pid: u16) -> (u32, bool) {
    if probed == 0 && pid == 0x502D {
        (2304, true)
    } else {
        (probed, false)
    }
}

/// Connect to a specific interface path, or the preferred one when `None`.
pub fn connect_board_at(target: Option<&str>) -> Result<BoardContext, Box<dyn std::error::Error>> {
    let devices = list_devices_sync()?;
    // Deterministic preference instead of "whatever enumerated first".
    let dev = choose_device(&devices, target).ok_or("No MonsGeek/Akko HID device found")?;
    let vid = dev.info.vid;
    let pid = dev.info.pid;
    let flow = open_device_sync(dev)?;

    // Probe dev_id & version before full KeyboardInterface setup
    let probe_kb = KeyboardInterface::new(flow.clone(), 84, true, ProtocolFamily::Ry5088);
    let (dev_id, identity_fallback) = resolve_dev_id(probe_kb.get_device_id().unwrap_or(0), pid);
    if identity_fallback {
        eprintln!(
            "[warn] device id read failed; assuming FUN60 PRO (2304) from PID 0x502D \
             (that PID is shared by many models - verify the layout)"
        );
    }
    let version = probe_kb.get_version().unwrap_or_else(|_| monsgeek_keyboard::FirmwareVersion::new(0x0309));
    let precision = probe_kb.get_precision().unwrap_or_default();

    let dev_meta = lookup_device(vid, pid, dev_id);
    let has_magnetism = dev_meta.as_ref().map(|d| d.has_magnetism()).unwrap_or(true);
    // Axis Type is only offered for hot-swappable models by the vendor app.
    let axis_type_supported = dev_meta
        .as_ref()
        .and_then(|d| d.hot_swap)
        .unwrap_or(false);
    let switch_types = dev_meta
        .as_ref()
        .map(|d| switch_type_options(&d.supported_switch_types, &d.special_switch_display_name))
        .unwrap_or_default();
    let light_effects: Vec<LightEffectOption> = dev_meta
        .as_ref()
        .map(|d| {
            d.light_effects
                .iter()
                .map(|e| LightEffectOption {
                    mode: e.mode,
                    name: light_type_label(&e.kind).to_string(),
                    max_value: e.max_value,
                    max_speed: e.max_speed,
                    options: e.options.clone(),
                    rgb: e.rgb,
                    dazzle: e.dazzle,
                })
                .collect()
        })
        .unwrap_or_default();
    let has_side_light = dev_meta
        .as_ref()
        .and_then(|d| d.has_side_light)
        .unwrap_or(false);
    let side_light_effects: Vec<LightEffectOption> = dev_meta
        .as_ref()
        .map(|d| {
            d.side_light_effects
                .iter()
                .map(|e| LightEffectOption {
                    mode: e.mode,
                    name: light_type_label(&e.kind).to_string(),
                    max_value: e.max_value,
                    max_speed: e.max_speed,
                    options: e.options.clone(),
                    rgb: e.rgb,
                    dazzle: e.dazzle,
                })
                .collect()
        })
        .unwrap_or_default();
    let screen = dev_meta
        .as_ref()
        .and_then(|d| d.screen.as_ref())
        .and_then(screen_snapshot);
    let matrix = lookup_matrix(vid, pid, dev_id);
    let meta_name = dev_meta
        .as_ref()
        .map(|d| {
            if d.display_name.is_empty() {
                d.name.clone()
            } else {
                d.display_name.clone()
            }
        })
        .unwrap_or_default();

    let (display_name, matrix_name, key_names, non_analog, scan_extent, layout_source) =
        if let Some(m) = matrix {
            let names: Vec<String> = m
                .key_names
                .iter()
                .map(|o| o.clone().unwrap_or_default())
                .collect();
            let last_named = names
                .iter()
                .rposition(|n| !n.is_empty() && n != "?")
                .map(|i| i + 1)
                .unwrap_or(m.key_count as usize);
            let extent = last_named.max(m.key_count as usize).min(126) as u8;
            let disp = if !m.display_name.is_empty() {
                m.display_name
            } else if !meta_name.is_empty() {
                meta_name
            } else {
                format!("RY5088 ({dev_id})")
            };
            (
                disp,
                Some(m.name),
                names,
                m.non_analog_positions.unwrap_or_default(),
                extent,
                "device_matrices.json".to_string(),
            )
        } else if dev_id == 2304 {
            let names: Vec<String> = FUN60_PRO_2304_NAMES.iter().map(|s| (*s).to_string()).collect();
            (
                "FUN60 PRO".to_string(),
                Some("ry5088_akko_fun60pro_1m_8k".to_string()),
                names,
                Vec::new(),
                84,
                "builtin-2304".to_string(),
            )
        } else {
            let probed = probe_kb
                .get_keymatrix(Profile::default(), KeymatrixLayer::BASE, 8)
                .map(|raw| decode_keymatrix_names(&raw))
                .unwrap_or_default();
            let last_probed = probed
                .iter()
                .rposition(|n| !n.is_empty())
                .map(|i| i + 1)
                .unwrap_or(0);
            let fallback_count = dev_meta
                .as_ref()
                .and_then(|d| d.key_count)
                .unwrap_or(84) as usize;
            let extent = last_probed.max(fallback_count).clamp(60, 126) as u8;
            let disp = if !meta_name.is_empty() {
                meta_name
            } else {
                format!("RY5088 ({dev_id})")
            };
            let source = if last_probed > 0 {
                "live-keymatrix"
            } else {
                "generic"
            };
            (
                disp,
                dev_meta.as_ref().map(|d| d.name.clone()),
                probed,
                Vec::new(),
                extent,
                source.to_string(),
            )
        };

    let protocol = ProtocolFamily::detect(matrix_name.as_deref(), pid);
    let mut kb = KeyboardInterface::new(flow, scan_extent, has_magnetism, protocol);
    // The vendor database knows each model's real travel span; use it instead
    // of the per-device-id fallback when present.
    if let Some(max) = dev_meta
        .as_ref()
        .and_then(|d| d.travel_setting.as_ref())
        .and_then(|t| t.travel.as_ref())
        .and_then(|r| r.max)
    {
        kb.set_max_travel_mm(max);
    }
    let rates = dev_meta
        .as_ref()
        .map(|d| d.supported_rates())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| {
            if dev_id == 2304 {
                vec![8000, 4000, 2000, 1000, 500, 250, 125]
            } else {
                vec![1000, 500, 250, 125]
            }
        });
    if !rates.is_empty() {
        kb.set_polling_rates(rates.clone());
    }
    kb.set_matrix_key_names(key_names);
    kb.set_non_analog_positions(non_analog);

    if let Ok(prof) = kb.get_profile() {
        kb.set_active_profile(prof);
    }

    let mut real_keys = BTreeSet::new();
    for i in 0..kb.matrix_positions() as usize {
        let name = kb.matrix_key_name(i);
        if !name.is_empty() && name != "?" && !kb.is_non_analog(i) {
            real_keys.insert(i);
        }
    }

    let patch = kb.get_patch_info().ok().flatten();
    let max_travel_mm = kb.max_travel_mm();
    // The vendor app stops actuation/release 0.1 mm short of the physical
    // bottom; calibration still uses the full travel.
    let trigger_max_mm = if dev_id == 2304 {
        (max_travel_mm - 0.1).max(0.1)
    } else {
        max_travel_mm
    };

    Ok(BoardContext {
        kb: std::sync::Arc::new(kb),
        dev_id,
        identity_fallback,
        max_travel_mm,
        trigger_max_mm,
        axis_type_supported,
        switch_types,
        light_effects,
        has_side_light,
        side_light_effects,
        magnetic_mode_readback: magnetic_mode_readback_supported(dev_id),
        screen,
        deadzone_cache: Mutex::new(None),
        axis_types_cache: Mutex::new(None),
        rt_sensitivity_cache: Mutex::new(None),
        scalar_cache: Mutex::new(None),
        version: version.format_dotted(),
        version_raw: version.raw,
        precision,
        display_name,
        layout_source,
        supported_rates: rates,
        real_keys,
        patch,
    })
}

pub fn resolve_key(kb: &KeyboardInterface, token: &str) -> Result<u8, String> {
    let trimmed = token.trim();
    // `#N` is unambiguously a position; a bare number is only a fallback after
    // names, so "1" means the 1 key rather than matrix position 1.
    if let Some(num_str) = trimmed.strip_prefix('#') {
        let idx: u8 = num_str
            .parse()
            .map_err(|_| format!("invalid key index '{num_str}'"))?;
        if idx < kb.matrix_positions() {
            return Ok(idx);
        }
        return Err(format!(
            "key index {idx} out of range (max {})",
            kb.matrix_positions().saturating_sub(1)
        ));
    }
    if let Some(idx) = kb.matrix_key_index(trimmed) {
        return Ok(idx);
    }
    if let Ok(idx) = trimmed.parse::<u8>() {
        if idx < kb.matrix_positions() {
            return Ok(idx);
        }
        return Err(format!(
            "key index {idx} out of range (max {})",
            kb.matrix_positions().saturating_sub(1)
        ));
    }
    Err(format!("unknown key '{trimmed}'"))
}

pub fn mode_name(mode: KeyMode) -> &'static str {
    match mode {
        KeyMode::Normal => "normal",
        KeyMode::DynamicKeystroke => "dks",
        KeyMode::ModTap => "modtap",
        KeyMode::ToggleHold => "toggle_hold",
        KeyMode::ToggleDots => "toggle_dots",
        KeyMode::SnapTap => "snaptap",
        KeyMode::Unknown(_) => "unknown",
    }
}

pub fn parse_mode(s: &str) -> Result<KeyMode, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" | "0" => Ok(KeyMode::Normal),
        "dks" | "2" => Ok(KeyMode::DynamicKeystroke),
        "modtap" | "mt" | "3" => Ok(KeyMode::ModTap),
        "toggle_hold" | "toggle-hold" | "4" => Ok(KeyMode::ToggleHold),
        "toggle_dots" | "toggle-dots" | "5" => Ok(KeyMode::ToggleDots),
        "snaptap" | "snap" | "7" => Ok(KeyMode::SnapTap),
        other => Err(format!("invalid mode '{other}'")),
    }
}

pub fn read_snapshot(ctx: &BoardContext) -> Result<StatusSnapshot, KeyboardError> {
    let profile = ctx.kb.get_profile().unwrap_or_default().get();
    let polling_hz = ctx
        .kb
        .get_polling_rate()
        .map(|r| r.to_hz())
        .unwrap_or(0);
    let patch: Option<PatchInfo> = ctx.patch.clone();
    let has_std_rt = patch.as_ref().is_some_and(|p| p.capabilities & (1 << 7) != 0);
    // These three are host-written only (Turbo, RT flavour, Priority), so
    // cache them until one of their writers invalidates the entry.
    let has_turbo = patch.as_ref().is_some_and(|p| p.has_turbo());
    let has_priority = patch.as_ref().is_some_and(|p| p.has_priority_scan());
    let scalars = {
        let mut cache = ctx
            .scalar_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.is_none() {
            *cache = Some(CachedScalars {
                turbo: if has_turbo {
                    ctx.kb.get_turbo_mode().ok()
                } else {
                    None
                },
                rt_flavour: if has_std_rt || ctx.version_raw >= 0x0400 {
                    ctx.kb.get_rt_flavour().ok()
                } else {
                    None
                },
                priority: if has_priority {
                    ctx.kb.get_priority_mask().ok()
                } else {
                    None
                },
            });
        }
        cache.as_ref().expect("filled above").clone()
    };
    let turbo_mode = scalars.turbo;
    let rt_flavour = scalars.rt_flavour;
    let (priority_mode, priority_mask) = match scalars.priority {
        Some((mode, mask)) => (Some(mode), Some(mask)),
        None => (None, None),
    };
    let priority_keys: Vec<u8> = match (priority_mode, priority_mask) {
        (Some(m), Some(mask)) => decode_priority_keys(m, mask)
            .into_iter()
            // Ignore anything that is not an analog key on this board, so a
            // stale mask can never label a matrix gap as a priority key.
            .filter(|&idx| ctx.real_keys.contains(&(idx as usize)))
            .collect(),
        _ => Vec::new(),
    };
    let priority_cols = keys_columns(&priority_keys);
    let priority_mask_hex = priority_mask.map(|m| format!("0x{m:016x}"));
    let opts = ctx.kb.get_kb_options().unwrap_or_default();
    let led = ctx.kb.get_led_params().ok().map(|p| LedSnapshot {
        mode: p.mode as u8,
        brightness: p.brightness,
        speed: p.speed,
        rainbow: (p.direction & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
        option: p.direction >> 4,
        r: p.color.r,
        g: p.color.g,
        b: p.color.b,
    });
    // Patch/version identity is cached in the BoardContext, so don't spend two
    // HID round trips re-reading it for every status snapshot.
    let top_supported = ctx.patch.is_some() || ctx.version_raw >= 1024;
    let mut all = ctx
        .kb
        .get_all_triggers_with_options(top_supported, false, false)?;
    let kc = ctx.kb.matrix_positions() as usize;
    let pages_u16 = (kc * 2).div_ceil(64);

    // Deadzone tables are host-written and rarely change: read them once and
    // reuse until a write invalidates the cache. This removes 6 HID pages from
    // most status reads.
    let (bottom_dz, top_dz) = {
        let mut cache = ctx
            .deadzone_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match cache.as_ref() {
            Some((b, t)) => (b.clone(), t.clone()),
            None => {
                let bottom = ctx
                    .kb
                    .get_magnetism(mag_cmd::BOTTOM_DEADZONE, pages_u16)
                    .unwrap_or_default();
                let top = if top_supported {
                    ctx.kb
                        .get_magnetism(mag_cmd::TOP_DEADZONE, pages_u16)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let pair = (
                    TriggerSettings::decode_u16_values(&bottom, kc),
                    TriggerSettings::decode_u16_values(&top, kc),
                );
                *cache = Some(pair.clone());
                pair
            }
        }
    };
    all.bottom_deadzone = bottom_dz;
    all.top_deadzone = top_dz;

    // Same for RT press/lift sensitivity: host-written, so cache until a
    // write invalidates it. Saves 6 more HID pages per status read.
    let (rt_press, rt_lift) = {
        let mut cache = ctx
            .rt_sensitivity_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match cache.as_ref() {
            Some((p, l)) => (p.clone(), l.clone()),
            None => {
                let press = ctx
                    .kb
                    .get_magnetism(mag_cmd::RT_PRESS, pages_u16)
                    .unwrap_or_default();
                let lift = ctx
                    .kb
                    .get_magnetism(mag_cmd::RT_LIFT, pages_u16)
                    .unwrap_or_default();
                let pair = (
                    TriggerSettings::decode_u16_values(&press, kc),
                    TriggerSettings::decode_u16_values(&lift, kc),
                );
                *cache = Some(pair.clone());
                pair
            }
        }
    };
    all.rt_press = rt_press;
    all.rt_lift = rt_lift;
    // The bind table can only matter when some key is in SnapTap mode; skip
    // its two pages otherwise.
    let st_binds = if needs_snaptap_binds(&all.key_modes) {
        ctx.kb.get_snaptap_binds().unwrap_or_default()
    } else {
        Vec::new()
    };
    // The switch-type table covers the full 128-position matrix. A board that
    // answers but has no table simply reports index 0 for every key.
    let axis_types = if ctx.axis_type_supported {
        let mut cache = ctx
            .axis_types_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match cache.as_ref() {
            Some(v) => v.clone(),
            None => {
                let v = ctx.kb.get_axis_types().unwrap_or_default();
                *cache = Some(v.clone());
                v
            }
        }
    } else {
        Vec::new()
    };

    let prec = ctx.precision;
    let mut keys = Vec::with_capacity(ctx.real_keys.len());
    for &idx in &ctx.real_keys {
        let mb = monsgeek_keyboard::ModeByte::from_u8(all.key_modes.get(idx).copied().unwrap_or(0));
        let act_raw = all.press_travel.get(idx).copied().unwrap_or(0);
        let rel_raw = all.lift_travel.get(idx).copied().unwrap_or(0);
        let rtp_raw = all.rt_press.get(idx).copied().unwrap_or(0);
        let rtl_raw = all.rt_lift.get(idx).copied().unwrap_or(0);
        let bdz_raw = all.bottom_deadzone.get(idx).copied().unwrap_or(0);
        let partner = valid_snaptap_partner(&st_binds, idx, &ctx.real_keys);
        let switch_type = axis_types.get(idx).copied().unwrap_or(0);

        keys.push(KeySnapshot {
            index: idx as u8,
            col: (idx / 6) as u8,
            row: (idx % 6) as u8,
            name: ctx.kb.matrix_key_name(idx).to_string(),
            actuation_mm: TravelDepth::from_raw(act_raw).to_mm(prec),
            release_mm: TravelDepth::from_raw(rel_raw).to_mm(prec),
            rt_press_mm: TravelDepth::from_raw(rtp_raw).to_mm(prec),
            rt_lift_mm: TravelDepth::from_raw(rtl_raw).to_mm(prec),
            bottom_deadzone_mm: TravelDepth::from_raw(bdz_raw).to_mm(prec),
            top_deadzone_mm: TravelDepth::from_raw(
                all.top_deadzone.get(idx).copied().unwrap_or(0),
            )
            .to_mm(prec),
            mode: mode_name(mb.base).to_string(),
            rapid_trigger: mb.rapid_trigger,
            snaptap_partner: partner,
            switch_type,
            switch_type_name: monsgeek_keyboard::magnetism::switch_type_name(switch_type)
                .map(str::to_string),
        });
    }

    let cols = keys.iter().map(|k| k.col + 1).max().unwrap_or(14).max(1);

    Ok(StatusSnapshot {
        connected: true,
        dev_id: ctx.dev_id,
        identity_fallback: ctx.identity_fallback,
        display_name: ctx.display_name.clone(),
        layout_source: ctx.layout_source.clone(),
        cols,
        version: ctx.version.clone(),
        precision: prec.as_str().to_string(),
        precision_factor: prec.factor() as f32,
        profile,
        polling_hz,
        supported_rates: ctx.supported_rates.clone(),
        turbo_mode,
        rt_flavour,
        led,
        priority_mode,
        priority_mask_hex,
        priority_keys,
        priority_cols,
        max_travel_mm: ctx.max_travel_mm,
        trigger_max_mm: ctx.trigger_max_mm,
        top_deadzone_supported: top_supported,
        wired_only: is_wired_only(ctx.dev_id),
        patch: patch.map(|p| {
            let standard_rt = p.capabilities & (1 << 7) != 0;
            let turbo = p.has_turbo();
            let priority_scan = p.has_priority_scan();
            PatchSnapshot {
                version: p.version,
                capabilities: p.capabilities,
                standard_rt,
                turbo,
                priority_scan,
                bench_hist: p.has_bench_hist(),
                bench_in_lat: p.has_bench_in_lat(),
                bench_col: p.has_bench_col(),
                bench_perf: p.has_bench_perf(),
                name: p.name,
            }
        }),
        options: OptionsSnapshot {
            os_mode: opts.os_mode,
            fn_layer: opts.fn_layer,
            anti_mistouch: opts.anti_mistouch,
            rt_stability: opts.rt_stability,
            wasd_swap: opts.wasd_swap,
        },
        axis_type_supported: ctx.axis_type_supported,
        switch_types: ctx.switch_types.clone(),
        light_effects: ctx.light_effects.clone(),
        has_side_light: ctx.has_side_light,
        side_light_effects: ctx.side_light_effects.clone(),
        side_led_modes: side_led_modes(&ctx.side_light_effects),
        screen: ctx.screen.clone(),
        keys,
    })
}

pub fn run_rest_calibration(ctx: &BoardContext) -> Result<(), KeyboardError> {
    ctx.kb.calibrate_min(true)?;
    std::thread::sleep(std::time::Duration::from_secs(2));
    ctx.kb.calibrate_min(false)?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    Ok(())
}

pub fn poll_max_calibration(ctx: &BoardContext) -> Result<CalProgress, KeyboardError> {
    let pages = (ctx.kb.matrix_positions() as usize).div_ceil(32);
    let latch = ctx.patch.as_ref().is_some_and(|p| p.has_cal_latch());
    let mut vals = Vec::new();
    let mut unstable_pages = Vec::new();
    for page in 0..pages as u8 {
        if !latch {
            // Always append exactly one page worth of slots: a failed read used
            // to shift every later page 32 keys early.
            let mut v = ctx.kb.get_calibration_progress(page).unwrap_or_default();
            v.resize(32, 0);
            vals.extend(v);
            continue;
        }
        // The latched table is monotonic while a sweep runs, so two identical
        // consecutive reads mean we got the page we asked for. A single read is
        // not enough: GET_MULTI_MAGNETISM replies carry no command echo, so a
        // stale page (or a foreign 64-byte report) is accepted by the
        // transport and every value lands 32 keys off -- that is the
        // "calibrated keys flicker to completely different keys" symptom.
        let mut previous: Option<Vec<u16>> = None;
        let mut confirmed: Option<Vec<u16>> = None;
        for _ in 0..3 {
            let Ok(v) = ctx.kb.get_cal_latch_progress(page) else {
                continue;
            };
            if previous.as_ref() == Some(&v) {
                confirmed = Some(v);
                break;
            }
            previous = Some(v);
        }
        if confirmed.is_none() {
            unstable_pages.push(page);
        }
        let mut v = confirmed.or(previous).unwrap_or_default();
        v.resize(32, 0);
        vals.extend(v);
    }
    let mut calibrated = 0usize;
    let mut missing = Vec::new();
    let mut raw_counts = Vec::with_capacity(ctx.real_keys.len());
    for &idx in &ctx.real_keys {
        let val = vals.get(idx).copied().unwrap_or(0);
        let done = val >= CAL_DONE_DEPTH_RAW;
        if done {
            calibrated += 1;
        } else {
            missing.push(ctx.kb.matrix_key_name(idx).to_string());
        }
        raw_counts.push(KeyCalCount {
            index: idx as u8,
            name: ctx.kb.matrix_key_name(idx).to_string(),
            value: val,
            done,
        });
    }
    Ok(CalProgress {
        calibrated,
        total: ctx.real_keys.len(),
        missing,
        raw_counts,
        unstable_pages,
    })
}

pub fn sample_depth_burst(
    ctx: &BoardContext,
    duration_ms: u64,
) -> Result<Vec<DepthSample>, KeyboardError> {
    ctx.kb.start_magnetism_report()?;
    let mut latest: BTreeMap<u8, DepthSample> = BTreeMap::new();
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_millis(duration_ms.clamp(20, 500));
    let factor = ctx.precision.factor();
    while std::time::Instant::now() < deadline {
        match ctx.kb.read_key_depth(15, factor) {
            Ok(Some(ev)) => {
                let name = ctx.kb.matrix_key_name(ev.key_index as usize).to_string();
                latest.insert(
                    ev.key_index,
                    DepthSample {
                        index: ev.key_index,
                        name,
                        depth_raw: ev.depth_raw,
                        depth_mm: ev.depth_mm,
                    },
                );
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    let _ = ctx.kb.stop_magnetism_report();
    Ok(latest.into_values().collect())
}

/// One timestamped depth event, for correlating the depth stream with an
/// external observation (the OS key state, in `scripts/release_probe.py`).
#[derive(Serialize)]
pub struct DepthTraceSample {
    /// Milliseconds since the trace started.
    pub t_ms: u32,
    pub index: u8,
    pub depth_raw: u16,
}

/// Record every depth event for `duration_ms` with its arrival time.
///
/// Unlike [`sample_depth_burst`] this keeps the whole series instead of the
/// latest value per key, so a press/release can be lined up with an external
/// timestamp to within the USB report interval.
pub fn trace_depth_burst(
    ctx: &BoardContext,
    duration_ms: u64,
) -> Result<Vec<DepthTraceSample>, KeyboardError> {
    ctx.kb.start_magnetism_report()?;
    let start = std::time::Instant::now();
    let deadline = start + std::time::Duration::from_millis(duration_ms.clamp(100, 10_000));
    let factor = ctx.precision.factor();
    let mut out = Vec::new();
    while std::time::Instant::now() < deadline {
        match ctx.kb.read_key_depth(15, factor) {
            Ok(Some(ev)) => out.push(DepthTraceSample {
                t_ms: start.elapsed().as_millis() as u32,
                index: ev.key_index,
                depth_raw: ev.depth_raw,
            }),
            Ok(None) => {}
            Err(_) => break,
        }
    }
    let _ = ctx.kb.stop_magnetism_report();
    Ok(out)
}

/// Collect depth events while the keys are idle to characterise sensor drift.
///
/// Read-only: it enables/disables the magnetism report and writes nothing.
/// The firmware streams a key only when its depth changes, so a key with no
/// events did not move by at least the report threshold during the window.
pub fn sample_drift(ctx: &BoardContext, duration_ms: u64) -> Result<Vec<KeyDrift>, KeyboardError> {
    ctx.kb.start_magnetism_report()?;
    let start = std::time::Instant::now();
    let deadline = start + std::time::Duration::from_millis(duration_ms.clamp(5_000, 1_800_000));
    let factor = ctx.precision.factor();
    let mut acc: BTreeMap<u8, KeyDrift> = BTreeMap::new();
    let mut next_note = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut events = 0u32;
    while std::time::Instant::now() < deadline {
        match ctx.kb.read_key_depth(100, factor) {
            Ok(Some(ev)) => {
                events += 1;
                let entry = acc.entry(ev.key_index).or_insert_with(|| KeyDrift {
                    index: ev.key_index,
                    name: ctx.kb.matrix_key_name(ev.key_index as usize).to_string(),
                    events: 0,
                    first_raw: ev.depth_raw,
                    last_raw: ev.depth_raw,
                    min_raw: ev.depth_raw,
                    max_raw: ev.depth_raw,
                    span_raw: 0,
                });
                entry.events += 1;
                entry.last_raw = ev.depth_raw;
                entry.min_raw = entry.min_raw.min(ev.depth_raw);
                entry.max_raw = entry.max_raw.max(ev.depth_raw);
                entry.span_raw = entry.max_raw - entry.min_raw;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        if std::time::Instant::now() >= next_note {
            eprintln!("… {}s, {} events, {} keys", start.elapsed().as_secs(), events, acc.len());
            next_note += std::time::Duration::from_secs(10);
        }
    }
    let _ = ctx.kb.stop_magnetism_report();
    Ok(acc.into_values().collect())
}

/// Upper edge of the histogram bucket containing the `q` quantile, in us.
///
/// Buckets are log2, so this is accurate to within a factor of two; it is
/// deliberately robust rather than exact (a single outlier cannot move it).
fn hist_percentile_us(
    hist: &[u32; KeyboardInterface::BENCH_HIST_BUCKETS],
    q: f64,
    clock_hz: f64,
) -> f64 {
    let total: u64 = hist.iter().map(|&v| u64::from(v)).sum();
    if total == 0 || clock_hz <= 0.0 {
        return 0.0;
    }
    let target = (((total as f64) * q).ceil() as u64).max(1);
    let mut acc = 0u64;
    for (bucket, &n) in hist.iter().enumerate() {
        acc += u64::from(n);
        if acc >= target {
            let upper = f64::from(KeyboardInterface::bench_hist_bucket_upper(bucket));
            return upper / (clock_hz / 1e6);
        }
    }
    let last = f64::from(KeyboardInterface::bench_hist_bucket_upper(hist.len() - 1));
    last / (clock_hz / 1e6)
}

/// Read a raw bench page until two consecutive reads agree.
///
/// These pages carry no command echo, so the transport accepts a stale
/// 64-byte report from the previous page. Two identical answers are the cheap
/// confirmation; callers still validate the values against the summary.
fn read_bench_page<T: Clone + PartialEq>(
    mut read: impl FnMut() -> Result<T, KeyboardError>,
) -> Option<T> {
    let mut prev: Option<T> = None;
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if let Ok(v) = read() {
            if prev.as_ref() == Some(&v) {
                return Some(v);
            }
            prev = Some(v);
        }
    }
    None
}

pub fn run_bench(
    ctx: &BoardContext,
    duration_ms: u64,
    clock_mhz: Option<f64>,
) -> Result<BenchResult, KeyboardError> {
    let clamped = duration_ms.clamp(200, 5000);
    let clock_override = clock_mhz
        .filter(|m| m.is_finite() && *m > 0.0)
        .map(|m| m * 1e6);
    // A stale feature-report read occasionally returns an all-zero telemetry
    // frame, which showed up as a bogus "0 Hz". Retry the whole window once
    // instead of reporting it.
    let mut measured: Option<BenchmarkTelemetry> = None;
    for _ in 0..2 {
        ctx.kb.set_benchmark_mode(true)?;
        std::thread::sleep(std::time::Duration::from_millis(clamped));
        // Always disarm, even when the telemetry read fails: benchmark mode
        // changes key timing and must not be left on until the next reset.
        let t = ctx.kb.get_benchmark_telemetry();
        let _ = ctx.kb.set_benchmark_mode(false);
        let t: BenchmarkTelemetry = t?;
        if t.sample_count > 0 {
            measured = Some(t);
            break;
        }
    }
    let t = measured.ok_or_else(|| {
        KeyboardError::UnexpectedResponse(
            "benchmark returned no samples (stale read?)".into(),
        )
    })?;
    // Optional on older patch firmware: absence is zero buckets, not an error.
    // Raw pages carry no echo, so each read is confirmed by a second identical
    // answer; the histogram is additionally checked against the summary's
    // sample count (the page once came back as a stale 1.5-billion count).
    let hist = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_hist()) {
        read_bench_page(|| ctx.kb.get_benchmark_histogram())
            .filter(|h| {
                let total: u64 = h.iter().map(|&v| u64::from(v)).sum();
                let samples = u64::from(t.sample_count);
                total > 0 && total.abs_diff(samples) <= (samples / 100).max(1)
            })
            .unwrap_or([0u32; KeyboardInterface::BENCH_HIST_BUCKETS])
    } else {
        [0u32; KeyboardInterface::BENCH_HIST_BUCKETS]
    };
    let in_lat = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_in_lat()) {
        read_bench_page(|| ctx.kb.get_benchmark_in_latency()).unwrap_or_default()
    } else {
        InLatency::default()
    };
    let (col_max, col_count) = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_col()) {
        (
            read_bench_page(|| ctx.kb.get_benchmark_column_max())
                .unwrap_or([0u32; KeyboardInterface::BENCH_COL_MAX]),
            read_bench_page(|| ctx.kb.get_benchmark_column_count())
                .unwrap_or([0u32; KeyboardInterface::BENCH_COL_MAX]),
        )
    } else {
        (
            [0u32; KeyboardInterface::BENCH_COL_MAX],
            [0u32; KeyboardInterface::BENCH_COL_MAX],
        )
    };
    let perf = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_perf()) {
        read_bench_page(|| ctx.kb.get_benchmark_handler_perf()).unwrap_or_default()
    } else {
        HandlerPerf::default()
    };
    let isr = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_perf()) {
        read_bench_page(|| ctx.kb.get_benchmark_isr()).unwrap_or_default()
    } else {
        IsrPerf::default()
    };
    let edge_in = if ctx.patch.as_ref().is_some_and(|p| p.has_bench_in_lat()) {
        read_bench_page(|| ctx.kb.get_benchmark_edge_to_in()).unwrap_or_default()
    } else {
        EdgeToIn::default()
    };
    // Only trust a plausible HCLK: a stale page once decoded as 0.001 MHz and
    // skewed every us value. An explicit --clock-mhz still wins.
    let hclk_hz = if (1_000_000..=400_000_000).contains(&isr.hclk_hz) {
        isr.hclk_hz
    } else {
        0
    };
    let clock_hz = clock_override.unwrap_or_else(|| {
        if hclk_hz > 0 {
            f64::from(hclk_hz)
        } else {
            BenchmarkTelemetry::ASSUMED_CLOCK_HZ
        }
    });
    Ok(BenchResult {
        duration_ms: clamped,
        min_us: t.min_us_at(clock_hz),
        max_us: t.max_us_at(clock_hz),
        last_us: t.last_us_at(clock_hz),
        avg_us: t.avg_us_at(clock_hz),
        jitter_us: t.jitter_us_at(clock_hz),
        freq_hz: t.freq_hz_at(clock_hz),
        samples: t.sample_count,
        min_cycles: t.min_cycles,
        max_cycles: t.max_cycles,
        avg_cycles: t.avg_cycles,
        last_cycles: t.last_cycles,
        scan_max_cycles: t.scan_max_cycles,
        scan_avg_cycles: t.scan_avg_cycles,
        post_max_cycles: t.post_max_cycles,
        post_avg_cycles: t.post_avg_cycles,
        scan_max_us: t.scan_max_us_at(clock_hz),
        scan_avg_us: t.scan_avg_us_at(clock_hz),
        post_max_us: t.post_max_us_at(clock_hz),
        post_avg_us: t.post_avg_us_at(clock_hz),
        to_post_max_us: t.to_post_max_cycles as f64 / (clock_hz / 1e6),
        to_post_avg_us: t.to_post_avg_cycles as f64 / (clock_hz / 1e6),
        post_tail_max_us: t.post_tail_max_cycles as f64 / (clock_hz / 1e6),
        post_tail_avg_us: t.post_tail_avg_cycles as f64 / (clock_hz / 1e6),
        post_dur_max_us: t.post_dur_max_cycles as f64 / (clock_hz / 1e6),
        post_dur_avg_us: t.post_dur_avg_cycles as f64 / (clock_hz / 1e6),
        hist,
        p50_us: hist_percentile_us(&hist, 0.50, clock_hz),
        p95_us: hist_percentile_us(&hist, 0.95, clock_hz),
        p99_us: hist_percentile_us(&hist, 0.99, clock_hz),
        in_latency_ep_max_us: std::array::from_fn(|i| {
            f64::from(in_lat.ep_max_cycles[i]) / (clock_hz / 1e6)
        }),
        in_latency_avg_us: f64::from(in_lat.avg_cycles) / (clock_hz / 1e6),
        in_latency_samples: in_lat.samples,
        in_latency_edges: in_lat.edges,
        scan_max_by_col_us: std::array::from_fn(|i| {
            f64::from(col_max[i]) / (clock_hz / 1e6)
        }),
        scan_count_by_col: col_count,
        handler_max_us: std::array::from_fn(|i| {
            f64::from(perf.max_cycles[i]) / (clock_hz / 1e6)
        }),
        handler_avg_us: std::array::from_fn(|i| {
            f64::from(perf.avg_cycles[i]) / (clock_hz / 1e6)
        }),
        handler_samples: perf.samples,
        hclk_hz,
        usb_isr_max_us: f64::from(isr.usb_max_cycles) / (clock_hz / 1e6),
        usb_isr_avg_us: f64::from(isr.usb_avg_cycles) / (clock_hz / 1e6),
        usb_isr_samples: isr.usb_samples,
        post_wait_max_us: f64::from(isr.post_wait_max_cycles) / (clock_hz / 1e6),
        post_wait_avg_us: f64::from(isr.post_wait_avg_cycles) / (clock_hz / 1e6),
        post_wait_samples: isr.post_wait_samples,
        usb_isr_entries: isr.usb_entries,
        pending_arms: isr.pending_arms,
        post_edge_max_us: f64::from(isr.post_edge_max_cycles) / (clock_hz / 1e6),
        post_edge_avg_us: f64::from(isr.post_edge_avg_cycles) / (clock_hz / 1e6),
        post_edge_samples: isr.post_edge_samples,
        direct_edge_max_us: f64::from(isr.direct_edge_max_cycles) / (clock_hz / 1e6),
        direct_edge_avg_us: f64::from(isr.direct_edge_avg_cycles) / (clock_hz / 1e6),
        direct_edge_samples: isr.direct_edge_samples,
        edge_to_in_max_us: f64::from(edge_in.max_cycles) / (clock_hz / 1e6),
        edge_to_in_avg_us: f64::from(edge_in.avg_cycles) / (clock_hz / 1e6),
        edge_to_in_samples: edge_in.samples,
        assumed_clock_hz: clock_hz,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn apply_key_settings(
    ctx: &BoardContext,
    keys: &[u8],
    actuation_mm: Option<f32>,
    release_mm: Option<f32>,
    rt_press_mm: Option<f32>,
    rt_lift_mm: Option<f32>,
    bottom_dz_mm: Option<f32>,
    top_dz_mm: Option<f32>,
    mode: Option<KeyMode>,
    rt: Option<bool>,
) -> Result<(), KeyboardError> {
    if keys.is_empty() {
        return Ok(());
    }
    // A full trigger read is 11 HID round trips and additionally waits out the
    // 2 s post-commit read gate, so a Save used to stall for seconds *before*
    // the first write. The web UI always supplies every field; in that case
    // there is nothing worth reading. Only omitted fields need the live table.
    let need_read = actuation_mm.is_none()
        || release_mm.is_none()
        || rt_press_mm.is_none()
        || rt_lift_mm.is_none()
        || mode.is_none()
        || rt.is_none();
    let all = if need_read {
        Some(ctx.kb.get_all_triggers()?)
    } else {
        None
    };
    let prec = ctx.precision;
    let max_keys = ctx.kb.matrix_positions();
    let max_mm = ctx.trigger_max_mm;
    for (name, value) in [
        ("actuation", actuation_mm),
        ("release", release_mm),
        ("rt press", rt_press_mm),
        ("rt lift", rt_lift_mm),
        ("bottom deadzone", bottom_dz_mm),
        ("top deadzone", top_dz_mm),
    ] {
        if let Some(v) = value
            && (!v.is_finite() || v < 0.0 || v > max_mm)
        {
            return Err(KeyboardError::InvalidParameter(format!(
                "{name} must be 0-{max_mm:.1}mm (got {v})"
            )));
        }
    }
    for &idx in keys {
        // The firmware indexes per-key tables without bounds checks.
        if idx >= max_keys {
            return Err(KeyboardError::InvalidParameter(format!(
                "key index {idx} out of range (max {})",
                max_keys.saturating_sub(1)
            )));
        }
        let i = idx as usize;
        let mb = all
            .as_ref()
            .map(|a| ModeByte::from_u8(a.key_modes.get(i).copied().unwrap_or(0)))
            .unwrap_or_else(|| ModeByte::new(mode.unwrap_or(KeyMode::Normal), rt.unwrap_or(false)));
        let cur_act = all.as_ref().and_then(|a| a.press_travel.get(i).copied()).unwrap_or(50);
        let cur_rel = all.as_ref().and_then(|a| a.lift_travel.get(i).copied()).unwrap_or(50);
        let cur_rtp = all.as_ref().and_then(|a| a.rt_press.get(i).copied()).unwrap_or(20);
        let cur_rtl = all.as_ref().and_then(|a| a.rt_lift.get(i).copied()).unwrap_or(20);

        let need_trigger = actuation_mm.is_some()
            || release_mm.is_some()
            || rt_press_mm.is_some()
            || rt_lift_mm.is_some()
            || mode.is_some()
            || rt.is_some();

        if need_trigger {
            let s = KeyTriggerSettings {
                key_index: idx,
                actuation: actuation_mm
                    .map(|m| TravelDepth::from_mm(m, prec).raw())
                    .unwrap_or(cur_act),
                deactuation: release_mm
                    .map(|m| TravelDepth::from_mm(m, prec).raw())
                    .unwrap_or(cur_rel),
                rt_press: rt_press_mm
                    .map(|m| TravelDepth::from_mm(m, prec).raw())
                    .unwrap_or(cur_rtp),
                rt_lift: rt_lift_mm
                    .map(|m| TravelDepth::from_mm(m, prec).raw())
                    .unwrap_or(cur_rtl),
                mode: mode.unwrap_or(mb.base),
                rapid_trigger: rt.unwrap_or(mb.rapid_trigger),
            };
            ctx.kb.set_key_trigger(&s)?;
        }

        if let Some(bdz) = bottom_dz_mm {
            ctx.kb
                .set_bottom_deadzone_key(idx, TravelDepth::from_mm(bdz, prec))?;
        }
        if let Some(tdz) = top_dz_mm {
            ctx.kb
                .set_top_deadzone_key(idx, TravelDepth::from_mm(tdz, prec))?;
        }
    }
    if bottom_dz_mm.is_some() || top_dz_mm.is_some() {
        ctx.invalidate_deadzones();
    }
    if rt_press_mm.is_some() || rt_lift_mm.is_some() {
        ctx.invalidate_rt_sensitivity();
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DksRowView {
    pub usage: u8,
    pub name: String,
    /// Four segment roles, indexed by DKS phase: press-shallow, press-full,
    /// release-full, release-shallow (0 none, 1 single, 2 until next, 3 across).
    pub actions: [u8; 4],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DksKeyView {
    pub key: u8,
    pub name: String,
    pub travel_mm: f32,
    pub rapid_trigger: bool,
    pub rows: Vec<DksRowView>,
}

pub fn read_dks(ctx: &BoardContext, key: u8) -> Result<DksKeyView, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    let config = ctx.kb.get_dks_config(key).map_err(|e| e.to_string())?;
    let rapid_trigger = ctx
        .kb
        .get_key_trigger(key)
        .map(|t| t.rapid_trigger)
        .unwrap_or(false);
    Ok(DksKeyView {
        key,
        name: ctx.kb.matrix_key_name(key as usize).to_string(),
        travel_mm: TravelDepth::from_raw(config.trigger_point_travel_raw).to_mm(ctx.precision),
        rapid_trigger,
        rows: config
            .bindings
            .iter()
            .map(|binding| DksRowView {
                usage: binding.config[2],
                name: hid_usage_name(binding.config[2]).to_string(),
                actions: std::array::from_fn(|i| binding.phase_actions[i] as u8),
            })
            .collect(),
    })
}

/// Write DKS travel, four output rows and phase roles, and put the key in DKS
/// mode. `rows` is (HID usage, four phase roles); a usage of 0 clears the row.
pub fn apply_dks(
    ctx: &BoardContext,
    key: u8,
    travel_mm: f32,
    rapid_trigger: Option<bool>,
    rows: &[(u8, [u8; 4])],
) -> Result<DksKeyView, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    if !travel_mm.is_finite() || travel_mm < 0.0 || travel_mm > ctx.trigger_max_mm {
        return Err(format!(
            "DKS travel must be 0-{:.1}mm (got {travel_mm})",
            ctx.trigger_max_mm
        ));
    }
    let mut trigger = ctx.kb.get_key_trigger(key).map_err(|e| e.to_string())?;
    let mut config = ctx.kb.get_dks_config(key).map_err(|e| e.to_string())?;
    config.trigger_point_travel_raw = TravelDepth::from_mm(travel_mm, ctx.precision).raw();
    for (i, &(usage, actions)) in rows.iter().take(4).enumerate() {
        config.bindings[i].config = [0, 0, usage, 0];
        config.bindings[i].phase_actions = std::array::from_fn(|p| DksAction::from_u8(actions[p]));
    }
    trigger.mode = KeyMode::DynamicKeystroke;
    if let Some(rt) = rapid_trigger {
        trigger.rapid_trigger = rt;
    }
    ctx.kb.set_key_trigger(&trigger).map_err(|e| e.to_string())?;
    ctx.kb
        .set_dks_config(key, &config, Some(trigger.rapid_trigger))
        .map_err(|e| e.to_string())?;
    read_dks(ctx, key)
}

pub fn read_modtap_times(ctx: &BoardContext) -> Result<Vec<u16>, String> {
    ctx.kb.get_modtap_times().map_err(|e| e.to_string())
}

/// Mod-Tap decision time plus optional tap (base layer) and hold (layer 1)
/// outputs. `None` leaves that setting untouched.
pub fn apply_modtap(
    ctx: &BoardContext,
    key: u8,
    ms: Option<u16>,
    tap: Option<u8>,
    hold: Option<u8>,
) -> Result<Option<u16>, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    let mut trigger = ctx.kb.get_key_trigger(key).map_err(|e| e.to_string())?;
    trigger.mode = KeyMode::ModTap;
    ctx.kb.set_key_trigger(&trigger).map_err(|e| e.to_string())?;
    let applied = ms.map(|ms| ms / 10 * 10);
    if let Some(ms) = applied {
        ctx.kb.set_modtap_time(key, ms).map_err(|e| e.to_string())?;
    }
    let profile = ctx.kb.get_profile().unwrap_or_default();
    for (layer, usage) in [(0u8, tap), (1u8, hold)] {
        let Some(usage) = usage else { continue };
        let layer = KeymatrixLayer::try_from(layer).map_err(|e| e.to_string())?;
        ctx.kb
            .set_keymatrix(profile, key, usage, true, layer)
            .map_err(|e| e.to_string())?;
    }
    Ok(applied)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MacroEventView {
    pub keycode: u8,
    pub is_down: bool,
    pub delay_ms: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MacroKeyView {
    pub key: u8,
    pub name: String,
    pub assigned: bool,
    pub slot: u8,
    pub kind: u8,
    pub repeat: u16,
    pub events: Vec<MacroEventView>,
}

/// Read the macro assigned to one key on the base layer.
pub fn read_macro(ctx: &BoardContext, key: u8) -> Result<MacroKeyView, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    let entry = ctx
        .kb
        .get_key_config_at_layer(ctx.kb.active_profile(), KeymatrixLayer::BASE, key)
        .map_err(|e| e.to_string())?;
    let name = ctx.kb.matrix_key_name(key as usize).to_string();
    // config_type 9 = macro assignment, [9, kind, macro_index, 0].
    if entry[0] != 9 {
        return Ok(MacroKeyView {
            key,
            name,
            assigned: false,
            slot: 0,
            kind: 0,
            repeat: 0,
            events: Vec::new(),
        });
    }
    let slot = MacroSlot::try_from(entry[2])?;
    let raw = ctx.kb.get_macro(slot).map_err(|e| e.to_string())?;
    let (repeat, events) = monsgeek_keyboard::parse_macro_events(&raw);
    Ok(MacroKeyView {
        key,
        name,
        assigned: true,
        slot: slot.get(),
        kind: entry[1],
        repeat,
        events: events
            .into_iter()
            .map(|e| MacroEventView {
                keycode: e.keycode,
                is_down: e.is_down,
                delay_ms: e.delay_ms,
            })
            .collect(),
    })
}

/// Write a text macro to a slot and assign it to one key on the base layer.
pub fn write_macro(
    ctx: &BoardContext,
    key: u8,
    text: &str,
    delay_ms: u16,
    repeat: u16,
    slot: u8,
    kind: u8,
) -> Result<MacroKeyView, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    if text.is_empty() {
        return Err("macro text is empty".to_string());
    }
    if kind > 2 {
        return Err("macro kind must be 0 (repeat), 1 (toggle) or 2 (hold)".to_string());
    }
    let slot = MacroSlot::try_from(slot)?;
    ctx.kb
        .set_text_macro(slot, text, delay_ms, repeat)
        .map_err(|e| e.to_string())?;
    ctx.kb
        .assign_macro_to_key(Layer::Base, key, slot, kind)
        .map_err(|e| e.to_string())?;
    read_macro(ctx, key)
}

/// Write an explicit event sequence (the frame editor's output) to a slot and
/// assign it to one key. Each event is `(HID usage, is_down, delay_ms)`; the
/// delay is applied after the event, matching [`KeyboardInterface::set_macro`].
pub fn write_macro_events(
    ctx: &BoardContext,
    key: u8,
    events: &[(u8, bool, u16)],
    repeat: u16,
    slot: u8,
    kind: u8,
) -> Result<MacroKeyView, String> {
    if !ctx.real_keys.contains(&(key as usize)) {
        return Err(format!("#{key} is not an analog key on this board"));
    }
    if events.is_empty() {
        return Err("macro has no frames".to_string());
    }
    if kind > 2 {
        return Err("macro kind must be 0 (repeat), 1 (toggle) or 2 (hold)".to_string());
    }
    let slot = MacroSlot::try_from(slot)?;
    ctx.kb
        .set_macro(slot, events, repeat)
        .map_err(|e| e.to_string())?;
    ctx.kb
        .assign_macro_to_key(Layer::Base, key, slot, kind)
        .map_err(|e| e.to_string())?;
    read_macro(ctx, key)
}

/// Write a multi-frame animation to the device's stored user GIF.
///
/// Each frame maps matrix position -> `#rrggbb`; unmentioned positions are
/// black. This overwrites the stored animation, so the web UI confirms first.
pub fn write_user_gif_frames(
    ctx: &BoardContext,
    frames: &[BTreeMap<u8, String>],
    frame_delay: u8,
) -> Result<usize, String> {
    if frames.is_empty() {
        return Err("animation has no frames".to_string());
    }
    if frames.len() > u8::MAX as usize {
        return Err(format!("at most {} frames are supported", u8::MAX));
    }
    let mut pages = 0;
    for (i, frame) in frames.iter().enumerate() {
        let mut colors = vec![(0u8, 0u8, 0u8); monsgeek_keyboard::led::USERGIF_POSITIONS];
        for (pos, hex) in frame {
            if let Some(slot) = colors.get_mut(*pos as usize) {
                *slot = parse_hex_rgb(hex)?;
            }
        }
        pages += ctx
            .kb
            .write_user_gif_frame(&colors, i as u8, frames.len() as u8, frame_delay)
            .map_err(|e| e.to_string())?;
    }
    Ok(pages)
}

/// One recorded on-device event, resolved for the macro editor.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedEventView {
    pub key: u8,
    pub name: String,
    pub usage: u8,
    pub is_down: bool,
    pub delay_ms: u16,
}

/// On-device recording status: `(active, event count)`.
pub fn record_status(ctx: &BoardContext) -> Result<(bool, u16), String> {
    let (active, count) = ctx.kb.record_control(4).map_err(|e| e.to_string())?;
    Ok((active != 0, count))
}

/// Start (0), stop (1) or clear (2) on-device recording.
pub fn record_action(ctx: &BoardContext, action: u8) -> Result<(bool, u16), String> {
    let (active, count) = ctx
        .kb
        .record_control(action)
        .map_err(|e| e.to_string())?;
    Ok((active != 0, count))
}

/// Read the recorded event buffer and resolve each matrix key to its base
/// HID usage.
pub fn recorded_events(ctx: &BoardContext) -> Result<Vec<RecordedEventView>, String> {
    let (_, count) = ctx.kb.record_control(4).map_err(|e| e.to_string())?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let pages = (count as usize * 4).div_ceil(64);
    let mut raw = Vec::with_capacity(pages * 64);
    for page in 0..pages {
        raw.extend(
            ctx.kb
                .record_read_page(page as u8)
                .map_err(|e| e.to_string())?,
        );
    }
    let base = ctx
        .kb
        .get_keymatrix(ctx.kb.active_profile(), KeymatrixLayer::BASE, LAYER_PAGES)
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let off = i * 4;
        if off + 3 >= raw.len() {
            break;
        }
        let key = raw[off];
        let flags = raw[off + 1];
        let delay_ms = u16::from_le_bytes([raw[off + 2], raw[off + 3]]);
        out.push(RecordedEventView {
            key,
            name: ctx.kb.matrix_key_name(key as usize).to_string(),
            usage: base.get(key as usize * 4 + 2).copied().unwrap_or(0),
            is_down: flags & 1 != 0,
            delay_ms,
        });
    }
    Ok(out)
}

/// Lowercase hex for a byte slice.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read the full 128-position switch-type table.
pub fn read_axis_table(ctx: &BoardContext) -> Result<Vec<u8>, String> {
    ctx.kb.get_axis_types().map_err(|e| e.to_string())
}

/// Write a full switch-type table (validated by the keyboard layer).
pub fn write_axis_table(ctx: &BoardContext, values: &[u8]) -> Result<(), String> {
    ctx.kb.set_axis_types(values).map_err(|e| e.to_string())?;
    ctx.invalidate_axis_types();
    Ok(())
}

/// Macro slots read back for a backup.
#[derive(Default)]
pub struct MacroSlotsDump {
    pub macros: Vec<(u8, String)>,
    /// Slots that cannot be read on firmware with the GET_MACRO stride bug.
    pub unreadable: Vec<u8>,
}

/// Which GET_MACRO index to use for a stored slot.
///
/// The firmware reads macro `N` at `N * 512` while SET/playback use `N * 256`,
/// so GET `k` returns stored slot `2k`. With the workaround, even stored slots
/// are read through `k / 2`; odd stored slots have no readable index.
pub fn macro_read_index(stored_slot: u8, stride_workaround: bool) -> Option<u8> {
    if !stride_workaround {
        Some(stored_slot)
    } else if stored_slot.is_multiple_of(2) {
        Some(stored_slot / 2)
    } else {
        None
    }
}

/// Dump every safe macro slot as `(slot, hex)`.
pub fn read_macro_slots(
    ctx: &BoardContext,
    stride_workaround: bool,
) -> Result<MacroSlotsDump, String> {
    let mut dump = MacroSlotsDump::default();
    for slot in 0..MacroSlot::COUNT {
        match macro_read_index(slot, stride_workaround) {
            Some(read_slot) => {
                let index = MacroSlot::try_from(read_slot)?;
                let raw = ctx.kb.get_macro(index).map_err(|e| e.to_string())?;
                dump.macros.push((slot, to_hex(&raw)));
            }
            None => dump.unreadable.push(slot),
        }
    }
    Ok(dump)
}

/// Restore macro slots from `(slot, raw bytes)` pairs.
pub fn write_macro_slots(ctx: &BoardContext, entries: &[(u8, Vec<u8>)]) -> Result<(), String> {
    for (slot, data) in entries {
        let index = MacroSlot::try_from(*slot)?;
        ctx.kb
            .set_macro_raw(index, data)
            .map_err(|e| format!("macro slot {slot}: {e}"))?;
    }
    Ok(())
}

/// Write the host system-info fields an OLED screen can display.
#[allow(clippy::too_many_arguments)]
pub fn write_screen_sysinfo(
    ctx: &BoardContext,
    disk_available_gb: u16,
    disk_total_gb: u16,
    mem_used_gb: u16,
    mem_total_gb: u16,
    cpu_usage: u8,
    cpu_temp: u8,
    net_up_gb: u16,
    net_down_gb: u16,
) -> Result<(), String> {
    let screen = ctx
        .screen
        .as_ref()
        .ok_or_else(|| "this board has no screen".to_string())?;
    if !screen.can_sync_system_info {
        return Err("this screen does not support system info".to_string());
    }
    let info = monsgeek_keyboard::screen::OledSysInfo {
        disk_available_gb,
        disk_total_gb,
        mem_used_gb,
        mem_total_gb,
        cpu_usage,
        cpu_temp,
        net_up_gb,
        net_down_gb,
    };
    ctx.kb.set_oled_sysinfo(&info).map_err(|e| e.to_string())
}

/// Parse an even-length hex string (optional `0x` prefix) into bytes.
pub fn parse_hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    if s.is_empty() {
        return Ok(Vec::new());
    }
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err("expected an even number of hex digits".to_string());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| format!("invalid hex byte '{}'", &s[i..i + 2]))
        })
        .collect()
}

/// Upload one full-screen frame: handshake with the read command (which sets
/// the rectangle), then write the image pages.
pub fn write_screen(
    ctx: &BoardContext,
    data: &[u8],
    frame: u8,
    frame_num: u8,
    frame_delay: u8,
) -> Result<usize, String> {
    let screen = ctx
        .screen
        .as_ref()
        .ok_or_else(|| "this board has no screen".to_string())?;
    let mode = monsgeek_keyboard::screen::ScreenColorMode::from_vendor_mode(&screen.mode);
    let expected = mode.frame_bytes(screen.width, screen.height);
    if data.len() != expected {
        return Err(format!(
            "expected {expected} bytes for a {}x{} {:?} frame, got {}",
            screen.width,
            screen.height,
            mode,
            data.len()
        ));
    }
    let rect = (0u16, 0u16, screen.width, screen.height);
    let ready = ctx
        .kb
        .prepare_screen_frame(mode, frame, frame_num, frame_delay, data.len(), rect)
        .map_err(|e| e.to_string())?;
    if !ready {
        return Err("screen did not accept the frame header".to_string());
    }
    ctx.kb
        .write_screen_frame(mode, data, frame, frame_num, frame_delay)
        .map_err(|e| e.to_string())
}

/// Read-modify-write the wireless sleep timeouts (seconds; 0 = never).
pub fn apply_sleep(
    ctx: &BoardContext,
    idle_bt: Option<u16>,
    idle_24g: Option<u16>,
    deep_bt: Option<u16>,
    deep_24g: Option<u16>,
) -> Result<monsgeek_keyboard::SleepTimeSettings, String> {
    let mut s = ctx.kb.get_sleep_time().map_err(|e| e.to_string())?;
    if let Some(v) = idle_bt {
        s.idle_bt = v;
    }
    if let Some(v) = idle_24g {
        s.idle_24g = v;
    }
    if let Some(v) = deep_bt {
        s.deep_bt = v;
    }
    if let Some(v) = deep_24g {
        s.deep_24g = v;
    }
    ctx.kb.set_sleep_time(&s).map_err(|e| e.to_string())?;
    Ok(s)
}

pub fn apply_rate(ctx: &BoardContext, hz: u16) -> Result<(), String> {
    let rate = PollingRate::from_hz(hz).ok_or_else(|| format!("unsupported polling rate: {hz} Hz"))?;
    ctx.kb.set_polling_rate(rate).map_err(|e| e.to_string())
}

pub fn apply_options(
    ctx: &BoardContext,
    anti_mistouch: Option<bool>,
    rt_stability: Option<u8>,
    wasd_swap: Option<bool>,
    os_mode: Option<u8>,
    fn_layer: Option<u8>,
) -> Result<KeyboardOptions, String> {
    let mut opts = ctx.kb.get_kb_options().map_err(|e| e.to_string())?;
    if let Some(v) = anti_mistouch {
        opts.anti_mistouch = v;
    }
    if let Some(v) = rt_stability {
        // The firmware accepts levels 0..=5 (see RT_STABILITY_MAX); the old
        // clamp to 3 silently ignored levels 4 and 5.
        opts.rt_stability = v.min(monsgeek_keyboard::RT_STABILITY_MAX);
    }
    if let Some(v) = wasd_swap {
        opts.wasd_swap = v;
    }
    if let Some(v) = os_mode {
        opts.os_mode = v.min(3);
    }
    if let Some(v) = fn_layer {
        opts.fn_layer = v.min(1);
    }
    ctx.kb.set_kb_options(&opts).map_err(|e| e.to_string())?;
    Ok(opts)
}

/// Set the switch ("axis") type for the given positions in one read-modify-write
/// of the whole `0xFC` table, preserving every other key.
/// Read + validate the switch-type table and apply the requested value in
/// memory. Split from [`commit_axis_types`] so a request that also writes
/// trigger tables can do this read *before* those writes (a read after a
/// magnetism commit has to wait out the 2 s gate).
pub fn plan_axis_types(
    ctx: &BoardContext,
    keys: &[u8],
    switch_type: u8,
) -> Result<Vec<u8>, String> {
    if !ctx.axis_type_supported {
        return Err("Axis Type is not supported on this board".to_string());
    }
    if monsgeek_keyboard::magnetism::switch_type_name(switch_type).is_none() {
        return Err(format!("unknown switch type index {switch_type}"));
    }
    if !ctx.switch_types.is_empty()
        && !ctx.switch_types.iter().any(|t| t.index == switch_type)
    {
        return Err(format!(
            "switch type {switch_type} is not supported by this keyboard"
        ));
    }
    let mut values = ctx.kb.get_axis_types().map_err(|e| e.to_string())?;
    for &key in keys {
        if let Some(slot) = values.get_mut(key as usize) {
            *slot = switch_type;
        }
    }
    Ok(values)
}

/// Commit a table produced by [`plan_axis_types`].
pub fn commit_axis_types(ctx: &BoardContext, values: &[u8]) -> Result<(), String> {
    ctx.kb.set_axis_types(values).map_err(|e| e.to_string())?;
    ctx.invalidate_axis_types();
    Ok(())
}

pub const PRIORITY_MAX_KEYS: usize = 5;

pub fn mask_from_indices(indices: &[u8]) -> u64 {
    let mut mask = 0u64;
    for &idx in indices {
        if idx < 64 {
            mask |= 1u64 << idx;
        }
    }
    mask
}

pub fn keys_columns(keys: &[u8]) -> Vec<u8> {
    let mut cols: Vec<u8> = keys.iter().map(|&k| k / 6).collect();
    cols.sort_unstable();
    cols.dedup();
    cols
}

/// Whether any key uses the SnapTap base mode (with or without the RT flag).
pub fn needs_snaptap_binds(modes: &[u8]) -> bool {
    modes.iter().any(|&m| (m & 0x7F) == 7)
}

/// Validate one key's raw `SNAPTAP_ENABLE` partner byte.
///
/// A real pair is written in both directions by the vendor protocol. Anything
/// else — an unset/zeroed table entry, a half-written pair, a value pointing at
/// a matrix gap, or a self-reference — is noise. `GET_MULTI_MAGNETISM` replies
/// carry no command echo, so a foreign or zero-filled 64-byte report can be
/// mistaken for a page; without this check a zeroed table makes every key look
/// bound to index 0, which is exactly how SnapTap dots used to appear on keys
/// the user never touched (Tab, CapsLock).
pub fn valid_snaptap_partner(
    binds: &[u8],
    idx: usize,
    real_keys: &BTreeSet<usize>,
) -> Option<u8> {
    let partner = *binds.get(idx)?;
    let partner_idx = partner as usize;
    if partner == monsgeek_keyboard::SNAPTAP_UNBOUND
        || partner_idx == idx
        || !real_keys.contains(&partner_idx)
        || binds.get(partner_idx).copied() != Some(idx as u8)
    {
        return None;
    }
    Some(partner)
}

/// Pair two keys as SnapTap and put both in the SnapTap base mode.
///
/// The bind table alone is inert: the firmware only runs the SnapTap handler
/// for keys whose base mode is SnapTap, and the status snapshot only reads the
/// table when some key uses that mode. Writing just the binds made the pair
/// disappear again on the next refresh.
pub fn pair_snaptap(ctx: &BoardContext, a: u8, b: u8) -> Result<(), KeyboardError> {
    let mode = parse_mode("snaptap").map_err(KeyboardError::InvalidParameter)?;
    apply_key_settings(
        ctx, &[a, b], None, None, None, None, None, None, Some(mode), None,
    )?;
    ctx.kb.set_snaptap_pair(a, b)
}

pub fn decode_priority_keys(mode: u8, mask: u64) -> Vec<u8> {
    if mode == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(PRIORITY_MAX_KEYS);
    if mode == 3 {
        let bytes = mask.to_le_bytes();
        for &b in bytes.iter().take(PRIORITY_MAX_KEYS) {
            if b < 84 && !out.contains(&b) {
                out.push(b);
            }
        }
        return out;
    }
    for idx in 0u8..64u8 {
        if ((mask >> idx) & 1) != 0 {
            out.push(idx);
            if out.len() >= PRIORITY_MAX_KEYS {
                break;
            }
        }
    }
    out
}

pub fn encode_priority_key_list(keys: &[u8]) -> Result<(Vec<u8>, u64), String> {
    let mut clean = Vec::with_capacity(PRIORITY_MAX_KEYS);
    for &k in keys {
        if k >= 84 {
            return Err(format!("priority key index #{k} out of matrix range (0..83)"));
        }
        if !clean.contains(&k) {
            if clean.len() >= PRIORITY_MAX_KEYS {
                return Err(format!(
                    "maximum {PRIORITY_MAX_KEYS} priority keys allowed to keep non-priority keys responsive"
                ));
            }
            clean.push(k);
        }
    }
    let mut bytes = [0xFFu8; 8];
    for (i, &k) in clean.iter().enumerate() {
        bytes[i] = k;
    }
    Ok((clean, u64::from_le_bytes(bytes)))
}

pub fn apply_priority_preset(
    ctx: &BoardContext,
    preset: &str,
    custom_keys: Option<&[u8]>,
) -> Result<(u8, u64, Vec<u8>), String> {
    let (mode, mask, active_keys) = match preset.trim().to_ascii_lowercase().as_str() {
        "off" | "0" => (0u8, 0u64, Vec::new()),
        "wasd" | "1" => {
            let idxs: Vec<u8> = ["W", "A", "S", "D"]
                .iter()
                .filter_map(|n| ctx.kb.matrix_key_index(n))
                .collect();
            (1u8, mask_from_indices(&idxs), idxs)
        }
        "ad" => {
            let idxs: Vec<u8> = ["A", "D"]
                .iter()
                .filter_map(|n| ctx.kb.matrix_key_index(n))
                .collect();
            let (clean, payload) = encode_priority_key_list(&idxs)?;
            (3u8, payload, clean)
        }
        "fps" => {
            let idxs: Vec<u8> = ["W", "A", "S", "D", "LShift"]
                .iter()
                .filter_map(|n| ctx.kb.matrix_key_index(n))
                .collect();
            let (clean, payload) = encode_priority_key_list(&idxs)?;
            (3u8, payload, clean)
        }
        "moba" | "2" => {
            let idxs: Vec<u8> = ["Q", "W", "E", "R", "Space"]
                .iter()
                .filter_map(|n| ctx.kb.matrix_key_index(n))
                .collect();
            (2u8, mask_from_indices(&idxs), idxs)
        }
        "custom" | "keys" | "3" | "255" | "0xff" => {
            let keys = custom_keys.unwrap_or(&[]);
            if keys.is_empty() {
                (0u8, 0u64, Vec::new())
            } else {
                if let Some(&bad) = keys.iter().find(|&&k| !ctx.real_keys.contains(&(k as usize))) {
                    return Err(format!("#{bad} is not an analog key on this board"));
                }
                let (clean, payload) = encode_priority_key_list(keys)?;
                (3u8, payload, clean)
            }
        }
        other => return Err(format!("unknown priority preset '{other}'")),
    };
    ctx.kb.set_priority_mask(mode, mask).map_err(|e| e.to_string())?;
    ctx.invalidate_scalars();
    Ok((mode, mask, active_keys))
}

pub fn apply_led_settings(
    ctx: &BoardContext,
    mode_u8: Option<u8>,
    brightness: Option<u8>,
    speed: Option<u8>,
    rainbow: Option<bool>,
    rgb: Option<(u8, u8, u8)>,
    option: Option<u8>,
) -> Result<LedSnapshot, String> {
    let mut params = ctx.kb.get_led_params().map_err(|e| e.to_string())?;
    if mode_u8 == Some(PERKEY_LIVE_LED_MODE) {
        // Mode 25 is the live per-key frame, not a LedMode enum member: it is
        // set through the raw mode byte. The UI offers it so a stored picture
        // can be re-displayed after another effect was active.
        let brightness = brightness.unwrap_or(params.brightness).min(4);
        ctx.kb
            .set_led(PERKEY_LIVE_LED_MODE, brightness, 0, 0, 0, 0, false)
            .map_err(|e| e.to_string())?;
        return Ok(LedSnapshot {
            mode: PERKEY_LIVE_LED_MODE,
            brightness,
            speed: 0,
            rainbow: false,
            option: params.direction >> 4,
            r: params.color.r,
            g: params.color.g,
            b: params.color.b,
        });
    }
    if let Some(m) = mode_u8 {
        params.mode = LedMode::from_u8(m)
            .ok_or_else(|| format!("unsupported LED mode {m}"))?;
    }
    if let Some(b) = brightness {
        params.brightness = b.min(monsgeek_keyboard::led::BRIGHTNESS_MAX);
    }
    if let Some(s) = speed {
        params.speed = s.min(monsgeek_keyboard::led::SPEED_MAX);
    }
    // Option byte = effect option (high nibble) | dazzle (low nibble).
    let mut low = params.direction & 0x0F;
    if let Some(rb) = rainbow {
        low = if rb {
            monsgeek_keyboard::led::DAZZLE_ON
        } else {
            monsgeek_keyboard::led::DAZZLE_OFF
        };
    } else if rgb.is_some() {
        // Switching to an explicit hex color must disable Dazzle/rainbow cycling,
        // otherwise firmware ignores the RGB bytes and keeps rainbow/white.
        low = monsgeek_keyboard::led::DAZZLE_OFF;
    }
    let high = option.map(|o| o & 0x0F).unwrap_or(params.direction >> 4);
    params.direction = (high << 4) | low;
    if let Some((r, g, b)) = rgb {
        params.color = RgbColor::new(r, g, b);
    }
    ctx.kb.set_led_params(&params).map_err(|e| e.to_string())?;
    Ok(LedSnapshot {
        mode: params.mode as u8,
        brightness: params.brightness,
        speed: params.speed,
        rainbow: (params.direction & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
        option: params.direction >> 4,
        r: params.color.r,
        g: params.color.g,
        b: params.color.b,
    })
}

/// One selectable side-strip effect, joined with the vendor's capability data.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SideLedModeView {
    pub mode: u8,
    pub label: String,
    pub max_value: Option<u8>,
    pub max_speed: Option<u8>,
    pub options: Vec<Option<String>>,
    pub rgb: Option<bool>,
    pub dazzle: Option<bool>,
}

/// The side strip's compact enum mapped to the global `LightList` ids.
pub fn side_mode_global_id(mode: monsgeek_keyboard::SideLedMode) -> u8 {
    use monsgeek_keyboard::SideLedMode as S;
    match mode {
        S::Off => 0,
        S::AlwaysOn => 1,
        S::Breath => 2,
        S::Neon => 3,
        S::Wave => 4,
        S::Snake => 7,
        S::MusicFollow2 => 22,
    }
}

/// Side-strip state. The mode is the side strip's own compact enum.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SideLedSnapshot {
    pub mode: u8,
    pub label: String,
    pub brightness: u8,
    pub speed: u8,
    pub option: u8,
    pub rainbow: bool,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

pub fn side_led_modes(effects: &[LightEffectOption]) -> Vec<SideLedModeView> {
    monsgeek_keyboard::SideLedMode::ALL
        .iter()
        .map(|m| {
            let effect = effects
                .iter()
                .find(|e| e.mode == side_mode_global_id(*m));
            SideLedModeView {
                mode: m.to_u8(),
                label: m.label().to_string(),
                max_value: effect.and_then(|e| e.max_value),
                max_speed: effect.and_then(|e| e.max_speed),
                options: effect.map(|e| e.options.clone()).unwrap_or_default(),
                rgb: effect.and_then(|e| e.rgb),
                dazzle: effect.and_then(|e| e.dazzle),
            }
        })
        .collect()
}

fn side_led_snapshot(
    mode: monsgeek_keyboard::SideLedMode,
    brightness: u8,
    speed: u8,
    option: u8,
    color: RgbColor,
) -> SideLedSnapshot {
    SideLedSnapshot {
        mode: mode.to_u8(),
        label: mode.label().to_string(),
        brightness,
        speed,
        option,
        rainbow: (option & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
        r: color.r,
        g: color.g,
        b: color.b,
    }
}

pub fn read_side_led(ctx: &BoardContext) -> Result<SideLedSnapshot, String> {
    let (mode, brightness, speed, option, color) =
        ctx.kb.get_side_led_raw().map_err(|e| e.to_string())?;
    Ok(side_led_snapshot(mode, brightness, speed, option, color))
}

/// Read-modify-write the side-light strip. Side-light speed is *not* inverted
/// (unlike the main LED parameters).
pub fn apply_side_led_settings(
    ctx: &BoardContext,
    mode_u8: Option<u8>,
    brightness: Option<u8>,
    speed: Option<u8>,
    rgb: Option<(u8, u8, u8)>,
    option: Option<u8>,
    rainbow: Option<bool>,
) -> Result<SideLedSnapshot, String> {
    let (cur_mode, cur_brightness, cur_speed, cur_option, cur_color) =
        ctx.kb.get_side_led_raw().map_err(|e| e.to_string())?;
    let mode = match mode_u8 {
        Some(v) => monsgeek_keyboard::SideLedMode::from_u8(v)
            .ok_or_else(|| format!("unsupported side LED mode {v}"))?,
        None => cur_mode,
    };
    let brightness = brightness
        .unwrap_or(cur_brightness)
        .min(monsgeek_keyboard::led::BRIGHTNESS_MAX);
    let speed = speed
        .unwrap_or(cur_speed)
        .min(monsgeek_keyboard::led::SPEED_MAX);
    let mut opt = option
        .map(|o| ((o & 0x0F) << 4) | (cur_option & 0x0F))
        .unwrap_or(cur_option);
    if let Some(rb) = rainbow {
        opt = (opt & 0xF0)
            | if rb {
                monsgeek_keyboard::led::DAZZLE_ON
            } else {
                monsgeek_keyboard::led::DAZZLE_OFF
            };
    }
    let color = rgb
        .map(|(r, g, b)| RgbColor::new(r, g, b))
        .unwrap_or(cur_color);
    ctx.kb
        .set_side_led_raw(mode, brightness, speed, opt, color)
        .map_err(|e| e.to_string())?;
    Ok(side_led_snapshot(mode, brightness, speed, opt, color))
}

/// Try the live per-key LED buffer: SET_USERPIC pages into LED bank 0, then
/// display mode 25 ("Per-Key Color"). Unlike the flash userpic path this writes
/// the volatile buffer the effect engine renders, which may avoid the
/// UserPicture renderer's flicker on one LED.
pub fn apply_live_key_colors(
    ctx: &BoardContext,
    rgb: (u8, u8, u8),
    brightness: u8,
) -> Result<(), String> {
    let colors = vec![rgb; ctx.kb.matrix_size()];
    ctx.kb
        .set_per_key_colors_to_layer(&colors, 0)
        .map_err(|e| e.to_string())?;
    ctx.kb
        .set_led(25, brightness.min(4), 0, 0, 0, 0, false)
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn parse_hex_rgb(hex: &str) -> Result<(u8, u8, u8), String> {
    let s = hex.trim().trim_start_matches('#');
    // Byte slicing below is only safe on ASCII; a 6-byte UTF-8 string can
    // otherwise split a character and panic.
    if s.len() != 6 || !s.is_ascii() {
        return Err(format!("expected 6-digit hex color (#RRGGBB), got '{hex}'"));
    }
    let r = u8::from_str_radix(&s[0..2], 16).map_err(|_| format!("invalid red hex in '{hex}'"))?;
    let g = u8::from_str_radix(&s[2..4], 16).map_err(|_| format!("invalid green hex in '{hex}'"))?;
    let b = u8::from_str_radix(&s[4..6], 16).map_err(|_| format!("invalid blue hex in '{hex}'"))?;
    Ok((r, g, b))
}

/// The LED mode that displays a flashed user picture (per-key colors).
pub const USERPIC_LED_MODE: u8 = 13;

/// LED mode 25 ("Per-Key Color"). The stock UserPicture renderer flickers one
/// LED on this board; rendering once in mode 13 and then switching to 25 keeps
/// the frame but stops the flicker.
pub const PERKEY_LIVE_LED_MODE: u8 = 25;

/// Read the per-key colors stored in userpic slot 0.
///
/// One RGB triple per matrix position in `col * 6 + row` order, matching the
/// key index used everywhere else. Read-only.
pub fn read_key_colors(ctx: &BoardContext, slot: u8) -> Result<Vec<(u8, u8, u8)>, String> {
    let data = ctx.kb.download_userpic(slot).map_err(|e| e.to_string())?;
    Ok(data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| (c[0], c[1], c[2]))
        .collect())
}

/// Read-modify-write per-key colors in userpic slot 0 and display them.
///
/// The device's own picture is the source of truth, so painting a few keys
/// never wipes the others (and nothing depends on server state surviving a
/// restart). `updates` is `(matrix index, rgb)`; entries outside the matrix are
/// ignored. Returns how many updates were applied.
pub fn update_key_colors(
    ctx: &BoardContext,
    updates: &[(u8, (u8, u8, u8))],
    brightness: Option<u8>,
    slot: u8,
    speed: Option<u8>,
) -> Result<usize, String> {
    // The userpic slot covers 21 x 6 LEDs; the matrix size can be larger
    // (padding positions), and the slot rejects anything past its 378 bytes.
    let max_triples = monsgeek_keyboard::USERPIC_BYTES / 3;
    let matrix_size = ctx.kb.matrix_size().min(max_triples);
    let mut colors = match read_key_colors(ctx, slot) {
        Ok(mut c) => {
            // Keep every triple the slot returned: truncating to matrix_size
            // and re-uploading zeroed the rest of the picture.
            c.truncate(max_triples);
            if c.len() < matrix_size {
                c.resize(matrix_size, (0, 0, 0));
            }
            c
        }
        // First run (or a board that answers oddly): start from black rather
        // than failing the paint request.
        Err(_) => vec![(0u8, 0u8, 0u8); matrix_size],
    };
    let mut applied = 0usize;
    for &(idx, rgb) in updates {
        if let Some(slot) = colors.get_mut(idx as usize) {
            *slot = rgb;
            applied += 1;
        }
    }
    let mut data = Vec::with_capacity(colors.len() * 3);
    for (r, g, b) in &colors {
        data.extend_from_slice(&[*r, *g, *b]);
    }
    ctx.kb.upload_userpic(slot, &data).map_err(|e| e.to_string())?;

    // Show the picture. Mode 13 ignores the RGB bytes and takes the slot via
    // the option nibble. Speed 0 keeps a static picture static. A wiped config
    // reports brightness 0, which made "paint a key" look like the whole
    // keyboard turned off, so fall back to full brightness there.
    let brightness = brightness.unwrap_or_else(|| {
        ctx.kb
            .get_led_params()
            .map(|p| p.brightness)
            .unwrap_or(4)
    });
    let brightness = if brightness == 0 { 4 } else { brightness.min(4) };
    let speed = speed.unwrap_or(0).min(monsgeek_keyboard::led::SPEED_MAX);
    ctx.kb
        .set_led_with_option(USERPIC_LED_MODE, brightness, speed, 0, 0, 0, false, slot)
        .map_err(|e| e.to_string())?;
    // Let the picture render once, then freeze it in mode 25: the UserPicture
    // renderer flickers a single LED on this board, while mode 25 keeps showing
    // the last frame without it.
    std::thread::sleep(std::time::Duration::from_millis(300));
    ctx.kb
        .set_led(PERKEY_LIVE_LED_MODE, brightness, 0, 0, 0, 0, false)
        .map_err(|e| e.to_string())?;
    Ok(applied)
}

/// Export the current profile in a Wooting-shaped JSON document.
///
/// Reads one full status snapshot plus the base keymatrix layer (one 8-page
/// read), and maps our 60% positions onto the 60HE layout the importer knows.
pub fn export_wooting(ctx: &BoardContext) -> Result<serde_json::Value, String> {
    let snap = read_snapshot(ctx).map_err(|e| e.to_string())?;
    let base = ctx
        .kb
        .get_keymatrix(ctx.kb.active_profile(), KeymatrixLayer::BASE, LAYER_PAGES)
        .map_err(|e| e.to_string())?;
    let layer1 = ctx
        .kb
        .get_keymatrix(
            ctx.kb.active_profile(),
            KeymatrixLayer::try_from(1).map_err(|e| e.to_string())?,
            LAYER_PAGES,
        )
        .map_err(|e| e.to_string())?;
    let by_idx: BTreeMap<u8, &KeySnapshot> = snap.keys.iter().map(|k| (k.index, k)).collect();

    let mut keys = Vec::new();
    for &(row, col, name) in crate::wooting::wooting_positions() {
        let Some(idx) = ctx.kb.matrix_key_index(name) else {
            continue;
        };
        let Some(key) = by_idx.get(&idx) else {
            continue;
        };
        let usage = base.get(idx as usize * 4 + 2).copied().unwrap_or(0);
        let hold_usage = layer1.get(idx as usize * 4 + 2).copied().unwrap_or(usage);
        let mode = match key.mode.as_str() {
            "modtap" => crate::wooting::ExportMode::ModTap,
            "toggle_hold" | "toggle_dots" => crate::wooting::ExportMode::Toggle,
            _ => crate::wooting::ExportMode::Other,
        };
        keys.push(crate::wooting::ExportKey {
            row,
            col,
            usage,
            hold_usage,
            mode,
            actuation_mm: key.actuation_mm,
            rapid_trigger: key.rapid_trigger,
            rt_lift_mm: key.rt_lift_mm,
        });
    }

    let mut socd = Vec::new();
    for key in &snap.keys {
        if let Some(partner) = key.snaptap_partner
            && partner > key.index
            && let Some(other) = by_idx.get(&partner)
            // The document is in Wooting positions, not our matrix indices:
            // key.row/col is col * 6 + row and does not match for every key.
            && let (Some(a), Some(b)) = (
                crate::wooting::wooting_position_for_name(&key.name),
                crate::wooting::wooting_position_for_name(&other.name),
            )
        {
            socd.push((a, b));
        }
    }

    Ok(crate::wooting::build_export(
        &format!("MonsGeek {} export", snap.display_name),
        &keys,
        &socd,
        snap.turbo_mode,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fun60_pro_fallback_names_cover_wasd_and_modifiers() {
        assert_eq!(FUN60_PRO_2304_NAMES[14], "W");
        assert_eq!(FUN60_PRO_2304_NAMES[9], "A");
        assert_eq!(FUN60_PRO_2304_NAMES[15], "S");
        assert_eq!(FUN60_PRO_2304_NAMES[21], "D");
        assert_eq!(FUN60_PRO_2304_NAMES[41], "Space");
        assert_eq!(FUN60_PRO_2304_NAMES[83], "RCtrl");
    }

    #[test]
    fn parse_mode_roundtrips_expected_variants() {
        assert_eq!(parse_mode("normal").unwrap(), KeyMode::Normal);
        assert_eq!(parse_mode("snaptap").unwrap(), KeyMode::SnapTap);
        assert_eq!(parse_mode("mt").unwrap(), KeyMode::ModTap);
        assert!(parse_mode("bogus").is_err());
    }

    #[test]
    fn decode_keymatrix_names_handles_hid_fn_and_empty_slots() {
        let raw = [
            0, 0, 0, 0,       // slot 0: empty
            0, 0, 0x1A, 0,    // slot 1: HID 0x1A = W
            10, 1, 0, 0,      // slot 2: Fn key
            0, 0, 0x04, 0,    // slot 3: HID 0x04 = A
        ];
        assert_eq!(decode_keymatrix_names(&raw), vec!["", "W", "Fn", "A"]);
    }

    #[test]
    fn device_list_lookup_matches_vid_pid_id_and_rates() {
        let list = vec![DeviceJsonEntry {
            id: 2304,
            vid: 0x3151,
            pid: 0x502D,
            name: "ry5088_akko_fun60pro_1m_8k".into(),
            display_name: "FUN60 PRO".into(),
            key_count: Some(61),
            magnetism: Some(true),
            no_magnetic_switch: None,
            report_rate: Some(8000),
            travel_setting: None,
            hot_swap: Some(true),
            supported_switch_types: vec!["高特".into(), "磁玉".into()],
            special_switch_display_name: BTreeMap::new(),
            screen: None,
            light_effects: vec![DeviceLightEffect {
                mode: 4,
                kind: "LightWave".into(),
                max_speed: Some(4),
                rgb: Some(true),
                ..Default::default()
            }],
            has_side_light: Some(true),
            side_light_effects: vec![],
        }];
        let found = find_device_in_list(&list, 0x3151, 0x502D, 2304).unwrap();
        assert_eq!(found.display_name, "FUN60 PRO");
        assert!(found.has_magnetism());
        assert_eq!(found.supported_rates(), vec![8000, 4000, 2000, 1000, 500, 250, 125]);
        assert_eq!(found.light_effects[0].mode, 4);
        assert_eq!(found.light_effects[0].kind, "LightWave");
        assert_eq!(found.light_effects[0].max_speed, Some(4));
        assert_eq!(found.light_effects[0].rgb, Some(true));
    }

    #[test]
    fn fn_actions_are_unique_type_10_entries() {
        let list = fn_action_list();
        assert!(!list.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        for action in &list {
            assert_eq!(action.raw[0], 10, "SPECIAL_FN config type");
            assert_eq!(action.raw[1], action.sub);
            assert!(seen.insert(action.raw), "duplicate Fn action {:?}", action.raw);
        }
        // The requested families: Fn hold (layer switch), Fn toggle, Fn lock.
        for sub in [1u8, 9, 12] {
            assert!(list.iter().any(|a| a.sub == sub), "missing sub {sub}");
        }
    }

    #[test]
    fn device_travel_setting_reads_the_vendor_travel_max() {
        let entry: DeviceJsonEntry = serde_json::from_value(serde_json::json!({
            "id": 2311,
            "vid": 0x3151,
            "pid": 0x5030,
            "displayName": "MK-BOX",
            "travelSetting": {
                "travel": { "min": 0.1, "max": 3.3, "step": 0.05 },
                "deadzone": { "min": 0, "max": 1, "default": 0.3 }
            }
        }))
        .unwrap();
        let travel = entry
            .travel_setting
            .as_ref()
            .and_then(|t| t.travel.as_ref())
            .and_then(|r| r.max);
        assert_eq!(travel, Some(3.3));
    }

    #[test]
    fn priority_mask_helpers_cover_wasd_and_five_key_list() {
        // FUN60 Pro: A=9 (col 1), W=14 (col 2), S=15 (col 2), D=21 (col 3), Enter=81 (col 13)
        let wasd = mask_from_indices(&[9, 14, 15, 21]);
        let wasd_keys = decode_priority_keys(1, wasd);
        assert_eq!(wasd_keys, vec![9, 14, 15, 21]);
        assert_eq!(keys_columns(&wasd_keys), vec![1, 2, 3]);

        // Custom mode=3 supports keys >= 64 (e.g. Enter=81) and caps cleanly at 5 keys
        let (clean, payload) = encode_priority_key_list(&[9, 14, 15, 21, 81, 9]).unwrap();
        assert_eq!(clean, vec![9, 14, 15, 21, 81]);
        assert_eq!(decode_priority_keys(3, payload), vec![9, 14, 15, 21, 81]);
        // Only mode 3 is a key list. Every other non-zero mode is a 64-bit
        // mask (the firmware canonicalises unknown mask modes to 0xFF on
        // read), so a list payload must not decode as one.
        assert_eq!(decode_priority_keys(4, payload), vec![0, 3, 9, 10, 11]);
        assert_eq!(decode_priority_keys(4, u64::MAX), vec![0, 1, 2, 3, 4]);
        assert_eq!(keys_columns(&clean), vec![1, 2, 3, 13]);

        // Rejects >5 distinct keys
        assert!(encode_priority_key_list(&[1, 2, 3, 4, 5, 7]).is_err());
    }

    #[test]
    fn snaptap_binds_only_needed_for_snaptap_modes() {
        assert!(needs_snaptap_binds(&[0, 7, 0]));
        assert!(needs_snaptap_binds(&[0x87]));
        assert!(!needs_snaptap_binds(&[0, 2, 0x80]));
        assert!(!needs_snaptap_binds(&[]));
    }

    #[test]
    fn snaptap_partner_requires_a_mutual_real_binding() {
        let real: BTreeSet<usize> = [1, 2, 3, 9, 21].into_iter().collect();

        // A zero-filled page (what a foreign/crossed 64-byte report looks like)
        // binds every key to index 0, which is a matrix gap.
        let zeroed = vec![0u8; 84];
        assert_eq!(valid_snaptap_partner(&zeroed, 2, &real), None);
        assert_eq!(valid_snaptap_partner(&zeroed, 3, &real), None);

        // One-sided binding: A says D, but D still says unbound.
        let mut one_sided = vec![monsgeek_keyboard::SNAPTAP_UNBOUND; 84];
        one_sided[9] = 21;
        assert_eq!(valid_snaptap_partner(&one_sided, 9, &real), None);

        // Real pair.
        let mut pair = vec![monsgeek_keyboard::SNAPTAP_UNBOUND; 84];
        pair[9] = 21;
        pair[21] = 9;
        assert_eq!(valid_snaptap_partner(&pair, 9, &real), Some(21));
        assert_eq!(valid_snaptap_partner(&pair, 21, &real), Some(9));

        // A pair pointing at a matrix gap (Tab=2 is real here, index 0 is not).
        let mut gap = vec![monsgeek_keyboard::SNAPTAP_UNBOUND; 84];
        gap[2] = 0;
        gap[0] = 2;
        assert_eq!(valid_snaptap_partner(&gap, 2, &real), None);
    }

    #[test]
    fn parse_hex_rgb_parses_standard_colors_and_rejects_bad_lengths() {        assert_eq!(parse_hex_rgb("#ff8040").unwrap(), (255, 128, 64));
        assert_eq!(parse_hex_rgb("00AEEF").unwrap(), (0, 174, 239));
        assert!(parse_hex_rgb("#fff").is_err());
    }

    #[test]
    fn light_type_labels_use_vendor_display_names() {
        assert_eq!(light_type_label("LightWave"), "Flowing Light");
        assert_eq!(light_type_label("LightPressAction"), "Shadow");
        assert_eq!(light_type_label("LightUserPicture"), "Custom");
        // Unknown types fall back to the name without the Light prefix.
        assert_eq!(light_type_label("LightFutureThing"), "FutureThing");
        let mut seen = std::collections::BTreeSet::new();
        for (kind, label) in LIGHT_TYPE_LABELS {
            assert!(seen.insert(*kind), "duplicate type {kind}");
            assert!(!label.is_empty());
            assert_eq!(light_type_label(kind), *label);
        }
    }

    #[test]
    fn macro_stride_workaround_only_reads_even_stored_slots() {
        // Without the workaround, ask for the stored slot directly.
        assert_eq!(macro_read_index(0, false), Some(0));
        assert_eq!(macro_read_index(5, false), Some(5));
        // GET k returns stored slot 2k, so even slots use half index.
        assert_eq!(macro_read_index(0, true), Some(0));
        assert_eq!(macro_read_index(2, true), Some(1));
        assert_eq!(macro_read_index(4, true), Some(2));
        // Odd stored slots are never returned by GET.
        assert_eq!(macro_read_index(1, true), None);
        assert_eq!(macro_read_index(15, true), None);
    }

    #[test]
    fn switch_type_options_apply_vendor_display_names() {
        let supported = vec!["高特".to_string(), "磁玉".to_string(), "nope".to_string()];
        let mut special = BTreeMap::new();
        special.insert("高特".to_string(), "炫光".to_string());
        let options = switch_type_options(&supported, &special);
        assert_eq!(options.len(), 2, "unknown switch names are dropped");
        assert_eq!(options[0].index, 0);
        assert_eq!(options[0].name, "炫光");
        assert_eq!(options[1].index, 1);
        assert_eq!(options[1].name, "磁玉");
    }

    #[test]
    fn magnetic_mode_readback_is_unsupported_on_the_fun60() {
        // Verified on hardware: raw 0x9D is an echo with a zero payload.
        assert!(!magnetic_mode_readback_supported(2304));
        assert!(magnetic_mode_readback_supported(2949));
    }

    #[test]
    fn histogram_percentiles_follow_bucket_edges() {
        let mut hist = [0u32; KeyboardInterface::BENCH_HIST_BUCKETS];
        hist[7] = 90;
        hist[8] = 10;
        // Bucket 7 ends at 2^14-1 cycles; bucket 8 at 2^15-1.
        let p50 = hist_percentile_us(&hist, 0.50, 216_000_000.0);
        assert!((p50 - 16383.0 / 216.0).abs() < 1e-6, "{p50}");
        let p95 = hist_percentile_us(&hist, 0.95, 216_000_000.0);
        assert!((p95 - 32767.0 / 216.0).abs() < 1e-6, "{p95}");
        assert_eq!(hist_percentile_us(&[0; 16], 0.5, 216_000_000.0), 0.0);
    }

    #[test]
    fn device_id_fallback_is_pid_scoped_and_flagged() {
        assert_eq!(resolve_dev_id(0, 0x502D), (2304, true));
        assert_eq!(resolve_dev_id(0, 0x5030), (0, false));
        assert_eq!(resolve_dev_id(2949, 0x502D), (2949, false));
    }

    #[test]
    fn wired_only_models_are_flagged_for_ui_and_api() {
        // The server rejects sleep writes and the UI hides the rows from this.
        assert!(is_wired_only(2304));
        assert!(!is_wired_only(2949));
    }

    #[test]
    fn device_choice_prefers_wired_and_honours_an_explicit_path() {
        use monsgeek_transport::{DiscoveredDevice, TransportDeviceInfo, TransportType};
        let discovered = |path: &str, transport: TransportType| DiscoveredDevice {
            info: TransportDeviceInfo {
                vid: 0x3151,
                pid: 0x502D,
                is_dongle: matches!(transport, TransportType::HidDongle),
                transport_type: transport,
                device_path: path.to_string(),
                serial: None,
                product_name: None,
            },
        };
        let list = vec![
            discovered("bt", TransportType::Bluetooth),
            discovered("wire", TransportType::HidWired),
            discovered("dongle", TransportType::HidDongle),
        ];
        assert_eq!(choose_device(&list, None).unwrap().info.device_path, "wire");
        assert_eq!(
            choose_device(&list, Some("bt")).unwrap().info.device_path,
            "bt"
        );
        // An unknown path falls back to the normal preference.
        assert_eq!(
            choose_device(&list, Some("missing")).unwrap().info.device_path,
            "wire"
        );
        assert!(choose_device(&[], None).is_none());
    }

    #[test]
    fn side_mode_view_joins_vendor_capabilities() {
        let effects = vec![LightEffectOption {
            mode: 7, // LightSnake
            name: "Flow".into(),
            max_value: Some(4),
            max_speed: Some(0),
            options: vec![None, Some("Z shape".into())],
            rgb: Some(true),
            dazzle: Some(false),
        }];
        let views = side_led_modes(&effects);
        assert_eq!(views.len(), 7);
        let snake = views
            .iter()
            .find(|v| v.mode == monsgeek_keyboard::SideLedMode::Snake.to_u8())
            .unwrap();
        assert_eq!(snake.max_speed, Some(0));
        assert_eq!(snake.options.len(), 2);
        assert_eq!(snake.dazzle, Some(false));
        let off = views.iter().find(|v| v.mode == 0).unwrap();
        assert!(off.max_speed.is_none());
        assert!(off.options.is_empty());
    }

    #[test]
    fn old_128_entry_backups_are_trimmed_to_the_writable_matrix() {
        let entries: Vec<(u8, [u8; 4])> =
            (0..128u16).map(|i| (i as u8, [i as u8, 0, 0, 0])).collect();
        let valid = valid_layer_entries(&entries);
        assert_eq!(valid.len(), LAYER_POSITIONS);
        assert_eq!(valid.last().unwrap().0, 125);
    }

    #[test]
    fn parse_hex_bytes_accepts_prefix_and_rejects_odd_length() {
        assert_eq!(parse_hex_bytes("0x00ffA5").unwrap(), vec![0, 255, 165]);
        assert_eq!(parse_hex_bytes("").unwrap(), Vec::<u8>::new());
        assert!(parse_hex_bytes("abc").is_err());
        assert!(parse_hex_bytes("zz").is_err());
    }

    #[test]
    fn screen_metadata_resolves_color_mode_and_geometry() {
        let rgb16: DeviceScreen = serde_json::from_value(serde_json::json!({
            "mode": "16",
            "size": { "w": 240, "h": 135 },
            "layer": ["1", "2", "3"],
            "date": true,
            "canSwitchLanguage": true,
            "canSyncSystemInfo": false,
        }))
        .unwrap();
        let s = screen_snapshot(&rgb16).unwrap();
        assert_eq!((s.width, s.height), (240, 135));
        assert_eq!(s.bytes_per_pixel, 2);
        assert_eq!(s.layers.len(), 3);
        assert!(s.can_set_clock);
        assert!(s.can_switch_language);
        assert!(!s.can_sync_system_info);

        let rgb24: DeviceScreen =
            serde_json::from_value(serde_json::json!({ "mode": "24", "size": { "w": 128, "h": 64 } }))
                .unwrap();
        let s24 = screen_snapshot(&rgb24).unwrap();
        assert_eq!(s24.bytes_per_pixel, 3);
        // Capabilities are opt-in: absent metadata must not offer the control.
        assert!(!s24.can_set_clock && !s24.can_switch_language);

        // A zero geometry entry is not a usable screen.
        let empty: DeviceScreen =
            serde_json::from_value(serde_json::json!({ "size": { "w": 0, "h": 0 } })).unwrap();
        assert!(screen_snapshot(&empty).is_none());
    }
}
