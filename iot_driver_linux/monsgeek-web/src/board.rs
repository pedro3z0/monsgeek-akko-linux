use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use monsgeek_keyboard::{
    BenchmarkTelemetry, DksAction, KeyMode, KeyTriggerSettings, KeyboardError, KeyboardInterface,
    KeyboardOptions, LedMode, ModeByte, PatchInfo, Precision, ProtocolFamily, RgbColor,
    TravelDepth,
};
use monsgeek_transport::protocol::{KeymatrixLayer, Profile};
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
}

#[derive(Serialize)]
pub struct PatchSnapshot {
    pub version: u8,
    pub capabilities: u16,
    pub name: String,
    pub standard_rt: bool,
    pub turbo: bool,
    pub priority_scan: bool,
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
}

#[derive(Serialize)]
pub struct LedSnapshot {
    pub mode: u8,
    pub brightness: u8,
    pub speed: u8,
    pub rainbow: bool,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Serialize)]
pub struct StatusSnapshot {
    pub connected: bool,
    pub dev_id: u32,
    pub display_name: String,
    pub layout_source: String,
    pub cols: u8,
    pub version: String,
    pub precision: String,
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
    pub keys: Vec<KeySnapshot>,
    /// Actuation ceiling for this board (3.4 mm on the FUN60 Pro).
    pub max_travel_mm: f32,
    /// Ceiling the vendor app uses for settable act/release/RT (3.3 mm here).
    pub trigger_max_mm: f32,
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
    for (i, chunk) in data.chunks_exact(4).enumerate() {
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
    for (key, raw) in entries {
        match fn_sys {
            Some(sys) => ctx
                .kb
                .set_fn_config_for_sys(sys.min(1), prof, *key, *raw)
                .map_err(|e| format!("key {key}: {e}"))?,
            None => ctx
                .kb
                .set_keymatrix_config(prof, *key, km_layer.expect("set when fn_sys is None"), *raw, true)
                .map_err(|e| format!("key {key}: {e}"))?,
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    read_layer(ctx, profile, layer, fn_sys)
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
    let prof = Profile::try_from(profile).map_err(|e| e.to_string())?;
    match fn_sys {
        Some(sys) => ctx
            .kb
            .set_fn_config_for_sys(sys.min(1), prof, key, [0, 0, usage, 0])
            .map_err(|e| e.to_string())?,
        None => {
            let l = KeymatrixLayer::try_from(layer).map_err(|e| e.to_string())?;
            ctx.kb
                .set_keymatrix(prof, key, usage, true, l)
                .map_err(|e| e.to_string())?;
        }
    }
    // Report what the device actually stored, not what we asked for. The board
    // can answer the first read after a write with the previous state, so poll
    // until the new value appears (bounded) instead of trusting one read.
    let want = [0u8, 0, usage, 0];
    let mut last = None;
    for attempt in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 { 40 } else { 90 }));
        let entries = read_layer(ctx, profile, layer, fn_sys)?;
        let entry = entries
            .into_iter()
            .find(|e| e.index == key)
            .ok_or_else(|| format!("key {key} missing from read-back"))?;
        if entry.raw == want {
            return Ok(entry);
        }
        last = Some(entry);
    }
    Ok(last.expect("loop always reads at least once"))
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

pub fn connect_board() -> Result<BoardContext, Box<dyn std::error::Error>> {
    let devices = list_devices_sync()?;
    // Deterministic preference instead of "whatever enumerated first": a wired
    // keyboard is directly reachable, the dongle is a relay, BLE is slowest.
    let dev = devices
        .into_iter()
        .min_by_key(|d| match d.info.transport_type {
            monsgeek_transport::TransportType::HidWired => 0,
            monsgeek_transport::TransportType::HidDongle => 1,
            monsgeek_transport::TransportType::Bluetooth => 2,
            _ => 3,
        })
        .ok_or("No MonsGeek/Akko HID device found")?;
    let vid = dev.info.vid;
    let pid = dev.info.pid;
    let flow = open_device_sync(&dev)?;

    // Probe dev_id & version before full KeyboardInterface setup
    let probe_kb = KeyboardInterface::new(flow.clone(), 84, true, ProtocolFamily::Ry5088);
    let mut dev_id = probe_kb.get_device_id().unwrap_or(0);
    if dev_id == 0 && pid == 0x502D {
        dev_id = 2304;
    }
    let version = probe_kb.get_version().unwrap_or_else(|_| monsgeek_keyboard::FirmwareVersion::new(0x0309));
    let precision = probe_kb.get_precision().unwrap_or_default();

    let dev_meta = lookup_device(vid, pid, dev_id);
    let has_magnetism = dev_meta.as_ref().map(|d| d.has_magnetism()).unwrap_or(true);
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
            let extent = last_probed.max(fallback_count).max(60).min(126) as u8;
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
        max_travel_mm,
        trigger_max_mm,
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
    let profile = ctx.kb.get_profile().unwrap_or(Profile::default()).get();
    let polling_hz = ctx
        .kb
        .get_polling_rate()
        .map(|r| r.to_hz())
        .unwrap_or(0);
    let patch: Option<PatchInfo> = ctx.patch.clone();
    let has_std_rt = patch.as_ref().is_some_and(|p| p.capabilities & (1 << 7) != 0);
    let turbo_mode = if patch.as_ref().is_some_and(|p| p.has_turbo()) {
        ctx.kb.get_turbo_mode().ok()
    } else {
        None
    };
    let rt_flavour = if has_std_rt || ctx.version_raw >= 0x0400 {
        ctx.kb.get_rt_flavour().ok()
    } else {
        None
    };
    let (priority_mode, priority_mask) = if patch.as_ref().is_some_and(|p| p.has_priority_scan()) {
        ctx.kb
            .get_priority_mask()
            .map(|(m, mask)| (Some(m), Some(mask)))
            .unwrap_or((None, None))
    } else {
        (None, None)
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
        r: p.color.r,
        g: p.color.g,
        b: p.color.b,
    });
    let all = ctx.kb.get_all_triggers()?;
    let st_binds = ctx.kb.get_snaptap_binds().unwrap_or_default();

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
        });
    }

    let cols = keys.iter().map(|k| k.col + 1).max().unwrap_or(14).max(1);

    Ok(StatusSnapshot {
        connected: true,
        dev_id: ctx.dev_id,
        display_name: ctx.display_name.clone(),
        layout_source: ctx.layout_source.clone(),
        cols,
        version: ctx.version.clone(),
        precision: prec.as_str().to_string(),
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
    let factor = ctx.precision.factor() as f64;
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
    let factor = ctx.precision.factor() as f64;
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
    let factor = ctx.precision.factor() as f64;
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

pub fn run_bench(ctx: &BoardContext, duration_ms: u64) -> Result<BenchResult, KeyboardError> {
    let clamped = duration_ms.clamp(200, 5000);
    ctx.kb.set_benchmark_mode(true)?;
    std::thread::sleep(std::time::Duration::from_millis(clamped));
    // Always disarm, even when the telemetry read fails: benchmark mode changes
    // key timing and must not be left on until the next reset.
    let t = ctx.kb.get_benchmark_telemetry();
    let _ = ctx.kb.set_benchmark_mode(false);
    let t: BenchmarkTelemetry = t?;
    Ok(BenchResult {
        duration_ms: clamped,
        min_us: t.min_us(),
        max_us: t.max_us(),
        last_us: t.last_us(),
        avg_us: t.avg_us(),
        jitter_us: t.jitter_us(),
        freq_hz: t.freq_hz(),
        samples: t.sample_count,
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
        if let Some(v) = value {
            if !v.is_finite() || v < 0.0 || v > max_mm {
                return Err(KeyboardError::InvalidParameter(format!(
                    "{name} must be 0-{max_mm:.1}mm (got {v})"
                )));
            }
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

pub fn apply_rate(ctx: &BoardContext, hz: u16) -> Result<(), String> {
    let rate = PollingRate::from_hz(hz).ok_or_else(|| format!("unsupported polling rate: {hz} Hz"))?;
    ctx.kb.set_polling_rate(rate).map_err(|e| e.to_string())
}

pub fn apply_options(
    ctx: &BoardContext,
    anti_mistouch: Option<bool>,
    rt_stability: Option<u8>,
    wasd_swap: Option<bool>,
) -> Result<KeyboardOptions, String> {
    let mut opts = ctx.kb.get_kb_options().map_err(|e| e.to_string())?;
    if let Some(v) = anti_mistouch {
        opts.anti_mistouch = v;
    }
    if let Some(v) = rt_stability {
        opts.rt_stability = v.min(3);
    }
    if let Some(v) = wasd_swap {
        opts.wasd_swap = v;
    }
    ctx.kb.set_kb_options(&opts).map_err(|e| e.to_string())?;
    Ok(opts)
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
    Ok((mode, mask, active_keys))
}

pub fn apply_led_settings(
    ctx: &BoardContext,
    mode_u8: Option<u8>,
    brightness: Option<u8>,
    speed: Option<u8>,
    rainbow: Option<bool>,
    rgb: Option<(u8, u8, u8)>,
) -> Result<LedSnapshot, String> {
    let mut params = ctx.kb.get_led_params().map_err(|e| e.to_string())?;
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
    if let Some(rb) = rainbow {
        params.direction = if rb {
            monsgeek_keyboard::led::DAZZLE_ON
        } else {
            monsgeek_keyboard::led::DAZZLE_OFF
        };
    } else if rgb.is_some() {
        // Switching to an explicit hex color must disable Dazzle/rainbow cycling,
        // otherwise firmware ignores the RGB bytes and keeps rainbow/white.
        params.direction = monsgeek_keyboard::led::DAZZLE_OFF;
    }
    if let Some((r, g, b)) = rgb {
        params.color = RgbColor::new(r, g, b);
    }
    ctx.kb.set_led_params(&params).map_err(|e| e.to_string())?;
    Ok(LedSnapshot {
        mode: params.mode as u8,
        brightness: params.brightness,
        speed: params.speed,
        rainbow: (params.direction & 0x0F) == monsgeek_keyboard::led::DAZZLE_ON,
        r: params.color.r,
        g: params.color.g,
        b: params.color.b,
    })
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
        .chunks_exact(3)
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
        }];
        let found = find_device_in_list(&list, 0x3151, 0x502D, 2304).unwrap();
        assert_eq!(found.display_name, "FUN60 PRO");
        assert!(found.has_magnetism());
        assert_eq!(found.supported_rates(), vec![8000, 4000, 2000, 1000, 500, 250, 125]);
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
        assert_eq!(decode_priority_keys(4, payload), vec![9, 14, 15, 21, 81]);
        assert!(decode_priority_keys(4, u64::MAX).is_empty());
        assert_eq!(keys_columns(&clean), vec![1, 2, 3, 13]);

        // Rejects >5 distinct keys
        assert!(encode_priority_key_list(&[1, 2, 3, 4, 5, 7]).is_err());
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
}
