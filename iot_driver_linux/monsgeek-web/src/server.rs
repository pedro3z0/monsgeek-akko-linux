use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use monsgeek_transport::protocol::Profile;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::board::{
    self, BoardContext, apply_dks, apply_key_settings, apply_led_settings, apply_modtap,
    apply_options, apply_priority_preset, apply_rate, hid_usage_list, keys_columns, parse_hex_rgb,
    parse_mode, poll_max_calibration, read_dks, read_key_colors, read_layer, read_modtap_times,
    read_snapshot, restore_layer_view, run_bench, run_rest_calibration, sample_depth_burst,
    trace_depth_burst, update_key_colors, write_layer_key,
};

const UI_HTML: &str = include_str!("ui.html");
const MAX_BODY_BYTES: usize = 512 * 1024;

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
}

#[derive(Deserialize)]
struct ProfileReq {
    profile: u8,
}

#[derive(Deserialize)]
struct RawLayerEntry {
    key: u8,
    raw: [u8; 4],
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
    usage: u8,
    layer: Option<u8>,
    fn_sys: Option<u8>,
}

pub fn serve(port: u16, open_browser: bool) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let local_port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{local_port}/");
    println!("monsgeek-web listening on {url}");
    if open_browser {
        launch_browser(&url);
    }

    let state: Arc<Mutex<Option<BoardContext>>> = Arc::new(Mutex::new(None));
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
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
            && let Ok(n) = val.trim().parse::<usize>()
        {
            content_length = n.min(MAX_BODY_BYTES);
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
    state: &Arc<Mutex<Option<BoardContext>>>,
    f: impl Fn(&mut BoardContext) -> Result<T, String>,
) -> Result<T, String> {
    // Recover from a poisoned lock instead of failing every later request.
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(board::connect_board().map_err(|e| e.to_string())?);
    }
    let result = {
        let ctx = guard.as_mut().ok_or("no connected board")?;
        f(ctx)
    };
    // Drop a broken handle for the next request, but never replay the failed
    // operation: a write may have partially landed, and re-running it would
    // duplicate it (or abort a calibration mid-sweep).
    if let Err(ref e) = result {
        if is_transport_failure(e) {
            *guard = None;
        }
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

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<Mutex<Option<BoardContext>>>,
) -> std::io::Result<()> {
    let req = read_http_request(&mut stream)?;
    if req.method == "GET" && (req.path == "/" || req.path == "/index.html") {
        return write_response(&mut stream, "200 OK", "text/html; charset=utf-8", UI_HTML.as_bytes());
    }

    let res: Result<Value, String> = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/status") => with_board(state, |ctx| {
            read_snapshot(ctx)
                .map_err(|e| e.to_string())
                .and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()))
        }),
        ("POST", "/api/reconnect") => {
            if let Ok(mut guard) = state.lock() {
                *guard = None;
            }
            with_board(state, |ctx| {
                read_snapshot(ctx)
                    .map(|s| serde_json::to_value(s).unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            })
        }
        ("POST", "/api/turbo") => parse_json::<TurboReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| {
                ctx.kb.set_turbo_mode(r.mode.min(2)).map_err(|e| e.to_string())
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
                let led = apply_led_settings(ctx, r.mode, r.brightness, r.speed, r.rainbow, rgb)?;
                if turbo_disabled {
                    ctx.kb.set_turbo_mode(0).map_err(|e| e.to_string())?;
                }
                Ok((led, turbo_disabled))
            })?;
            Ok(json!({ "ok": true, "led": led, "turbo_disabled": turbo_disabled }))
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
        ("GET", "/api/hid-usages") => Ok(json!({
            "ok": true,
            "usages": hid_usage_list()
                .into_iter()
                .map(|(code, name)| json!({ "code": code, "name": name }))
                .collect::<Vec<_>>(),
        })),
        ("GET", "/api/layers") => {
            // `as u8` wrapped (profile=256 became 0) and silently targeted the
            // wrong profile/layer.
            let profile = u8::try_from(query_u64(&req.query, "profile", 0)).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "profile out of range")
            })?;
            let layer = u8::try_from(query_u64(&req.query, "layer", 0)).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "layer out of range")
            })?;
            let fn_sys = query_opt_u64(&req.query, "fn").map(|v| v as u8);
            with_board(state, |ctx| read_layer(ctx, profile, layer, fn_sys))
                .map(|keys| json!({ "ok": true, "profile": profile, "layer": layer, "fn_sys": fn_sys, "keys": keys }))
        }
        ("POST", "/api/layers") => parse_json::<LayerWriteReq>(&req.body).and_then(|r| {
            audit(format!(
                "layers profile={} layer={:?} fn={:?} key={} usage={}",
                r.profile, r.layer, r.fn_sys, r.key, r.usage
            ));
            let entry = with_board(state, |ctx| {
                write_layer_key(
                    ctx,
                    r.profile,
                    r.layer.unwrap_or(0),
                    r.fn_sys,
                    r.key,
                    r.usage,
                )
            })?;
            Ok(json!({ "ok": true, "key": entry }))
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
                ctx.kb.set_rt_flavour(r.mode).map_err(|e| e.to_string())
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
                // 0x01 reboots the device while the report is in flight, so a
                // transport error here usually means it worked. Treat it as
                // success and let the next request's reconnect decide.
                let _ = ctx.kb.reset();
                Ok(json!({ "ok": true }))
            });
            if result.is_ok() {
                // Drop the cached handle: the board just re-enumerated.
                if let Ok(mut guard) = state.lock() {
                    *guard = None;
                }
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
                apply_options(ctx, r.anti_mistouch, r.rt_stability, r.wasd_swap)
            })?;
            Ok(json!({
                "ok": true,
                "anti_mistouch": opts.anti_mistouch,
                "rt_stability": opts.rt_stability,
                "wasd_swap": opts.wasd_swap,
            }))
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
        ("POST", "/api/key") => parse_json::<KeyReq>(&req.body).and_then(|r| {
            let parsed_mode = match r.mode.as_deref() {
                Some(m) => Some(parse_mode(m)?),
                None => None,
            };
            audit(format!(
                "key {:?} act={:?} rel={:?} rt={:?} rtp={:?} rtl={:?} bdz={:?} tdz={:?} mode={:?}",
                r.keys,
                r.actuation_mm,
                r.release_mm,
                r.rt,
                r.rt_press_mm,
                r.rt_lift_mm,
                r.bottom_deadzone_mm,
                r.top_deadzone_mm,
                r.mode
            ));
            with_board(state, |ctx| {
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
                .map_err(|e| e.to_string())
            })?;
            Ok(json!({ "ok": true }))
        }),
        ("POST", "/api/snaptap") => parse_json::<SnapTapReq>(&req.body).and_then(|r| {
            with_board(state, |ctx| match r.action.as_str() {
                "pair" => {
                    let b = r.b.ok_or_else(|| "missing partner key 'b'".to_string())?;
                    audit(format!("snaptap pair a={} b={b}", r.a));
                    ctx.kb.set_snaptap_pair(r.a, b).map_err(|e| e.to_string())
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
            let ms = if req.body.is_empty() {
                1000
            } else {
                parse_json::<BenchReq>(&req.body)
                    .map(|r| r.duration_ms.unwrap_or(1000))
                    .unwrap_or(1000)
            };
            with_board(state, |ctx| {
                run_bench(ctx, ms)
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
    fn query_u64_extracts_named_param_or_falls_back() {
        assert_eq!(query_u64("ms=150&foo=1", "ms", 100), 150);
        assert_eq!(query_u64("foo=1", "ms", 100), 100);
        assert_eq!(query_u64("ms=bad", "ms", 100), 100);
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
    }
}
