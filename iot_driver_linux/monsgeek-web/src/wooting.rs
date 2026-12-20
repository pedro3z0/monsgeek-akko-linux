//! Import per-key settings from a Wooting profile.
//!
//! A Wooting profile code is not a self-contained encoding: Wootility resolves
//! it through an API (`GET {APP_URL}/fetch-profile/{code}`), so the profile JSON
//! has to be fetched before it can be read. This module does that on the server
//! (the browser cannot: the profile service sends no CORS headers) and converts
//! the parts that have a meaning on this keyboard.
//!
//! The analog tables index keys by Wooting matrix position `(rowNr, colNr)`.
//! The base-layer remap at the same position names the key assigned there, so
//! that is used as the key identity. That is exact for unmodified keys and
//! follows a remap for the rest, which is the useful behaviour: settings travel
//! with the key the user actually presses.

use std::collections::BTreeMap;
use std::time::Duration;

use monsgeek_keyboard::{KeyboardInterface, Precision, TravelDepth};
use serde::Serialize;
use serde_json::Value;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    pub name: String,
    pub code: String,
    pub device: Option<u64>,
    pub keys: Vec<ImportKey>,
    pub remap: Vec<RemapEntry>,
    pub modtap: Vec<ModTapEntry>,
    pub snaptap: Vec<SnapTapEntry>,
    pub dks: Vec<DksImportEntry>,
    pub toggle: Vec<ToggleEntry>,
    /// Turbo mode (1 = on) when the source profile has Tachyon mode enabled.
    pub turbo: Option<u8>,
    /// Positions the source profile sets that have no matching key here.
    pub skipped_positions: usize,
    pub notes: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DksImportEntry {
    pub index: u8,
    pub name: String,
    /// Shallow trigger point, when the profile stores one.
    pub travel_mm: Option<f32>,
    pub rows: Vec<DksRowImport>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DksRowImport {
    pub usage: u8,
    pub usage_name: String,
    pub actions: [u8; 4],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModTapEntry {
    pub index: u8,
    pub name: String,
    pub tap: u8,
    pub tap_name: String,
    pub hold: u8,
    pub hold_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapTapEntry {
    pub a: u8,
    pub a_name: String,
    pub b: u8,
    pub b_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleEntry {
    pub index: u8,
    pub name: String,
    pub usage: u8,
    pub usage_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemapEntry {
    pub index: u8,
    pub name: String,
    pub usage: u8,
    pub usage_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportKey {
    pub index: u8,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actuation_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rt_press_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rt_lift_mm: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rapid_trigger: Option<bool>,
}

/// Accepts a bare code, a `wootwoot://import-profile?code=...` deep link, or a
/// Wootabase profile URL.
pub fn parse_code(input: &str) -> Result<String, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("enter a Wooting profile code or link".into());
    }
    let code = if let Some(rest) = text.split("code=").nth(1) {
        rest.split(['&', '#']).next().unwrap_or(rest)
    } else if text.contains('/') {
        text.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(text)
    } else {
        text
    }
    .trim();
    if code.len() < 8 || code.len() > 128 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("that does not look like a Wooting profile code".into());
    }
    Ok(code.to_string())
}

pub fn fetch_profile(code: &str) -> Result<Value, String> {
    let url = format!("https://wootabase.com/fetch-profile/{code}");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("monsgeek-web/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(&url)
        .send()
        .map_err(|e| format!("could not reach the profile service: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "profile service returned HTTP {} for this code",
            response.status()
        ));
    }
    response
        .json::<Value>()
        .map_err(|e| format!("profile service returned invalid JSON: {e}"))
}

/// Wooting keycode (`remap` value) to HID usage.
///
/// The table in Wootility is a sequence: bytes 1..=97 follow HID usage 4..=100
/// (so `usage = byte + 3`), and modifiers start at byte 99 (`usage = 224`).
/// The handful of keypad/media keys with exceptions are not on this keyboard.
fn usage_from_byte(byte: u8) -> Option<u8> {
    match byte {
        1..=97 => Some(byte + 3),
        99..=106 => Some(224 + (byte - 99)),
        119 => Some(101), // Menu
        _ => None,
    }
}

/// Inverse of [`usage_from_byte`], for exporting a profile Wootility/our
/// importer can read back.
fn byte_from_usage(usage: u8) -> Option<u8> {
    match usage {
        4..=100 => Some(usage - 3),
        224..=231 => Some(99 + (usage - 224)),
        101 => Some(119), // Application / Menu
        _ => None,
    }
}

fn round2(value: f32) -> f32 {
    (value * 100.0).round() / 100.0
}

fn median(values: &[f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = v.len() / 2;
    Some(if v.len().is_multiple_of(2) {
        round2((v[mid - 1] + v[mid]) / 2.0)
    } else {
        round2(v[mid])
    })
}

/// Base mode of an exported key, for the `akc` section.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    Other,
    ModTap,
    Toggle,
}

/// One key as needed by the exporter.
#[derive(Clone)]
pub struct ExportKey {
    pub row: u8,
    pub col: u8,
    pub usage: u8,
    /// Layer-1 output (the hold key for Mod-Tap).
    pub hold_usage: u8,
    pub mode: ExportMode,
    pub actuation_mm: f32,
    pub rapid_trigger: bool,
    pub rt_lift_mm: f32,
}

/// Build a Wooting-shaped profile JSON from our settings.
///
/// Re-importable by this driver's importer: `target.device = 9` (60HE
/// positions), `remap[0]`, `analog`, `customActuations` and SOCD entries in
/// `akc`. DKS/Mod-Tap/Toggle are not exported yet.
/// One SOCD pair: (positive position, negative position), each (key, ?).
type SocdPair = ((u8, u8), (u8, u8));

pub fn build_export(
    name: &str,
    keys: &[ExportKey],
    socd: &[SocdPair],
    turbo: Option<u8>,
) -> Value {
    let mut remap = Vec::new();
    let mut custom = Vec::new();
    let mut per_rt = Vec::new();
    for k in keys {
        let index = serde_json::json!({ "rowNr": k.row, "colNr": k.col });
        if k.usage != 0
            && let Some(byte) = byte_from_usage(k.usage)
        {
            remap.push(serde_json::json!({ "index": index, "value": byte }));
        }
        custom.push(serde_json::json!({
            "index": index,
            "value": round2(k.actuation_mm),
        }));
        if k.rapid_trigger {
            per_rt.push(serde_json::json!({ "index": index, "value": true }));
        }
    }
    let rt_bands: Vec<f32> = keys
        .iter()
        .filter(|k| k.rapid_trigger)
        .map(|k| k.rt_lift_mm)
        .collect();
    let actuations: Vec<f32> = keys
        .iter()
        .map(|k| k.actuation_mm)
        .filter(|v| *v > 0.0)
        .collect();
    let mut akc: Vec<Value> = socd
        .iter()
        .map(|((ar, ac), (br, bc))| {
            serde_json::json!({
                "keyIndex": { "rowNr": ar, "colNr": ac },
                "socd": {
                    "secondaryKey": { "rowNr": br, "colNr": bc },
                },
            })
        })
        .collect();
    for k in keys {
        let index = serde_json::json!({ "rowNr": k.row, "colNr": k.col });
        match k.mode {
            ExportMode::ModTap => {
                if let (Some(tap), Some(hold)) =
                    (byte_from_usage(k.usage), byte_from_usage(k.hold_usage))
                {
                    akc.push(serde_json::json!({
                        "keyIndex": index,
                        "modTap": {
                            "tapKey": { "byte": tap },
                            "holdKey": { "byte": hold },
                        },
                    }));
                }
            }
            ExportMode::Toggle => {
                if let Some(toggle) = byte_from_usage(k.usage) {
                    akc.push(serde_json::json!({
                        "keyIndex": index,
                        "toggleKey": { "keybind": { "byte": toggle } },
                    }));
                }
            }
            ExportMode::Other => {}
        }
    }

    serde_json::json!({
        "name": name,
        "target": { "device": 9 },
        "remap": [remap],
        "customActuations": custom,
        "analog": {
            "rapidTrigger": !rt_bands.is_empty(),
            "rapidTriggerSensitivity": median(&rt_bands).unwrap_or(0.15),
            "actPoint": median(&actuations).unwrap_or(2.0),
            "perKeyRapidTrigger": per_rt,
            "tachyonMode": turbo.unwrap_or(0) != 0,
        },
        "akc": akc,
    })
}

/// Release point that gives Rapid Trigger the same band Wooting uses.
///
/// Keeps the 0.10 mm floor when actuation leaves room for it, but is always
/// strictly below actuation: at 0.10 mm actuation the old floor produced
/// release == actuation, i.e. no hysteresis at all.
fn rt_release(actuation: f32, sensitivity: f32) -> f32 {
    let floor = round2((actuation - 0.01).max(0.0)).min(0.10);
    round2((actuation - sensitivity).max(floor))
}

/// A remap is only worth writing when the profile's usage differs from what
/// the key already emits. An unknown factory keycode is not a difference.
fn remap_needed(factory: Option<u8>, usage: u8) -> bool {
    matches!(factory, Some(factory) if factory != usage)
}

/// Wooting matrix position -> key name on this board.
///
/// Reconstructed from the standard 60% ANSI layout and checked against the
/// base-layer defaults of a real 60HE profile: every unmodified position
/// matched. The two extra positions some Wooting models carry (row 3 col 12,
/// row 4 col 1) and the Fn key are deliberately absent.
const WOOTING_POSITIONS: &[(u8, u8, &str)] = &[
    // Row 1: Esc, digits, -, =, Backspace
    (1, 0, "Esc"), (1, 1, "1"), (1, 2, "2"), (1, 3, "3"), (1, 4, "4"),
    (1, 5, "5"), (1, 6, "6"), (1, 7, "7"), (1, 8, "8"), (1, 9, "9"),
    (1, 10, "0"), (1, 11, "-"), (1, 12, "="), (1, 13, "Backspace"),
    // Row 2: Tab, QWERTY row, brackets, backslash
    (2, 0, "Tab"), (2, 1, "Q"), (2, 2, "W"), (2, 3, "E"), (2, 4, "R"),
    (2, 5, "T"), (2, 6, "Y"), (2, 7, "U"), (2, 8, "I"), (2, 9, "O"),
    (2, 10, "P"), (2, 11, "["), (2, 12, "]"), (2, 13, "\\"),
    // Row 3: CapsLock, home row, ; and '
    (3, 0, "CapsLock"), (3, 1, "A"), (3, 2, "S"), (3, 3, "D"), (3, 4, "F"),
    (3, 5, "G"), (3, 6, "H"), (3, 7, "J"), (3, 8, "K"), (3, 9, "L"),
    (3, 10, ";"), (3, 11, "'"), (3, 13, "Enter"),
    // Row 4: LShift, bottom letters, punctuation, RShift
    (4, 0, "LShift"), (4, 2, "Z"), (4, 3, "X"), (4, 4, "C"), (4, 5, "V"),
    (4, 6, "B"), (4, 7, "N"), (4, 8, "M"), (4, 9, ","), (4, 10, "."),
    (4, 11, "/"), (4, 13, "RShift"),
    // Row 5: modifiers and Space
    (5, 0, "LCtrl"), (5, 1, "LMeta"), (5, 2, "LAlt"), (5, 6, "Space"),
    (5, 10, "RAlt"), (5, 11, "Application"), (5, 12, "RCtrl"),
];

pub fn wooting_positions() -> &'static [(u8, u8, &'static str)] {
    WOOTING_POSITIONS
}

/// Wooting matrix position for a key name, when the layout table has it.
///
/// Exporting anything position-based must go through this: our own matrix
/// index is `col * 6 + row`, which only happens to match the Wooting layout
/// for some keys (RShift is (4,12) here but (4,13) there).
pub fn wooting_position_for_name(name: &str) -> Option<(u8, u8)> {
    WOOTING_POSITIONS
        .iter()
        .find(|&&(_, _, n)| n == name)
        .map(|&(row, col, _)| (row, col))
}

fn wooting_position_name(row: u8, col: u8) -> Option<&'static str> {
    WOOTING_POSITIONS
        .iter()
        .find(|&&(r, c, _)| r == row && c == col)
        .map(|&(_, _, name)| name)
}

