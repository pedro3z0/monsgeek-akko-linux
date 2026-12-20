use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use monsgeek_transport::protocol::Profile;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::board::{
    self, BoardContext, apply_dks, apply_key_settings, apply_led_settings, apply_modtap,
    apply_options, apply_priority_preset, apply_rate, apply_side_led_settings, apply_sleep,
    commit_axis_types,
    copy_fn_view, copy_layer, export_wooting, fn_action_list, hid_usage_list, is_wired_only,
    keys_columns,
    pair_snaptap, parse_hex_bytes,
    parse_hex_rgb, parse_mode, plan_axis_types, poll_max_calibration, read_axis_table, read_dks,
    read_key_colors, read_layer, read_macro, read_macro_slots, read_modtap_times, read_side_led,
    read_snapshot, record_action, record_status, recorded_events,
    restore_layer_view, run_bench, run_rest_calibration, sample_depth_burst, to_hex,
    trace_depth_burst, update_key_colors, write_axis_table, write_layer_key, write_layer_raw,
    write_macro, write_macro_events, write_macro_slots, write_screen, write_screen_sysinfo,
    write_user_gif_frames,
};

const UI_HTML: &str = include_str!("ui.html");
const MAX_BODY_BYTES: usize = 512 * 1024;

/// The mic visualizer drives the on-device music renderer (LED modes 20/22).
/// An unknown effect list is permissive; a known list without a music mode is
/// not, matching the UI's audio-card gate.
fn music_viz_supported(effects: &[crate::board::LightEffectOption]) -> bool {
    effects.is_empty() || effects.iter().any(|e| e.mode == 20 || e.mode == 22)
}

#[derive(Deserialize)]
struct TurboReq {
    mode: u8,
}

#[derive(Deserialize)]
struct RtFlavourReq {
    /// 0 = bounded, 1 = continuous, 2 = relative.
    mode: u8,
}

#[derive(Deserialize)]
struct OptionsReq {
    anti_mistouch: Option<bool>,
    rt_stability: Option<u8>,
    wasd_swap: Option<bool>,
    os_mode: Option<u8>,
    fn_layer: Option<u8>,
}

#[derive(Deserialize)]
struct ProfileReq {
    profile: u8,
}

#[derive(Deserialize)]
struct SelectDeviceReq {
    path: String,
}

#[derive(Deserialize)]
struct RawLayerEntry {
    key: u8,
    raw: [u8; 4],
}

#[derive(Deserialize)]
struct LayerCopyReq {
    profile: u8,
    from: u8,
    to: u8,
    #[serde(default)]
    swap: bool,
}

#[derive(Deserialize)]
struct LayerCopyFnReq {
    profile: u8,
    from: u8,
    to: u8,
    #[serde(default)]
    swap: bool,
}

#[derive(Deserialize)]
struct RestoreLayerReq {
    profile: u8,
    layer: u8,
    fn_sys: Option<u8>,
    entries: Vec<RawLayerEntry>,
}

#[derive(Deserialize)]
struct KeyPeak {
    index: u8,
    value: u16,
}

#[derive(Deserialize)]
struct CalibrationPeaksReq {
    peaks: Vec<KeyPeak>,
}

#[derive(Deserialize)]
struct RateReq {
    hz: u16,
}

#[derive(Deserialize)]
struct SleepReq {
    idle_bt: Option<u16>,
    idle_24g: Option<u16>,
    deep_bt: Option<u16>,
    deep_24g: Option<u16>,
}

#[derive(Deserialize)]
struct DebounceReq {
    ms: u8,
}

#[derive(Deserialize)]
struct MagnetismModeReq {
    mode: u8,
}

#[derive(Deserialize)]
struct AutoOsReq {
    enabled: bool,
}

#[derive(Deserialize)]
struct AxisTableReq {
    values: Vec<u8>,
}

#[derive(Deserialize)]
struct MacroSlotEntryReq {
    slot: u8,
    data_hex: String,
}

#[derive(Deserialize)]
struct MacroSlotsReq {
    macros: Vec<MacroSlotEntryReq>,
}

#[derive(Deserialize)]
struct RecordReq {
    /// "start", "stop" or "clear".
    action: String,
}

#[derive(Deserialize)]
struct ScreenReq {
    frame: u8,
    frame_num: u8,
    frame_delay: u8,
    /// Raw frame bytes, hex encoded (the payload can be ~100 KB).
    data_hex: String,
}

#[derive(Deserialize)]
struct UserGifReq {
    /// One `{ matrixIndex: "#rrggbb" }` map per animation frame.
    frames: Vec<BTreeMap<u8, String>>,
    frame_delay: Option<u8>,
}