/// Reverse of [`our_key_name`]: the HID usage a matrix key name stands for.
/// Used when the device database has no factory keycode table.
fn usage_for_key_name(name: &str) -> Option<u8> {
    if name.is_empty() || name == "?" {
        return None;
    }
    (0u16..=255).find_map(|usage| {
        let candidate = our_key_name(usage as u8);
        (!candidate.is_empty() && candidate.eq_ignore_ascii_case(name))
            .then_some(usage as u8)
    })
}

/// HID usage name translated to this board's matrix naming.
fn our_key_name(usage: u8) -> &'static str {
    match crate::board::hid_usage_name(usage) {
        "Escape" => "Esc",
        "LGUI" => "LMeta",
        "RGUI" => "RMeta",
        "App" => "Application",
        other => other,
    }
}

/// Wooting stores keycodes as `{ "byte": N }` (sometimes a bare number).
fn keycode_usage(value: &Value) -> Option<u8> {
    let byte = value
        .get("byte")
        .and_then(Value::as_u64)
        .or_else(|| value.as_u64())?;
    usage_from_byte(u8::try_from(byte).ok()?)
}

/// A number, or an object that wraps one in `value`.
fn number_value(value: &Value) -> Option<f32> {
    value
        .as_f64()
        .or_else(|| value.get("value").and_then(Value::as_f64))
        .map(|v| v as f32)
}