#[derive(Deserialize)]
struct ScreenClockReq {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

#[derive(Deserialize)]
struct ScreenLanguageReq {
    enabled: bool,
}

#[derive(Deserialize)]
struct ScreenSysInfoReq {
    #[serde(default)]
    disk_available_gb: u16,
    #[serde(default)]
    disk_total_gb: u16,
    #[serde(default)]
    mem_used_gb: u16,
    #[serde(default)]
    mem_total_gb: u16,
    #[serde(default)]
    cpu_usage: u8,
    #[serde(default)]
    cpu_temp: u8,
    #[serde(default)]
    net_up_gb: u16,
    #[serde(default)]
    net_down_gb: u16,
}

#[derive(Deserialize)]
struct MacroEventReq {
    keycode: u8,
    is_down: bool,
    delay_ms: u16,
}

#[derive(Deserialize)]
struct MacroReq {
    key: u8,
    /// Text form. Ignored when `events` is supplied.
    #[serde(default)]
    text: String,
    delay_ms: Option<u16>,
    repeat: Option<u16>,
    slot: Option<u8>,
    /// Playback kind: 0 repeat by count, 1 toggle, 2 hold to repeat.
    kind: Option<u8>,
    /// Explicit frame list from the frame editor.
    events: Option<Vec<MacroEventReq>>,
}

#[derive(Deserialize)]
struct WootingImportReq {
    code: String,
}

#[derive(Deserialize)]
struct DksRowReq {
    usage: u8,
    actions: [u8; 4],
}

#[derive(Deserialize)]
struct DksReq {
    key: u8,
    travel_mm: f32,
    rt: Option<bool>,
    rows: Vec<DksRowReq>,
}

#[derive(Deserialize)]
struct ModTapReq {
    key: u8,
    ms: Option<u16>,
    tap: Option<u8>,
    hold: Option<u8>,
}

#[derive(Deserialize)]
struct KeyReq {
    keys: Vec<u8>,
    actuation_mm: Option<f32>,
    release_mm: Option<f32>,
    rt_press_mm: Option<f32>,
    rt_lift_mm: Option<f32>,
    bottom_deadzone_mm: Option<f32>,
    top_deadzone_mm: Option<f32>,
    mode: Option<String>,
    rt: Option<bool>,
    /// Global switch-type index (Axis Type).
    axis_type: Option<u8>,
}

#[derive(Deserialize)]
struct SnapTapReq {
    action: String,
    a: u8,
    b: Option<u8>,
}

#[derive(Deserialize)]
struct BenchReq {
    duration_ms: Option<u64>,
    /// Optional HCLK override in MHz for the cycle-to-time conversion.
    clock_mhz: Option<f64>,
}

#[derive(Deserialize)]
struct PriorityReq {
    preset: Option<String>,
    keys: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct LedReq {
    mode: Option<u8>,
    brightness: Option<u8>,
    speed: Option<u8>,
    rainbow: Option<bool>,
    hex_color: Option<String>,
    /// Effect-specific option index (wave direction, music style, ...).
    option: Option<u8>,
}

#[derive(Deserialize)]
struct LedPowerReq {
    on: bool,
}

#[derive(Deserialize)]
struct AudioVizReq {
    /// 16 band levels, 0-6.
    levels: Vec<u8>,
}

#[derive(Deserialize)]
struct MusicModeReq {
    mode: u8,
    style: u8,
    brightness: Option<u8>,
    hex_color: Option<String>,
}

#[derive(Deserialize)]
struct SideLedReq {
    mode: Option<u8>,
    brightness: Option<u8>,
    speed: Option<u8>,
    hex_color: Option<String>,
    /// Effect option (high nibble of the side option byte).
    option: Option<u8>,
    /// Dazzle/rainbow (low nibble).
    rainbow: Option<bool>,
}

#[derive(Deserialize)]
struct RgbEntry {
    key: u8,
    hex: String,
}

#[derive(Deserialize)]
struct RgbReq {
    colors: Vec<RgbEntry>,
    brightness: Option<u8>,
    slot: Option<u8>,
    speed: Option<u8>,
}

#[derive(Deserialize)]
struct LayerWriteReq {
    profile: u8,
    key: u8,
    /// Single HID usage (shorthand for `[0, 0, usage, 0]`).
    usage: Option<u8>,
    /// Full 4-byte config, e.g. a `SPECIAL_FN` action `[10, sub, b2, b3]`.
    raw: Option<[u8; 4]>,
    layer: Option<u8>,
    fn_sys: Option<u8>,
}

/// Shared web state: the lazily connected board and the interface the user
/// selected (an explicit path survives reconnects).
#[derive(Default)]
struct WebInner {
    board: Option<BoardContext>,
    target: Option<String>,
}

struct WebState {
    inner: Mutex<WebInner>,
}

impl WebState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(WebInner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WebInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn clear_board(&self) {
        self.lock().board = None;
    }

    fn set_target(&self, path: String) {
        let mut guard = self.lock();
        guard.target = Some(path);
        guard.board = None;
    }

    fn target(&self) -> Option<String> {
        self.lock().target.clone()
    }
}

pub fn serve(port: u16, open_browser: bool) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let local_port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{local_port}/");
    println!("monsgeek-web listening on {url}");
    if open_browser {
        launch_browser(&url);
    }

    let state = Arc::new(WebState::new());
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let state = Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &state);
        });
    }
    Ok(())
}

fn launch_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();

    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();

    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
}

struct ParsedRequest {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
    host: String,
    origin: Option<String>,
}

/// Hostname part of a `Host`/`Origin` authority (`localhost:19309` -> `localhost`).
fn host_name(value: &str) -> &str {
    let v = value.trim();
    if let Some(rest) = v.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    v.rsplit_once(':').map(|(h, _)| h).unwrap_or(v)
}

/// Only loopback names are served. An absent Host (HTTP/1.0, local tools) is
/// allowed; a browser always sends one, so DNS rebinding cannot pass.
fn host_allowed(value: &str) -> bool {
    let h = host_name(value);
    h.is_empty() || matches!(h, "127.0.0.1" | "localhost" | "::1")
}

/// Cross-site POSTs carry the attacker's Origin; same-origin UI and CLI
/// requests are loopback or have no Origin at all. `Origin: null` is rejected.
fn origin_allowed(origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(o) => {
            let authority = o.split_once("://").map(|(_, r)| r).unwrap_or(o);
            host_allowed(authority)
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> std::io::Result<ParsedRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "empty request",
        ));
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_target.to_string(), String::new()),
    };

    let mut content_length = 0usize;
    let mut host = String::new();
    let mut origin = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length")
                && let Ok(n) = val.trim().parse::<usize>()
            {
                content_length = n.min(MAX_BODY_BYTES);
            } else if name.eq_ignore_ascii_case("host") {
                host = val.trim().to_string();
            } else if name.eq_ignore_ascii_case("origin") {
                origin = Some(val.trim().to_string());
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    Ok(ParsedRequest {
        method,
        path,
        query,
        body,
        host,
        origin,
    })
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn write_json(stream: &mut TcpStream, status: &str, val: Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&val).unwrap_or_else(|_| b"{}".to_vec());
    write_response(stream, status, "application/json; charset=utf-8", &bytes)
}

/// Log every write that ends up in the keyboard's own storage.
///
/// Some settings (Priority Scan, Turbo, RT flavour, per-key triggers) survive a
/// replug, so when one shows up unexpectedly the only way to answer "what set
/// this?" is a write log with the exact payload. Reads never call this.
fn audit(line: impl AsRef<str>) {
    eprintln!("[write] {}", line.as_ref());
}

/// Errors that mean the HID handle is gone (replug, sleep, disconnect) rather
/// than a rejected request.
fn is_transport_failure(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    e.contains("transport")
        || e.contains("not found")
        || e.contains("disconnected")
        || e.contains("offline")
        || e.contains("hid error")
}

fn with_board<T>(
    state: &Arc<WebState>,
    f: impl Fn(&mut BoardContext) -> Result<T, String>,
) -> Result<T, String> {
    // Recover from a poisoned lock instead of failing every later request.
    let mut guard = state.lock();
    if guard.board.is_none() {
        let target = guard.target.clone();
        guard.board = Some(
            board::connect_board_at(target.as_deref()).map_err(|e| e.to_string())?,
        );
    }
    let result = {
        let ctx = guard.board.as_mut().ok_or("no connected board")?;
        f(ctx)
    };
    // Drop a broken handle for the next request, but never replay the failed
    // operation: a write may have partially landed, and re-running it would
    // duplicate it (or abort a calibration mid-sweep).
    if let Err(ref e) = result
        && is_transport_failure(e)
    {
        guard.board = None;
    }
    result
}

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    serde_json::from_slice(body).map_err(|e| format!("invalid JSON body: {e}"))
}

fn query_u64(query: &str, key: &str, default: u64) -> u64 {
    query_opt_u64(query, key).unwrap_or(default)
}

fn query_opt_u64(query: &str, key: &str) -> Option<u64> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v.parse::<u64>().ok())
}

fn handle_connection(mut stream: TcpStream, state: &Arc<WebState>) -> std::io::Result<()> {
    let req = read_http_request(&mut stream)?;
    // Reject cross-origin/rebound requests before they can touch the board.
    if !host_allowed(&req.host) || !origin_allowed(req.origin.as_deref()) {
        return write_json(
            &mut stream,
            "403 Forbidden",
            json!({ "error": "loopback host/origin required" }),
        );
    }
    if req.method == "GET" && (req.path == "/" || req.path == "/index.html") {
        return write_response(&mut stream, "200 OK", "text/html; charset=utf-8", UI_HTML.as_bytes());
    }

    let res: Result<Value, String> = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/devices") => {
            let target = state.target();
            board::list_boards(target.as_deref()).map(|devices| {
                json!({ "ok": true, "target": target, "devices": devices })
            })
        }
        ("POST", "/api/select-device") => parse_json::<SelectDeviceReq>(&req.body).map(|r| {
            state.set_target(r.path.clone());
            json!({ "ok": true, "path": r.path })
        }),
        ("GET", "/api/status") => with_board(state, |ctx| {
            read_snapshot(ctx)
                .map_err(|e| e.to_string())
                .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
        }),
        ("POST", "/api/reconnect") => {
            state.clear_board();
            with_board(state, |ctx| {
                read_snapshot(ctx)
                    .map(|s| serde_json::to_value(s).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            })
        }
        ("POST", "/api/turbo") => parse_json::<TurboReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                // Mirror the UI gate: Turbo is a MONSMOD extension.
                if !ctx.patch.as_ref().is_some_and(|p| p.has_turbo()) {
                    return Err("Turbo mode needs the MONSMOD patch on this firmware".to_string());
                }
                ctx.kb
                    .set_turbo_mode(r.mode.min(2))
                    .map_err(|e| e.to_string())?;
                ctx.invalidate_scalars();
                Ok(())
            })?;
            Ok(json!({ "ok": true, "mode": r.mode.min(2) }))
        }),
        ("POST", "/api/led") => parse_json::<LedReq>(&req.body).and_then(|r| {
            let rgb = r.hex_color.as_deref().map(parse_hex_rgb).transpose()?;
            let (led, turbo_disabled) = with_board(state, |ctx| {
                // Turbo freezes or blanks the LED buffer, so an RGB change made
                // while it is on is invisible. Apply the change first, then turn
                // it off (never the other way around: a failed write would
                // otherwise leave Turbo silently disabled).
                let turbo_disabled = ctx.kb.get_turbo_mode().unwrap_or(0) != 0;
                let led = apply_led_settings(
                    ctx,
                    r.mode,
                    r.brightness,
                    r.speed,
                    r.rainbow,
                    rgb,
                    r.option,
                )?;
                if turbo_disabled {
                    ctx.kb.set_turbo_mode(0).map_err(|e| e.to_string())?;
                }
                Ok((led, turbo_disabled))
            })?;
            Ok(json!({ "ok": true, "led": led, "turbo_disabled": turbo_disabled }))
        }),
        ("GET", "/api/battery") => with_board(state, |ctx| {
            ctx.kb.get_battery().map_err(|e| e.to_string())
        })
        .map(|b| {
            json!({
                "ok": true,
                "level": b.level,
                "online": b.online,
                "charging": b.charging,
                "idle": b.idle,
            })
        }),
        ("POST", "/api/music-mode") => parse_json::<MusicModeReq>(&req.body).and_then(|r| {
            let color = r.hex_color.as_deref().map(parse_hex_rgb).transpose()?;
            with_board(state, |ctx| {
                if !music_viz_supported(&ctx.light_effects) {
                    return Err("this model has no music-reactive lighting effect".to_string());
                }
                ctx.kb
                    .set_music_viz_mode(r.mode, r.style, r.brightness.unwrap_or(4), color)
                    .map_err(|e| e.to_string())
            })?;
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/audio-viz") => parse_json::<AudioVizReq>(&req.body).and_then(|r| {
            let levels: [u8; 16] = r
                .levels
                .as_slice()
                .try_into()
                .map_err(|_| "levels must be exactly 16 bands".to_string())?;
            with_board(state, |ctx| {
                if !music_viz_supported(&ctx.light_effects) {
                    return Err("this model has no music-reactive lighting effect".to_string());
                }
                ctx.kb
                    .set_audio_viz_levels(&levels)
                    .map_err(|e| e.to_string())
            })?;
            Ok(json!({ "ok": true }))
        }),
        ("GET", "/api/led-power") => with_board(state, |ctx| {
            ctx.kb.get_led_on().map_err(|e| e.to_string())
        })
        .map(|on| json!({ "ok": true, "on": on })),
        ("POST", "/api/led-power") => parse_json::<LedPowerReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| ctx.kb.set_led_on(r.on).map_err(|e| e.to_string()))?;
            audit(format!("led-power on={}", r.on));
            Ok(json!({ "ok": true, "on": r.on }))
        }),
        ("GET", "/api/sideled") => with_board(state, |ctx| read_side_led(ctx))
            .map(|led| json!({ "ok": true, "led": led })),
        ("POST", "/api/sideled") => parse_json::<SideLedReq>(&req.body).and_then(|r| {
            let rgb = r.hex_color.as_deref().map(parse_hex_rgb).transpose()?;
            with_board(state, |ctx| {
                if !ctx.has_side_light {
                    return Err("this model has no side-light strip".to_string());
                }
                apply_side_led_settings(
                    ctx,
                    r.mode,
                    r.brightness,
                    r.speed,
                    rgb,
                    r.option,
                    r.rainbow,
                )
            })
            .map(|led| json!({ "ok": true, "led": led }))
        }),
        ("POST", "/api/usergif") => parse_json::<UserGifReq>(&req.body).and_then(|r| {
            let frame_count = r.frames.len();
            let delay = r.frame_delay.unwrap_or(10);
            let pages = with_board(state, |ctx| {
                write_user_gif_frames(ctx, &r.frames, delay)
            })?;
            audit(format!(
                "usergif frames={frame_count} delay={delay} pages={pages}"
            ));
            Ok(json!({ "ok": true, "frames": frame_count, "pages": pages }))
        }),
        ("GET", "/api/rgb") => with_board(state, |ctx| {
            read_key_colors(ctx, 0).map(|colors| {
                colors
                    .iter()
                    .map(|(r, g, b)| format!("#{r:02x}{g:02x}{b:02x}"))
                    .collect::<Vec<_>>()
            })
        })
        .map(|colors| json!({ "ok": true, "colors": colors })),
        ("POST", "/api/rgb") => parse_json::<RgbReq>(&req.body).and_then(|r| {
            let mut updates = Vec::with_capacity(r.colors.len());
            for entry in &r.colors {
                updates.push((entry.key, parse_hex_rgb(&entry.hex)?));
            }
            let (updated, turbo_disabled) = with_board(state, |ctx| {
                let turbo_disabled = ctx.kb.get_turbo_mode().unwrap_or(0) != 0;
                let updated = update_key_colors(
                    ctx,
                    &updates,
                    r.brightness,
                    r.slot.unwrap_or(0).min(4),
                    r.speed,
                )?;
                if turbo_disabled {
                    ctx.kb.set_turbo_mode(0).map_err(|e| e.to_string())?;
                }
                Ok((updated, turbo_disabled))
            })?;
            audit(format!(
                "rgb keys={} updated={updated} turbo_disabled={turbo_disabled}",
                updates.len()
            ));
            Ok(json!({ "ok": true, "updated": updated, "turbo_disabled": turbo_disabled }))
        }),
        ("GET", "/api/screen") => with_board(state, |ctx| {
            // The vendor's GET image command is only a prepare handshake, so
            // there are no pixels to read back. OLED firmware version is the
            // useful identity the screen can return.
            let oled_version = ctx.kb.get_oled_version().ok();
            Ok(json!({
                "ok": true,
                "screen": ctx.screen.clone(),
                "oled_version": oled_version,
            }))
        }),
        ("POST", "/api/screen") => parse_json::<ScreenReq>(&req.body).and_then(|r| {
            let data = parse_hex_bytes(&r.data_hex)?;
            let pages = with_board(state, |ctx| {
                write_screen(ctx, &data, r.frame, r.frame_num, r.frame_delay)
            })?;
            audit(format!(
                "screen frame={} frames={} delay={} bytes={} pages={pages}",
                r.frame, r.frame_num, r.frame_delay, data.len()
            ));
            Ok(json!({ "ok": true, "pages": pages, "bytes": data.len() }))
        }),
        ("POST", "/api/screen/clock") => parse_json::<ScreenClockReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                if !ctx.screen.as_ref().is_some_and(|s| s.can_set_clock) {
                    return Err("this model's screen cannot set the clock".to_string());
                }
                ctx.kb
                    .set_oled_clock(r.year, r.month, r.day, r.hour, r.minute, r.second)
                    .map_err(|e| e.to_string())
            })?;
            audit(format!(
                "screen clock {}-{:02}-{:02} {:02}:{:02}:{:02}",
                r.year, r.month, r.day, r.hour, r.minute, r.second
            ));
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/screen/language") => {
            parse_json::<ScreenLanguageReq>(&req.body).and_then(|r| {
                with_board(state, |ctx| {
                    if !ctx.screen.as_ref().is_some_and(|s| s.can_switch_language) {
                        return Err("this model's screen cannot switch language".to_string());
                    }
                    ctx.kb.set_oled_language(r.enabled).map_err(|e| e.to_string())
                })?;
                audit(format!("screen language enabled={}", r.enabled));
                Ok(json!({ "ok": true, "enabled": r.enabled }))
            })
        }
        ("POST", "/api/screen/sysinfo") => parse_json::<ScreenSysInfoReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                if !ctx.screen.as_ref().is_some_and(|s| s.can_sync_system_info) {
                    return Err("this model's screen cannot display system info".to_string());
                }
                write_screen_sysinfo(
                    ctx,
                    r.disk_available_gb,
                    r.disk_total_gb,
                    r.mem_used_gb,
                    r.mem_total_gb,
                    r.cpu_usage,
                    r.cpu_temp,
                    r.net_up_gb,
                    r.net_down_gb,
                )
            })?;
            audit("screen sysinfo written");
            Ok(json!({ "ok": true }))
        }),
        ("GET", "/api/hid-usages") => Ok(json!({
            "ok": true,
            "usages": hid_usage_list()
                .into_iter()
                .map(|(code, name)| json!({ "code": code, "name": name }))
                .collect::<Vec<_>>(),
        })),
        ("GET", "/api/layers") => (|| -> Result<Value, String> {
            // `as u8` wrapped (profile=256 became 0) and silently targeted the
            // wrong profile/layer; the same held for `fn` (256 became Windows).
            let profile = u8::try_from(query_u64(&req.query, "profile", 0))
                .map_err(|_| "profile out of range".to_string())?;
            let layer = u8::try_from(query_u64(&req.query, "layer", 0))
                .map_err(|_| "layer out of range".to_string())?;
            let fn_sys = match query_opt_u64(&req.query, "fn") {
                Some(v) => Some(u8::try_from(v).map_err(|_| "fn out of range".to_string())?),
                None => None,
            };
            let keys = with_board(state, |ctx| read_layer(ctx, profile, layer, fn_sys))?;
            Ok(json!({
                "ok": true,
                "profile": profile,
                "layer": layer,
                "fn_sys": fn_sys,
                "keys": keys,
                "fn_actions": fn_action_list(),
            }))
        })(),
        ("POST", "/api/layers") => parse_json::<LayerWriteReq>(&req.body).and_then(|r| {
            audit(format!(
                "layers profile={} layer={:?} fn={:?} key={} usage={:?} raw={:?}",
                r.profile, r.layer, r.fn_sys, r.key, r.usage, r.raw
            ));
            let layer = r.layer.unwrap_or(0);
            let entry = match (r.raw, r.usage) {
                (Some(raw), _) => with_board(state, |ctx| {
                    write_layer_raw(ctx, r.profile, layer, r.fn_sys, r.key, raw)
                })?,
                (None, Some(usage)) => with_board(state, |ctx| {
                    write_layer_key(ctx, r.profile, layer, r.fn_sys, r.key, usage)
                })?,
                (None, None) => return Err("usage or raw is required".to_string()),
            };
            Ok(json!({ "ok": true, "key": entry }))
        }),
        ("POST", "/api/layers/copy") => parse_json::<LayerCopyReq>(&req.body).and_then(|r| {
            let n = with_board(state, |ctx| {
                copy_layer(ctx, r.profile, r.from, r.to, r.swap)
            })?;
            audit(format!(
                "layers-copy profile={} from={} to={} swap={} entries={n}",
                r.profile, r.from, r.to, r.swap
            ));
            Ok(json!({ "ok": true, "entries": n }))
        }),
        ("POST", "/api/layers/copy-fn") => parse_json::<LayerCopyFnReq>(&req.body).and_then(|r| {
            let n = with_board(state, |ctx| {
                copy_fn_view(ctx, r.profile, r.from, r.to, r.swap)
            })?;
            audit(format!(
                "layers-copy-fn profile={} from={} to={} swap={} entries={n}",
                r.profile, r.from, r.to, r.swap
            ));
            Ok(json!({ "ok": true, "entries": n }))
        }),
        ("POST", "/api/layers/restore") => parse_json::<RestoreLayerReq>(&req.body).and_then(|r| {
            audit(format!(
                "layers-restore profile={} layer={} fn={:?} entries={}",
                r.profile,
                r.layer,
                r.fn_sys,
                r.entries.len()
            ));
            let entries: Vec<(u8, [u8; 4])> =
                r.entries.into_iter().map(|e| (e.key, e.raw)).collect();
            let keys = with_board(state, |ctx| {
                restore_layer_view(ctx, r.profile, r.layer, r.fn_sys, &entries)
            })?;
            Ok(json!({ "ok": true, "keys": keys }))
        }),
        ("POST", "/api/rt-flavour") => parse_json::<RtFlavourReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                // Same condition the status snapshot uses to expose the selector.
                let has_std_rt = ctx.patch.as_ref().is_some_and(|p| p.capabilities & (1 << 7) != 0);
                if !has_std_rt && ctx.version_raw < 0x0400 {
                    return Err("RT flavour needs the MONSMOD patch on this firmware".to_string());
                }
                ctx.kb
                    .set_rt_flavour(r.mode)
                    .map_err(|e| e.to_string())?;
                ctx.invalidate_scalars();
                Ok(())
            })?;
            Ok(json!({ "ok": true, "mode": r.mode }))
        }),
        ("POST", "/api/reset") => {
            let result = with_board(state, |ctx| {
                // Return the patch-side settings to stock first: the vendor
                // factory reset does not touch our NVS log or the gamepad
                // runtime.
                let _ = crate::gamepad::apply(
                    crate::gamepad::GamepadSettings::default(),
                    ctx.kb.clone(),
                    ctx.precision,
                );
                let _ = ctx.kb.set_turbo_mode(0);
                let _ = ctx.kb.set_rt_flavour(0);
                let _ = ctx.kb.set_priority_mask(0, 0);
                ctx.invalidate_scalars();
                // 0x01 reboots the device while the report is in flight, so a
                // transport error here usually means it worked. Treat it as
                // success and let the next request's reconnect decide.
                let _ = ctx.kb.reset();
                Ok(json!({ "ok": true }))
            });
            if result.is_ok() {
                // Drop the cached handle: the board just re-enumerated.
                state.clear_board();
            }
            result
        }
        ("GET", "/api/gamepad") => Ok(json!({
            "ok": true,
            "running": crate::gamepad::is_running(),
            "per_key_max": crate::gamepad::has_per_key_max(),
            "settings": crate::gamepad::get_settings(),
        })),
        ("POST", "/api/gamepad/calibration") => {
            parse_json::<CalibrationPeaksReq>(&req.body).and_then(|r| {
                let peaks: Vec<(u8, u16)> =
                    r.peaks.into_iter().map(|p| (p.index, p.value)).collect();
                crate::gamepad::set_per_key_max(&peaks)?;
                Ok(json!({ "ok": true, "per_key_max": crate::gamepad::has_per_key_max() }))
            })
        }
        ("POST", "/api/gamepad") => {
            parse_json::<crate::gamepad::GamepadSettings>(&req.body).and_then(|settings| {
                // Drop the board request lock before the mapper thread starts
                // using the same transport.
                let (kb, precision) =
                    with_board(state, |ctx| Ok((ctx.kb.clone(), ctx.precision)))?;
                crate::gamepad::apply(settings, kb, precision)?;
                Ok(json!({ "ok": true, "running": crate::gamepad::is_running() }))
            })
        }
        ("POST", "/api/priority-scan") => parse_json::<PriorityReq>(&req.body).and_then(|r| {
            let preset = r.preset.as_deref().unwrap_or_else(|| {
                if r.keys.is_some() { "custom" } else { "off" }
            });
            let (mode, mask, keys) = with_board(state, |ctx| {
                // Mirror the UI gate: priority scan is a MONSMOD extension.
                if !ctx.patch.as_ref().is_some_and(|p| p.has_priority_scan()) {
                    return Err("Priority Scan needs the MONSMOD patch on this firmware".to_string());
                }
                apply_priority_preset(ctx, preset, r.keys.as_deref())
            })?;
            audit(format!(
                "priority-scan preset={preset} mode={mode} keys={keys:?} mask=0x{mask:016x}"
            ));
            Ok(json!({
                "ok": true,
                "mode": mode,
                "mask_hex": format!("0x{mask:016x}"),
                "keys": keys,
                "cols": keys_columns(&keys),
            }))
        }),
        ("POST", "/api/options") => parse_json::<OptionsReq>(&req.body).and_then(|r| {
            let opts = with_board(state, |ctx| {
                apply_options(
                    ctx,
                    r.anti_mistouch,
                    r.rt_stability,
                    r.wasd_swap,
                    r.os_mode,
                    r.fn_layer,
                )
            })?;
            Ok(json!({
                "ok": true,
                "anti_mistouch": opts.anti_mistouch,
                "rt_stability": opts.rt_stability,
                "wasd_swap": opts.wasd_swap,
                "os_mode": opts.os_mode,
                "fn_layer": opts.fn_layer,
            }))
        }),
        ("GET", "/api/auto-os") => with_board(state, |ctx| {
            ctx.kb.get_auto_os().map_err(|e| e.to_string())
        })
        .map(|enabled| json!({ "ok": true, "enabled": enabled })),
        ("POST", "/api/auto-os") => parse_json::<AutoOsReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                ctx.kb.set_auto_os(r.enabled).map_err(|e| e.to_string())
            })?;
            audit(format!("auto-os enabled={}", r.enabled));
            Ok(json!({ "ok": true, "enabled": r.enabled }))
        }),
        ("GET", "/api/magnetism-mode") => with_board(state, |ctx| {
            let mode = ctx.kb.get_magnetism_mode().map_err(|e| e.to_string())?;
            Ok((mode, ctx.magnetic_mode_readback))
        })
        .map(|(mode, readback)| {
            json!({
                "ok": true,
                "mode": mode.to_u8(),
                "label": mode.label(),
                "readback": readback,
            })
        }),
        ("POST", "/api/magnetism-mode") => {
            parse_json::<MagnetismModeReq>(&req.body).and_then(|r| {
                let mode = monsgeek_keyboard::MagnetismMode::from_u8(r.mode)
                    .ok_or_else(|| "magnetic mode must be 0-3".to_string())?;
                with_board(state, |ctx| {
                    ctx.kb.set_magnetism_mode(mode).map_err(|e| e.to_string())
                })?;
                audit(format!("magnetism-mode {} ({})", mode.to_u8(), mode.label()));
                Ok(json!({ "ok": true, "mode": mode.to_u8(), "label": mode.label() }))
            })
        }
        ("GET", "/api/record") => with_board(state, |ctx| record_status(ctx)).map(|(active, count)| {
            json!({ "ok": true, "active": active, "count": count })
        }),
        ("POST", "/api/record") => parse_json::<RecordReq>(&req.body).and_then(|r| {
            let action = match r.action.as_str() {
                "start" => 0u8,
                "stop" => 1u8,
                "clear" => 2u8,
                other => return Err(format!("unknown record action '{other}'")),
            };
            let (active, count) = with_board(state, |ctx| record_action(ctx, action))?;
            Ok(json!({ "ok": true, "active": active, "count": count }))
        }),
        ("GET", "/api/record/events") => with_board(state, |ctx| recorded_events(ctx))
            .map(|events| json!({ "ok": true, "events": events })),
        ("GET", "/api/axis-types") => with_board(state, |ctx| read_axis_table(ctx)).map(|values| {
            json!({ "ok": true, "values": values, "values_hex": to_hex(&values) })
        }),
        ("POST", "/api/axis-types") => parse_json::<AxisTableReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| write_axis_table(ctx, &r.values))?;
            audit(format!("axis-types entries={}", r.values.len()));
            Ok(json!({ "ok": true }))
        }),
        ("GET", "/api/macros") => {
            let stride = req
                .query
                .split('&')
                .any(|p| p.eq_ignore_ascii_case("stride=half"));
            with_board(state, |ctx| read_macro_slots(ctx, stride)).map(|dump| {
                json!({
                    "ok": true,
                    "stride_workaround": stride,
                    "macros": dump.macros.into_iter()
                        .map(|(slot, data_hex)| json!({ "slot": slot, "data_hex": data_hex }))
                        .collect::<Vec<_>>(),
                    "unreadable": dump.unreadable,
                })
            })
        }
        ("POST", "/api/macros") => parse_json::<MacroSlotsReq>(&req.body).and_then(|r| {
            let mut entries = Vec::with_capacity(r.macros.len());
            for m in r.macros {
                entries.push((m.slot, parse_hex_bytes(&m.data_hex)?));
            }
            with_board(state, |ctx| write_macro_slots(ctx, &entries))?;
            audit(format!("macros slots={}", entries.len()));
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/profile") => parse_json::<ProfileReq>(&req.body).and_then(|r| {
            let prof = Profile::try_from(r.profile)?;
            with_board(state, |ctx| {
                ctx.kb.set_profile(prof).map_err(|e| e.to_string())?;
                ctx.kb.set_active_profile(prof);
                Ok(())
            })?;
            Ok(json!({ "ok": true, "profile": prof.get() }))
        }),
        ("POST", "/api/rate") => parse_json::<RateReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| apply_rate(ctx, r.hz))?;
            Ok(json!({ "ok": true, "hz": r.hz }))
        }),
        ("GET", "/api/sleep") => with_board(state, |ctx| {
            ctx.kb.get_sleep_time().map_err(|e| e.to_string())
        })
        .map(|s| {
            json!({
                "ok": true,
                "idle_bt": s.idle_bt,
                "idle_24g": s.idle_24g,
                "deep_bt": s.deep_bt,
                "deep_24g": s.deep_24g,
            })
        }),
        ("POST", "/api/sleep") => parse_json::<SleepReq>(&req.body).and_then(|r| {
            let s = with_board(state, |ctx| {
                // Mirror the UI: a wired-only model has no wireless sleep
                // timers, so the write is rejected rather than silently stored.
                if is_wired_only(ctx.dev_id) {
                    return Err("this wired-only keyboard has no wireless sleep timers".to_string());
                }
                apply_sleep(ctx, r.idle_bt, r.idle_24g, r.deep_bt, r.deep_24g)
            })?;
            Ok(json!({
                "ok": true,
                "idle_bt": s.idle_bt,
                "idle_24g": s.idle_24g,
                "deep_bt": s.deep_bt,
                "deep_24g": s.deep_24g,
            }))
        }),
        ("GET", "/api/debounce") => with_board(state, |ctx| {
            ctx.kb.get_debounce().map_err(|e| e.to_string())
        })
        .map(|ms| json!({ "ok": true, "ms": ms })),
        ("POST", "/api/debounce") => parse_json::<DebounceReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                ctx.kb.set_debounce(r.ms).map_err(|e| e.to_string())
            })?;
            Ok(json!({ "ok": true, "ms": r.ms }))
        }),
        ("GET", "/api/export/wooting") => {
            with_board(state, |ctx| export_wooting(ctx))
        }
        ("POST", "/api/import/wooting") => parse_json::<WootingImportReq>(&req.body).and_then(|r| {
            let code = crate::wooting::parse_code(&r.code)?;
            // Network first, then the board lock: fetching can take seconds and
            // must not stall every other request.
            let doc = crate::wooting::fetch_profile(&code)?;
            let plan = with_board(state, |ctx| {
                crate::wooting::build_plan(&ctx.kb, &doc, &code, ctx.trigger_max_mm, ctx.precision)
            })?;
            audit(format!(
                "wooting-import code={code} keys={} skipped={}",
                plan.keys.len(),
                plan.skipped_positions
            ));
            serde_json::to_value(plan).map_err(|e| e.to_string())
        }),
        ("GET", "/api/raw-adc") => query_opt_u64(&req.query, "key")
            .ok_or_else(|| "missing key parameter".to_string())
            .and_then(|v| u8::try_from(v).map_err(|_| "key out of range".to_string()))
            .and_then(|key| {
                with_board(state, |ctx| {
                    let col = key / 6;
                    let row = key % 6;
                    ctx.kb.get_raw_adc(col, row).map_err(|e| e.to_string())
                })
                .map(|samples| json!({ "ok": true, "key": key, "samples": samples }))
            }),
        ("GET", "/api/dks") => query_opt_u64(&req.query, "key")
            .ok_or_else(|| "missing key parameter".to_string())
            .and_then(|v| u8::try_from(v).map_err(|_| "key out of range".to_string()))
            .and_then(|key| with_board(state, |ctx| read_dks(ctx, key)))
            .map(|view| json!(view)),
        ("POST", "/api/dks") => parse_json::<DksReq>(&req.body).and_then(|r| {
            audit(format!(
                "dks key={} travel={} rt={:?} rows={}",
                r.key,
                r.travel_mm,
                r.rt,
                r.rows.len()
            ));
            let rows: Vec<(u8, [u8; 4])> =
                r.rows.into_iter().map(|row| (row.usage, row.actions)).collect();
            with_board(state, |ctx| apply_dks(ctx, r.key, r.travel_mm, r.rt, &rows))
                .map(|view| json!(view))
        }),
        ("GET", "/api/modtap") => with_board(state, |ctx| read_modtap_times(ctx))
            .map(|times| json!({ "ok": true, "times": times })),
        ("POST", "/api/modtap") => parse_json::<ModTapReq>(&req.body).and_then(|r| {
            audit(format!(
                "modtap key={} ms={:?} tap={:?} hold={:?}",
                r.key, r.ms, r.tap, r.hold
            ));
            with_board(state, |ctx| apply_modtap(ctx, r.key, r.ms, r.tap, r.hold))
                .map(|ms| json!({ "ok": true, "ms": ms }))
        }),
        ("GET", "/api/macro") => (|| -> Result<Value, String> {
            let key = query_opt_u64(&req.query, "key")
                .ok_or_else(|| "missing key parameter".to_string())
                .and_then(|v| u8::try_from(v).map_err(|_| "key out of range".to_string()))?;
            let view = with_board(state, |ctx| read_macro(ctx, key))?;
            Ok(serde_json::to_value(view).unwrap_or(Value::Null))
        })(),
        ("POST", "/api/macro") => parse_json::<MacroReq>(&req.body).and_then(|r| {
            let delay = r.delay_ms.unwrap_or(10);
            let repeat = r.repeat.unwrap_or(1);
            let slot = r.slot.unwrap_or(0);
            let kind = r.kind.unwrap_or(0);
            let events: Option<Vec<(u8, bool, u16)>> = r.events.map(|list| {
                list.into_iter()
                    .map(|e| (e.keycode, e.is_down, e.delay_ms))
                    .collect()
            });
            audit(format!(
                "macro key={} slot={slot} kind={kind} delay={delay} repeat={repeat} frames={:?} text={:?}",
                r.key,
                events.as_ref().map(Vec::len),
                r.text
            ));
            with_board(state, |ctx| match &events {
                Some(events) => write_macro_events(ctx, r.key, events, repeat, slot, kind),
                None => write_macro(ctx, r.key, &r.text, delay, repeat, slot, kind),
            })
            .map(|view| serde_json::to_value(view).unwrap_or(Value::Null))
        }),
        ("POST", "/api/key") => parse_json::<KeyReq>(&req.body).and_then(|r| {
            let parsed_mode = match r.mode.as_deref() {
                Some(m) => Some(parse_mode(m)?),
                None => None,
            };
            audit(format!(
                "key {:?} act={:?} rel={:?} rt={:?} rtp={:?} rtl={:?} bdz={:?} tdz={:?} mode={:?} axis={:?}",
                r.keys,
                r.actuation_mm,
                r.release_mm,
                r.rt,
                r.rt_press_mm,
                r.rt_lift_mm,
                r.bottom_deadzone_mm,
                r.top_deadzone_mm,
                r.mode,
                r.axis_type
            ));
            with_board(state, |ctx| {
                // Read the switch table before the trigger writes: a read after
                // a magnetism commit has to wait out the firmware's 2 s gate.
                let axis_values = match r.axis_type {
                    Some(t) => Some(plan_axis_types(ctx, &r.keys, t)?),
                    None => None,
                };
                apply_key_settings(
                    ctx,
                    &r.keys,
                    r.actuation_mm,
                    r.release_mm,
                    r.rt_press_mm,
                    r.rt_lift_mm,
                    r.bottom_deadzone_mm,
                    r.top_deadzone_mm,
                    parsed_mode,
                    r.rt,
                )
                .map_err(|e| e.to_string())?;
                if let Some(values) = axis_values {
                    commit_axis_types(ctx, &values)?;
                }
                Ok(())
            })?;
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/snaptap") => parse_json::<SnapTapReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| match r.action.as_str() {
                "pair" => {
                    let b = r.b.ok_or_else(|| "missing partner key 'b'".to_string())?;
                    audit(format!("snaptap pair a={} b={b}", r.a));
                    pair_snaptap(ctx, r.a, b).map_err(|e| e.to_string())
                }
                "clear" => {
                    audit(format!("snaptap clear a={}", r.a));
                    ctx.kb.clear_snaptap(r.a).map_err(|e| e.to_string())
                }
                other => Err(format!("invalid snaptap action '{other}'")),
            })?;
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/calibrate/rest") => {
            with_board(state, |ctx| run_rest_calibration(ctx).map_err(|e| e.to_string()))
                .map(|()| json!({ "ok": true }))
        }
        ("POST", "/api/calibrate/max/start") => {
            with_board(state, |ctx| ctx.kb.calibrate_max(true).map_err(|e| e.to_string()))
                .map(|()| json!({ "ok": true }))
        }
        ("GET", "/api/calibrate/max/progress") => with_board(state, |ctx| {
            poll_max_calibration(ctx)
                .map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                .map_err(|e| e.to_string())
        }),
        ("POST", "/api/calibrate/max/finish") => {
            with_board(state, |ctx| ctx.kb.calibrate_max(false).map_err(|e| e.to_string()))
                .map(|()| json!({ "ok": true }))
        }
        ("GET", "/api/depth") => {
            let ms = query_u64(&req.query, "ms", 100);
            with_board(state, |ctx| {
                sample_depth_burst(ctx, ms)
                    .map(|samples| json!({ "samples": samples }))
                    .map_err(|e| e.to_string())
            })
        }
        ("GET", "/api/depth-trace") => {
            let ms = query_u64(&req.query, "ms", 3000);
            with_board(state, |ctx| {
                trace_depth_burst(ctx, ms)
                    .map(|samples| json!({ "samples": samples }))
                    .map_err(|e| e.to_string())
            })
        }
        ("POST", "/api/bench") => {
            let (ms, clock_mhz) = if req.body.is_empty() {
                (1000, None)
            } else {
                match parse_json::<BenchReq>(&req.body) {
                    Ok(r) => (r.duration_ms.unwrap_or(1000), r.clock_mhz),
                    Err(_) => (1000, None),
                }
            };
            with_board(state, |ctx| {
                run_bench(ctx, ms, clock_mhz)
                    .map(|b| serde_json::to_value(b).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            })
        }
        _ => return write_json(&mut stream, "404 Not Found", json!({ "error": "not found" })),
    };

    match res {
        Ok(val) => write_json(&mut stream, "200 OK", val),
        Err(err) if req.path == "/api/status" => write_json(
            &mut stream,
            "200 OK",
            json!({ "connected": false, "error": err }),
        ),
        Err(err) => write_json(&mut stream, "400 Bad Request", json!({ "error": err })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_request_accepts_a_usage_or_a_raw_config() {
        let usage: LayerWriteReq =
            serde_json::from_str(r#"{"profile":0,"key":9,"usage":4}"#).unwrap();
        assert_eq!(usage.usage, Some(4));
        assert!(usage.raw.is_none());

        let raw: LayerWriteReq =
            serde_json::from_str(r#"{"profile":0,"key":9,"raw":[10,9,0,0]}"#).unwrap();
        assert_eq!(raw.raw, Some([10, 9, 0, 0]));
        assert!(raw.usage.is_none());
    }

    #[test]
    fn layer_copy_request_defaults_to_copy_and_accepts_swap() {
        let copy: LayerCopyReq =
            serde_json::from_str(r#"{"profile":1,"from":0,"to":2}"#).unwrap();
        assert_eq!((copy.profile, copy.from, copy.to), (1, 0, 2));
        assert!(!copy.swap);
        let swap: LayerCopyReq =
            serde_json::from_str(r#"{"profile":1,"from":0,"to":2,"swap":true}"#).unwrap();
        assert!(swap.swap);
        let fn_req: LayerCopyFnReq =
            serde_json::from_str(r#"{"profile":0,"from":0,"to":1}"#).unwrap();
        assert_eq!((fn_req.from, fn_req.to), (0, 1));
        assert!(!fn_req.swap);
    }

    #[test]
    fn macro_request_accepts_text_or_explicit_frames() {
        let text: MacroReq = serde_json::from_str(r#"{"key":9,"text":"hi"}"#).unwrap();
        assert!(text.events.is_none());
        let frames: MacroReq = serde_json::from_str(
            r#"{"key":9,"repeat":2,"events":[{"keycode":4,"is_down":true,"delay_ms":25}]}"#,
        )
        .unwrap();
        let events = frames.events.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].keycode, 4);
        assert!(events[0].is_down);
        assert_eq!(events[0].delay_ms, 25);
    }

    #[test]
    fn query_u64_extracts_named_param_or_falls_back() {
        assert_eq!(query_u64("ms=150&foo=1", "ms", 100), 150);
        assert_eq!(query_u64("foo=1", "ms", 100), 100);
        assert_eq!(query_u64("ms=bad", "ms", 100), 100);
    }

    #[test]
    fn music_viz_follows_the_known_effect_list() {
        let effect = |mode| crate::board::LightEffectOption {
            mode,
            name: String::new(),
            max_value: None,
            max_speed: None,
            options: Vec::new(),
            rgb: None,
            dazzle: None,
        };
        // Unknown list stays permissive; a known list must contain 20 or 22.
        assert!(music_viz_supported(&[]));
        assert!(music_viz_supported(&[effect(22)]));
        assert!(music_viz_supported(&[effect(1), effect(20)]));
        assert!(!music_viz_supported(&[effect(1), effect(2)]));
    }

    #[test]
    fn host_and_origin_checks_allow_only_loopback() {
        assert!(host_allowed("127.0.0.1:19309"));
        assert!(host_allowed("localhost:19309"));
        assert!(host_allowed("[::1]:19309"));
        assert!(host_allowed(""));
        assert!(!host_allowed("evil.example:19309"));

        assert!(origin_allowed(None));
        assert!(origin_allowed(Some("http://127.0.0.1:19309")));
        assert!(origin_allowed(Some("http://localhost:19309")));
        assert!(!origin_allowed(Some("http://evil.example")));
        assert!(!origin_allowed(Some("null")));
    }

    #[test]
    fn http_request_roundtrip_over_loopback_parses_method_path_and_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let payload = r#"{"mode":1}"#;
            let raw = format!(
                "POST /api/turbo?ms=50 HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
                payload.len(),
                payload
            );
            s.write_all(raw.as_bytes()).unwrap();
        });
        let (mut srv, _) = listener.accept().unwrap();
        let req = read_http_request(&mut srv).unwrap();
        client.join().unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/api/turbo");
        assert_eq!(req.query, "ms=50");
        assert_eq!(req.body, br#"{"mode":1}"#);
        assert_eq!(req.host, "localhost");
        assert_eq!(req.origin, None);
    }
}