struct Position {
    row: u8,
    col: u8,
}

fn position_of(index: &Value) -> Option<Position> {
    Some(Position {
        row: u8::try_from(index.get("rowNr")?.as_u64()?).ok()?,
        col: u8::try_from(index.get("colNr")?.as_u64()?).ok()?,
    })
}

fn position(entry: &Value) -> Option<Position> {
    position_of(entry.get("index")?)
}

pub fn build_plan(
    kb: &KeyboardInterface,
    doc: &Value,
    code: &str,
    max_travel: f32,
    precision: Precision,
) -> Result<ImportPlan, String> {
    let data = doc.get("data").unwrap_or(doc);
    // Position-based data uses the 60HE layout table, so it is only safe for
    // profiles from that model.
    let is_60he = data
        .get("target")
        .and_then(|t| t.get("device"))
        .and_then(Value::as_u64)
        == Some(9);
    // A profile may store no remap at all (older exports or a wiped layer).
    // That only costs us position identity on non-60HE models.
    let remap: &[Value] = data
        .get("remap")
        .and_then(|layers| layers.get(0))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Matrix position -> key name assigned there.
    let mut assigned: BTreeMap<(u8, u8), &'static str> = BTreeMap::new();
    for entry in remap {
        let Some(pos) = position(entry) else { continue };
        let byte = entry.get("value").and_then(Value::as_u64).unwrap_or(0) as u8;
        if let Some(usage) = usage_from_byte(byte) {
            let name = our_key_name(usage);
            if !name.is_empty() {
                assigned.insert((pos.row, pos.col), name);
            }
        }
    }
    let resolve = |pos: &Position| -> Option<u8> {
        assigned
            .get(&(pos.row, pos.col))
            .and_then(|name| kb.matrix_key_index(name))
            .or_else(|| {
                if is_60he {
                    wooting_position_name(pos.row, pos.col)
                        .and_then(|name| kb.matrix_key_index(name))
                } else {
                    None
                }
            })
    };
    // Physical identity is only known for the 60HE layout. For other models the
    // profile's own base-layer remap is the best identity available: it is exact
    // for unmodified keys and follows the assignment for the rest.
    let resolve_physical = |pos: &Position| -> Option<u8> {
        if is_60he {
            wooting_position_name(pos.row, pos.col).and_then(|name| kb.matrix_key_index(name))
        } else {
            resolve(pos)
        }
    };

    let analog = data.get("analog");
    let rapid_trigger_enabled = analog
        .and_then(|a| a.get("rapidTrigger"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let sensitivity = analog
        .and_then(|a| a.get("rapidTriggerSensitivity"))
        .and_then(Value::as_f64)
        .unwrap_or(0.15) as f32;
    let sensitivity = round2(sensitivity.clamp(0.05, 0.50));
    // Current per-key values: used to derive release and to avoid rewriting
    // keys that already match the profile.
    let current = kb.get_all_triggers().ok();
    let current_actuation = |index: u8| -> Option<f32> {
        current
            .as_ref()
            .and_then(|all| all.press_travel.get(index as usize))
            .map(|&raw| TravelDepth::from_raw(raw).to_mm(precision))
    };
    let mut keys: BTreeMap<u8, ImportKey> = BTreeMap::new();
    let mut skipped_positions = 0usize;
    let ensure = |keys: &mut BTreeMap<u8, ImportKey>, index: u8, kb: &KeyboardInterface| {
        keys.entry(index).or_insert_with(|| ImportKey {
            index,
            name: kb.matrix_key_name(index as usize).to_string(),
            actuation_mm: None,
            release_mm: None,
            rt_press_mm: None,
            rt_lift_mm: None,
            rapid_trigger: None,
        });
    };

    if let Some(list) = data.get("customActuations").and_then(Value::as_array) {
        for item in list {
            let Some(pos) = position(item) else { continue };
            let value = item.get("value").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            match resolve(&pos) {
                Some(index) => {
                    ensure(&mut keys, index, kb);
                    if let Some(key) = keys.get_mut(&index) {
                        key.actuation_mm = Some(round2(value.clamp(0.10, max_travel)));
                    }
                }
                None => skipped_positions += 1,
            }
        }
    }

    // Wooting stores one global actuation for every key without a custom
    // value; importing it keeps the rest of the board at the profile's feel.
    let mut global_actuation = None;
    if let Some(point) = analog.and_then(|a| a.get("actPoint")).and_then(Value::as_f64) {
        let target = round2((point as f32).clamp(0.10, max_travel));
        let mut added = 0usize;
        let names: Vec<&str> = if is_60he {
            WOOTING_POSITIONS.iter().map(|&(_, _, name)| name).collect()
        } else {
            // No layout table: the profile's remap names the keys it reports.
            assigned.values().copied().collect()
        };
        for name in names {
            let Some(index) = kb.matrix_key_index(name) else {
                continue;
            };
            if keys.contains_key(&index) {
                continue;
            }
            if current_actuation(index).is_some_and(|v| (v - target).abs() < 0.005) {
                continue;
            }
            ensure(&mut keys, index, kb);
            if let Some(key) = keys.get_mut(&index) {
                key.actuation_mm = Some(target);
                added += 1;
            }
        }
        if added > 0 {
            global_actuation = Some(target);
        }
    }

    let mut per_key_rt_seen = false;
    // Release is the RT hysteresis floor in this firmware: the band is
    // actuation - release. Wooting has no release field, so it is derived from
    // the imported actuation and the RT sensitivity instead of left at the
    // board default (which is above actuation and therefore ignored).
    if let Some(list) = analog
        .and_then(|a| a.get("perKeyRapidTrigger"))
        .and_then(Value::as_array)
    {
        for item in list {
            if !item.get("value").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            per_key_rt_seen = true;
            if !rapid_trigger_enabled {
                continue;
            }
            let Some(pos) = position(item) else { continue };
            match resolve(&pos) {
                Some(index) => {
                    ensure(&mut keys, index, kb);
                    let actuation = keys
                        .get(&index)
                        .and_then(|k| k.actuation_mm)
                        .or_else(|| current_actuation(index))
                        .unwrap_or(1.0);
                    if let Some(key) = keys.get_mut(&index) {
                        key.rapid_trigger = Some(true);
                        key.rt_press_mm = Some(sensitivity);
                        key.rt_lift_mm = Some(sensitivity);
                        key.release_mm = Some(rt_release(actuation, sensitivity));
                    }
                }
                None => skipped_positions += 1,
            }
        }
    }

    // Key remap: only entries that differ from this board's factory keycode,
    // so importing a profile does not rewrite keys it left alone.
    let mut remap_out = Vec::new();
    let mut remap_seen = std::collections::BTreeSet::new();
    let mut remap_unknown_default = 0usize;
    let remap_entries: &[Value] = if is_60he { remap } else { &[] };
    for entry in remap_entries {
        let Some(pos) = position(entry) else { continue };
        let Some(name) = wooting_position_name(pos.row, pos.col) else { continue };
        let Some(index) = kb.matrix_key_index(name) else { continue };
        let byte = entry.get("value").and_then(Value::as_u64).unwrap_or(0) as u8;
        let Some(usage) = usage_from_byte(byte) else { continue };
        let usage_name = our_key_name(usage);
        if usage_name.is_empty() {
            continue;
        }
        let factory = kb
            .matrix_default(index as usize)
            .or_else(|| usage_for_key_name(kb.matrix_key_name(index as usize)));
        if !remap_needed(factory, usage) {
            if factory.is_none() {
                remap_unknown_default += 1;
            }
            continue;
        }
        if remap_seen.insert(index) {
            remap_out.push(RemapEntry {
                index,
                name: kb.matrix_key_name(index as usize).to_string(),
                usage,
                usage_name: usage_name.to_string(),
            });
        }
    }

    // Mod-Tap, SOCD, DKS and Toggle keys from the AKC table (layer 0 only).
    let mut modtap_out = Vec::new();
    let mut snaptap_out = Vec::new();
    let mut dks_out = Vec::new();
    let mut toggle_out = Vec::new();
    let mut snaptap_seen = std::collections::BTreeSet::new();
    if let Some(list) = data.get("akc").and_then(Value::as_array) {
        for entry in list {
            if entry.get("layer").and_then(Value::as_u64).unwrap_or(0) != 0 {
                continue;
            }
            let Some(pos) = entry.get("keyIndex").and_then(position_of) else {
                continue;
            };
            let Some(index) = resolve_physical(&pos) else {
                continue;
            };
            if let Some(dks) = entry.get("dks") {
                // Wooting's AKC DKS has four actions at the four depth
                // stops, in the same order as our phase roles (press
                // shallow, press full, release full, release shallow).
                let names = ["action0", "action1", "action2", "action3"];
                let mut rows = Vec::with_capacity(4);
                for (phase, field) in names.iter().enumerate() {
                    let usage = dks.get(*field).and_then(keycode_usage).unwrap_or(0);
                    let mut actions = [0u8; 4];
                    if usage != 0 {
                        actions[phase] = 1; // single trigger at this stop
                    }
                    rows.push(DksRowImport {
                        usage,
                        usage_name: our_key_name(usage).to_string(),
                        actions,
                    });
                }
                if rows.iter().any(|row| row.usage != 0) {
                    dks_out.push(DksImportEntry {
                        index,
                        name: kb.matrix_key_name(index as usize).to_string(),
                        travel_mm: dks.get("secondaryActuation").and_then(number_value),
                        rows,
                    });
                }
                continue;
            }
            if let Some(modtap) = entry.get("modTap") {
                let tap = modtap
                    .get("tapKey")
                    .and_then(|v| v.get("byte"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u8;
                let hold = modtap
                    .get("holdKey")
                    .and_then(|v| v.get("byte"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u8;
                if let (Some(tap), Some(hold)) = (usage_from_byte(tap), usage_from_byte(hold)) {
                    modtap_out.push(ModTapEntry {
                        index,
                        name: kb.matrix_key_name(index as usize).to_string(),
                        tap,
                        tap_name: our_key_name(tap).to_string(),
                        hold,
                        hold_name: our_key_name(hold).to_string(),
                    });
                }
                continue;
            }
            if let Some(socd) = entry.get("socd") {
                let Some(other) = socd.get("secondaryKey").and_then(position_of) else {
                    continue;
                };
                let Some(partner) = resolve_physical(&other) else {
                    continue;
                };
                let pair = (index.min(partner), index.max(partner));
                if index != partner && snaptap_seen.insert(pair) {
                    snaptap_out.push(SnapTapEntry {
                        a: pair.0,
                        a_name: kb.matrix_key_name(pair.0 as usize).to_string(),
                        b: pair.1,
                        b_name: kb.matrix_key_name(pair.1 as usize).to_string(),
                    });
                }
                continue;
            }
            if let Some(toggle) = entry.get("toggleKey")
                && let Some(usage) = toggle.get("keybind").and_then(keycode_usage)
            {
                toggle_out.push(ToggleEntry {
                    index,
                    name: kb.matrix_key_name(index as usize).to_string(),
                    usage,
                    usage_name: our_key_name(usage).to_string(),
                });
            }
        }
    }


    let mut notes = Vec::new();
    // Wooting's Tachyon mode is their latency mode; our closest equivalent is
    // Turbo. Default to `dim`: it still freezes the LED work but keeps the
    // static lighting readable, unlike `on` (blackout).
    let turbo = analog
        .and_then(|a| a.get("tachyonMode"))
        .and_then(Value::as_bool)
        .filter(|&enabled| enabled)
        .map(|_| 2u8);
    if turbo.is_some() {
        notes.push("Tachyon mode is mapped to Turbo mode.".to_string());
    }
    if per_key_rt_seen && !rapid_trigger_enabled {
        notes.push(
            "Rapid Trigger is switched off in the source profile, so its per-key RT flags were not imported."
                .to_string(),
        );
    }
    if rapid_trigger_enabled {
        notes.push(format!(
            "Wooting has one RT sensitivity ({sensitivity:.2} mm); it is applied to both the press and lift thresholds, and release is derived as actuation minus that band."
        ));
    }
    if remap_unknown_default > 0 {
        notes.push(format!(
            "{remap_unknown_default} remap position(s) skipped: this board's factory keycode is unknown."
        ));
    }
    if let Some(point) = global_actuation {
        notes.push(format!(
            "Global Wooting actuation {point:.2} mm applied to keys without a custom value."
        ));
    }
    if !dks_out.is_empty() {
        notes.push(
            "DKS actions were converted from AKC: each action fires once at its depth stop. Verify the feel on hardware."
                .to_string(),
        );
    }
    if !toggle_out.is_empty() {
        notes.push(
            "Toggle keys are imported as Toggle Hold, with the source output written to the base layer."
                .to_string(),
        );
    }
    if remap.is_empty() {
        notes.push(
            "This profile stores no base-layer remap; key positions could only be identified on 60HE layouts."
                .to_string(),
        );
    }
    if !is_60he {
        notes.push(
            "This profile targets a different Wooting model: key remap was skipped, and other position-based data was matched through the profile's own remap table (exact for unmodified keys)."
                .to_string(),
        );
    }
    notes.push("RGB and gamepad settings are not imported.".to_string());

    if keys.is_empty() && remap_out.is_empty() && modtap_out.is_empty() && snaptap_out.is_empty()
        && dks_out.is_empty() && toggle_out.is_empty() && turbo.is_none()
    {
        return Err(
            "nothing to import: the profile has no actuation, Rapid Trigger or remap settings on keys this board has"
                .into(),
        );
    }

    Ok(ImportPlan {
        name: data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Wooting profile")
            .to_string(),
        code: code.to_string(),
        device: data
            .get("target")
            .and_then(|t| t.get("device"))
            .and_then(Value::as_u64),
        keys: keys.into_values().collect(),
        remap: remap_out,
        modtap: modtap_out,
        snaptap: snaptap_out,
        dks: dks_out,
        toggle: toggle_out,
        turbo,
        skipped_positions,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codes_and_links() {
        let code = "9f0c6ac2003016addba9aec43022d00f24a9";
        assert_eq!(parse_code(code).unwrap(), code);
        assert_eq!(
            parse_code(&format!("wootwoot://import-profile?code={code}")).unwrap(),
            code
        );
        assert_eq!(
            parse_code("https://wootabase.com/profile/9f0c6ac2003016addba9aec43022d00f24a9/")
                .unwrap(),
            code
        );
        assert!(parse_code("").is_err());
        assert!(parse_code("not a code!").is_err());
    }

    #[test]
    fn keycode_bytes_map_to_hid_usages() {
        assert_eq!(usage_from_byte(38), Some(41)); // Escape
        assert_eq!(usage_from_byte(41), Some(44)); // Space
        assert_eq!(usage_from_byte(99), Some(224)); // Left Ctrl
        assert_eq!(usage_from_byte(0), None);
    }

    #[test]
    fn parses_wooting_keycode_and_number_shapes() {
        assert_eq!(keycode_usage(&serde_json::json!({ "byte": 4 })), Some(7)); // D
        assert_eq!(keycode_usage(&serde_json::json!(4)), Some(7));
        assert_eq!(keycode_usage(&serde_json::json!({ "byte": 0 })), None);
        assert_eq!(number_value(&serde_json::json!(0.7)), Some(0.7));
        assert_eq!(number_value(&serde_json::json!({ "value": 1.2 })), Some(1.2));
        assert_eq!(number_value(&serde_json::json!(null)), None);
    }

    #[test]
    fn rt_release_stays_below_actuation() {
        assert_eq!(rt_release(1.0, 0.15), 0.85);
        assert_eq!(rt_release(0.2, 0.15), 0.1);
        assert_eq!(rt_release(3.0, 0.5), 2.5);
        // The shallowest actuation the importer allows must still leave a band.
        assert_eq!(rt_release(0.10, 0.15), 0.09);
        for act in [0.10, 0.11, 0.15, 0.2, 1.0, 3.0] {
            for sens in [0.05, 0.1, 0.15, 0.3, 0.5] {
                let rel = rt_release(act, sens);
                assert!(rel < act, "act {act} sens {sens} -> rel {rel}");
                assert!(rel >= 0.0, "act {act} sens {sens} -> rel {rel}");
            }
        }
    }

    #[test]
    fn remap_only_when_it_differs_and_is_known() {
        assert!(!remap_needed(Some(4), 4));
        assert!(remap_needed(Some(4), 5));
        assert!(!remap_needed(None, 5));
    }

    #[test]
    fn key_names_roundtrip_to_usages() {
        assert_eq!(usage_for_key_name("A"), Some(4));
        assert_eq!(usage_for_key_name("Esc"), Some(41));
        assert_eq!(usage_for_key_name("Space"), Some(44));
        assert_eq!(usage_for_key_name("LMeta"), Some(227));
        assert_eq!(usage_for_key_name(""), None);
    }

    #[test]
    fn wooting_position_lookup_uses_the_layout_table() {
        assert_eq!(wooting_position_for_name("A"), Some((3, 1)));
        // Our matrix puts these at (4,12)/(5,13); the Wooting layout does not.
        assert_eq!(wooting_position_for_name("RShift"), Some((4, 13)));
        assert_eq!(wooting_position_for_name("RCtrl"), Some((5, 12)));
        assert_eq!(wooting_position_for_name("Fn"), None);
    }

    #[test]
    fn keycode_byte_inverse_roundtrips() {
        for b in (1..=97).chain(99..=106).chain(std::iter::once(119)) {
            let usage = usage_from_byte(b).unwrap();
            assert_eq!(byte_from_usage(usage), Some(b), "byte {b}");
        }
        assert_eq!(byte_from_usage(0), None);
        assert_eq!(byte_from_usage(255), None);
    }

    #[test]
    fn export_builds_the_wooting_shape() {
        let keys = vec![
            ExportKey {
                row: 3, col: 1, usage: 4, hold_usage: 0,
                mode: ExportMode::Other, actuation_mm: 1.234,
                rapid_trigger: true, rt_lift_mm: 0.2,
            },
            ExportKey {
                row: 4, col: 3, usage: 7, hold_usage: 0,
                mode: ExportMode::Other, actuation_mm: 0.6,
                rapid_trigger: false, rt_lift_mm: 0.5,
            },
            ExportKey {
                row: 5, col: 5, usage: 5, hold_usage: 0xE1,
                mode: ExportMode::ModTap, actuation_mm: 1.0,
                rapid_trigger: false, rt_lift_mm: 0.2,
            },
            ExportKey {
                row: 5, col: 6, usage: 6, hold_usage: 0,
                mode: ExportMode::Toggle, actuation_mm: 0.8,
                rapid_trigger: false, rt_lift_mm: 0.2,
            },
        ];
        let doc = build_export("test", &keys, &[((3, 1), (3, 3))], Some(2));
        assert_eq!(doc["target"]["device"].as_u64(), Some(9));
        assert_eq!(doc["remap"][0].as_array().unwrap().len(), 4);
        assert_eq!(doc["remap"][0][0]["value"].as_u64(), Some(1)); // usage 4
        assert_eq!(doc["remap"][0][1]["value"].as_u64(), Some(4)); // usage 7
        // SOCD + Mod-Tap + Toggle entries.
        assert_eq!(doc["akc"].as_array().unwrap().len(), 3);
        assert_eq!(doc["akc"][1]["modTap"]["holdKey"]["byte"].as_u64(), Some(100));
        assert_eq!(doc["akc"][2]["toggleKey"]["keybind"]["byte"].as_u64(), Some(3));
        assert_eq!(doc["analog"]["rapidTrigger"], true);
        let sens = doc["analog"]["rapidTriggerSensitivity"].as_f64().unwrap();
        assert!((sens - 0.2).abs() < 1e-6, "{sens}");
        assert_eq!(doc["analog"]["perKeyRapidTrigger"].as_array().unwrap().len(), 1);
        assert_eq!(doc["analog"]["tachyonMode"], true);
        let act = doc["customActuations"][0]["value"].as_f64().unwrap();
        assert!((act - 1.23).abs() < 1e-6, "{act}");
        assert_eq!(
            doc["akc"][0]["socd"]["secondaryKey"]["colNr"].as_u64(),
            Some(3)
        );
    }
}
