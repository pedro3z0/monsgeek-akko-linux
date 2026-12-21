mod board;
mod gamepad;
mod server;
mod wooting;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "monsgeek-web",
    about = "Cross-platform MonsGeek/Akko utility (Windows & Linux CLI + local Web UI)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start the local Web UI server (default when invoked with no subcommand)
    Serve {
        #[arg(long, default_value_t = 19309)]
        port: u16,
        #[arg(long)]
        no_open: bool,
    },
    /// Show device info, firmware patch status, options, and active SnapTap pairs
    Info {
        #[arg(long)]
        json: bool,
    },
    /// Show battery level (wireless; wired connections report full)
    Battery,
    /// Get or set persistent Turbo mode (off | on | dim)
    Turbo {
        #[arg(value_enum)]
        mode: Option<TurboArg>,
    },
    /// Get or set Rapid Trigger flavour (standard | continuous | relative)
    RtFlavour {
        #[arg(value_enum)]
        flavour: Option<RtFlavourArg>,
    },
    /// Get or set Priority Scan (off | dynamic | wasd | ad | fps | moba | custom --keys ...)
    Priority {
        preset: Option<String>,
        #[arg(long, value_delimiter = ',')]
        keys: Vec<String>,
    },
    /// Get or set keyboard options (anti-mistouch, rt-stability, wasd-swap)
    Options {
        #[arg(long)]
        anti_mistouch: Option<bool>,
        #[arg(long)]
        rt_stability: Option<u8>,
        #[arg(long)]
        wasd_swap: Option<bool>,
        /// OS mode: 0 Windows, 1 macOS, 2 iOS, 3 Android
        #[arg(long)]
        os_mode: Option<u8>,
        /// Active Fn table: 0 Windows, 1 Mac
        #[arg(long)]
        fn_layer: Option<u8>,
    },
    /// Get or set active profile (0-3)
    Profile { profile: Option<u8> },
    /// Get or set USB polling rate in Hz (e.g. 8000, 4000, 1000)
    Rate { hz: Option<u16> },
    /// List trigger settings (optionally filtered to specific key names/#indices)
    Triggers {
        keys: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Configure specific key(s) only (per-key trigger + bottom/top deadzone)
    SetKey {
        /// Key names or #indices, comma-separated or repeated (e.g. A,D or #9 #21)
        #[arg(required = true, value_delimiter = ',')]
        keys: Vec<String>,
        #[arg(long)]
        actuation: Option<f32>,
        #[arg(long)]
        release: Option<f32>,
        #[arg(long)]
        rt_press: Option<f32>,
        #[arg(long)]
        rt_lift: Option<f32>,
        #[arg(long)]
        bottom_deadzone: Option<f32>,
        #[arg(long)]
        top_deadzone: Option<f32>,
        /// Axis/switch type index (see the info command's switch list)
        #[arg(long)]
        axis_type: Option<u8>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        rt: Option<bool>,
    },
    /// Manage SnapTap (SOCD) bindings for a specific key pair
    SnapTap {
        #[command(subcommand)]
        action: SnapTapCmd,
    },
    /// Interactive Hall calibration wizard (rest / max)
    Calibrate {
        #[arg(value_enum)]
        step: CalStep,
        /// Print every key's raw calibration counter (debug)
        #[arg(long)]
        raw: bool,
    },
    /// Measure live depth reports for a short window
    Depth {
        #[arg(long, default_value_t = 300)]
        ms: u64,
        /// Only show this key (name or #index)
        #[arg(long)]
        key: Option<String>,
        /// Target depth in mm for a shallow-hold test (marks each reading)
        #[arg(long)]
        target: Option<f32>,
        /// Tolerance around --target
        #[arg(long, default_value_t = 0.02)]
        band: f32,
    },
    /// Run firmware DWT main-loop timing benchmark
    Bench {
        #[arg(long, default_value_t = 1000)]
        ms: u64,
        /// Override the assumed CPU clock used to convert DWT cycles
        #[arg(long)]
        clock_mhz: Option<f64>,
    },
    /// Log per-key depth events while idle to measure sensor drift (read-only)
    Drift {
        /// Capture window in seconds (5-1800)
        #[arg(long, default_value_t = 60)]
        seconds: u64,
    },
    /// Dump the raw (unfiltered) ADC ring for one key (diagnostics)
    RawAdc {
        /// Key name or matrix index (e.g. A, Space, 41)
        key: String,
        #[arg(long, default_value_t = 4)]
        repeat: usize,
    },
    /// Sample every analog key's raw ADC baseline in one pass (diagnostics)
    RawScan {
        /// Number of 8-sample queries per key
        #[arg(long, default_value_t = 4)]
        repeat: usize,
        /// Optional JSON output path so two runs can be compared later
        #[arg(long)]
        out: Option<String>,
    },
    /// Try the live per-key LED buffer (SET_USERPIC pages + LED mode 25)
    RgbLive {
        /// Color as #RRGGBB
        #[arg(default_value = "#ff0000")]
        hex: String,
        #[arg(long, default_value_t = 4)]
        brightness: u8,
    },
    /// Send a raw vendor command and print the full response (diagnostics)
    Raw {
        /// Command byte, decimal or 0x-prefixed hex
        cmd: String,
        /// Optional payload bytes, comma-separated
        #[arg(long, value_delimiter = ',')]
        data: Vec<u8>,
    },
    /// Per-key Rapid Trigger trace (patch 0xA6): stock latch/peak, patch state,
    /// filtered ADC, depth and trigger points. Useful while pressing one key.
    RtTrace {
        /// Matrix key index (0..83)
        key: u8,
        /// Samples to take (watch a press over time)
        #[arg(long, default_value_t = 1)]
        repeat: usize,
        /// Delay between samples in milliseconds
        #[arg(long, default_value_t = 100)]
        interval_ms: u64,
    },
    /// Dump the calibration flash region (patch command 0xE9, read-only)
    CalDump {
        /// Pages of 64 bytes (the region is 256 pages / 16 KB)
        #[arg(long, default_value_t = 256)]
        pages: usize,
        /// Optional raw binary output path
        #[arg(long)]
        out: Option<String>,
    },
    /// Dump raw GET_MULTI_MAGNETISM pages for one sub-command (diagnostics)
    MagRaw {
        /// Sub-command byte, decimal or 0x-prefixed hex (e.g. 9 or 0x09)
        subcmd: String,
        #[arg(long, default_value_t = 1)]
        pages: usize,
        /// Read the same pages this many times to expose unstable reads
        #[arg(long, default_value_t = 1)]
        repeat: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum TurboArg {
    Off,
    On,
    Dim,
}

impl TurboArg {
    fn as_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::On => 1,
            Self::Dim => 2,
        }
    }

    fn label(v: u8) -> &'static str {
        match v {
            0 => "off",
            1 => "on (LEDs off)",
            2 => "dim",
            _ => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum RtFlavourArg {
    Standard,
    Continuous,
    Relative,
}

impl RtFlavourArg {
    fn mode(self) -> u8 {
        match self {
            Self::Standard => 0,
            Self::Continuous => 1,
            Self::Relative => 2,
        }
    }

    fn label(v: u8) -> &'static str {
        match v {
            1 => "continuous",
            2 => "relative",
            _ => "standard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum CalStep {
    Rest,
    MaxStart,
    MaxProgress,
    MaxFinish,
}

#[derive(Subcommand)]
enum SnapTapCmd {
    /// Pair two specific keys (e.g. A D)
    Pair { a: String, b: String },
    /// Clear SnapTap binding for a specific key (e.g. A)
    Clear { key: String },
}

fn resolve_key_list(ctx: &board::BoardContext, raw: &[String]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(raw.len());
    for token in raw {
        let t = token.trim();
        if t.is_empty() {
            continue;
        }
        out.push(board::resolve_key(&ctx.kb, t)?);
    }
    if out.is_empty() {
        return Err("no valid keys specified".to_string());
    }
    Ok(out)
}

/// Parse a byte written as decimal (`9`) or hex (`0x09`).
fn parse_u8(text: &str) -> Result<u8, String> {
    let t = text.trim();
    let parsed = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => t.parse::<u8>(),
    };
    parsed.map_err(|_| format!("'{text}' is not a byte (use 9 or 0x09)"))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let cmd = cli.cmd.unwrap_or(Cmd::Serve {
        port: 19309,
        no_open: false,
    });

    match cmd {
        Cmd::Serve { port, no_open } => server::serve(port, !no_open),
        Cmd::Info { json } => {
            let ctx = board::connect_board()?;
            let snap = board::read_snapshot(&ctx)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snap)?);
            } else {
                println!(
                    "{} (dev_id={}, fw={}, precision={}, layout={})",
                    snap.display_name, snap.dev_id, snap.version, snap.precision, snap.layout_source
                );
                if let Some(p) = &snap.patch {
                    println!("Patch: {} v{} (caps=0x{:04x})", p.name, p.version, p.capabilities);
                }
                if !snap.switch_types.is_empty() {
                    let list = snap
                        .switch_types
                        .iter()
                        .map(|t| format!("{}={}", t.index, t.name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!("Switch types: {list}");
                }
                println!(
                    "Profile: {} | Polling: {} Hz | Keys: {}",
                    snap.profile,
                    snap.polling_hz,
                    snap.keys.len()
                );
                if let Some(t) = snap.turbo_mode {
                    println!("Turbo: {} ({})", t, TurboArg::label(t));
                }
                if let Some(f) = snap.rt_flavour {
                    println!("RT Flavour: {}", RtFlavourArg::label(f));
                }
                if let Some(pm) = snap.priority_mode {
                    let mask_s = snap.priority_mask_hex.as_deref().unwrap_or("0x0");
                    let names: Vec<String> = snap
                        .priority_keys
                        .iter()
                        .map(|&idx| {
                            snap.keys
                                .iter()
                                .find(|k| k.index == idx)
                                .map(|k| k.name.clone())
                                .unwrap_or_else(|| format!("#{idx}"))
                        })
                        .collect();
                    println!(
                        "Priority Scan: mode={} keys={:?} ({}/5) cols={:?} payload={}",
                        pm,
                        names,
                        snap.priority_keys.len(),
                        snap.priority_cols,
                        mask_s
                    );
                }
                println!(
                    "Options: anti_mistouch={} rt_stability={} wasd_swap={}",
                    snap.options.anti_mistouch, snap.options.rt_stability, snap.options.wasd_swap
                );
            }
            Ok(())
        }
        Cmd::Battery => {
            let ctx = board::connect_board()?;
            let b = ctx.kb.get_battery()?;
            println!(
                "Battery: {}%{} (online={} idle={})",
                b.level,
                if b.charging { " charging" } else { "" },
                b.online,
                b.idle
            );
            Ok(())
        }
        Cmd::Turbo { mode } => {
            let ctx = board::connect_board()?;
            match mode {
                None => {
                    let cur = ctx.kb.get_turbo_mode()?;
                    println!("Turbo mode: {cur} ({})", TurboArg::label(cur));
                }
                Some(m) => {
                    ctx.kb.set_turbo_mode(m.as_u8())?;
                    println!("Turbo mode set to {} ({})", m.as_u8(), TurboArg::label(m.as_u8()));
                }
            }
            Ok(())
        }
        Cmd::RtFlavour { flavour } => {
            let ctx = board::connect_board()?;
            match flavour {
                None => {
                    let cur = ctx.kb.get_rt_flavour()?;
                    println!("RT Flavour: {}", RtFlavourArg::label(cur));
                }
                Some(f) => {
                    let mode = f.mode();
                    ctx.kb.set_rt_flavour(mode)?;
                    println!("RT Flavour set to {}", RtFlavourArg::label(mode));
                }
            }
            Ok(())
        }
        Cmd::Priority { preset, keys } => {
            let ctx = board::connect_board()?;
            let preset_or_custom = match (preset.as_deref(), keys.is_empty()) {
                (None, false) => Some("custom"),
                (Some(p), _) => Some(p),
                (None, true) => None,
            };
            match preset_or_custom {
                None => {
                    let (mode, mask) = ctx.kb.get_priority_mask()?;
                    let pkeys = board::decode_priority_keys(mode, mask);
                    let names: Vec<String> = pkeys
                        .iter()
                        .map(|&idx| ctx.kb.matrix_key_name(idx as usize).to_string())
                        .collect();
                    println!(
                        "Priority Scan: mode={} keys={:?} ({}/5) cols={:?} payload=0x{:016x}",
                        mode,
                        names,
                        pkeys.len(),
                        board::keys_columns(&pkeys),
                        mask
                    );
                }
                Some(p) => {
                    let resolved = if keys.is_empty() {
                        None
                    } else {
                        Some(resolve_key_list(&ctx, &keys)?)
                    };
                    let (mode, mask, pkeys) = board::apply_priority_preset(&ctx, p, resolved.as_deref())
                        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
                    let names: Vec<String> = pkeys
                        .iter()
                        .map(|&idx| ctx.kb.matrix_key_name(idx as usize).to_string())
                        .collect();
                    println!(
                        "Priority Scan set: mode={} keys={:?} ({}/5) cols={:?} payload=0x{:016x}",
                        mode,
                        names,
                        pkeys.len(),
                        board::keys_columns(&pkeys),
                        mask
                    );
                }
            }
            Ok(())
        }
        Cmd::Options {
            anti_mistouch,
            rt_stability,
            wasd_swap,
            os_mode,
            fn_layer,
        } => {
            let ctx = board::connect_board()?;
            if anti_mistouch.is_none()
                && rt_stability.is_none()
                && wasd_swap.is_none()
                && os_mode.is_none()
                && fn_layer.is_none()
            {
                let opts = ctx.kb.get_kb_options()?;
                println!(
                    "anti_mistouch={} rt_stability={} wasd_swap={} os_mode={} fn_layer={}",
                    opts.anti_mistouch, opts.rt_stability, opts.wasd_swap, opts.os_mode, opts.fn_layer
                );
            } else {
                let opts = board::apply_options(
                    &ctx,
                    anti_mistouch,
                    rt_stability,
                    wasd_swap,
                    os_mode,
                    fn_layer,
                )
                .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
                println!(
                    "Saved options: anti_mistouch={} rt_stability={} wasd_swap={} os_mode={} fn_layer={}",
                    opts.anti_mistouch, opts.rt_stability, opts.wasd_swap, opts.os_mode, opts.fn_layer
                );
            }
            Ok(())
        }
        Cmd::Profile { profile } => {
            let ctx = board::connect_board()?;
            match profile {
                None => println!("Profile: {}", ctx.kb.get_profile()?.get()),
                Some(p) => {
                    let prof = monsgeek_transport::protocol::Profile::try_from(p)?;
                    ctx.kb.set_profile(prof)?;
                    println!("Profile set to {}", prof.get());
                }
            }
            Ok(())
        }
        Cmd::Rate { hz } => {
            let ctx = board::connect_board()?;
            match hz {
                None => println!("Polling rate: {} Hz", ctx.kb.get_polling_rate()?.to_hz()),
                Some(v) => {
                    board::apply_rate(&ctx, v)
                        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
                    println!("Polling rate set to {v} Hz");
                }
            }
            Ok(())
        }
        Cmd::Triggers { keys, json } => {
            let ctx = board::connect_board()?;
            let snap = board::read_snapshot(&ctx)?;
            let filter: Option<Vec<u8>> = if keys.is_empty() {
                None
            } else {
                Some(resolve_key_list(&ctx, &keys)?)
            };
            let selected: Vec<_> = snap
                .keys
                .into_iter()
                .filter(|k| filter.as_ref().is_none_or(|f| f.contains(&k.index)))
                .collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&selected)?);
            } else {
                for k in selected {
                    println!(
                        "#{:<2} {:<11} act={:.2}mm rel={:.2}mm rtp={:.2}mm rtl={:.2}mm bdz={:.2}mm tdz={:.2}mm mode={} rt={}",
                        k.index,
                        k.name,
                        k.actuation_mm,
                        k.release_mm,
                        k.rt_press_mm,
                        k.rt_lift_mm,
                        k.bottom_deadzone_mm,
                        k.top_deadzone_mm,
                        k.mode,
                        k.rapid_trigger
                    );
                }
            }
            Ok(())
        }
        Cmd::SetKey {
            keys,
            actuation,
            release,
            rt_press,
            rt_lift,
            bottom_deadzone,
            top_deadzone,
            axis_type,
            mode,
            rt,
        } => {
            let ctx = board::connect_board()?;
            let indices = resolve_key_list(&ctx, &keys)?;
            let parsed_mode = match mode.as_deref() {
                Some(m) => Some(board::parse_mode(m)?),
                None => None,
            };
            // Read the switch table before the trigger writes (2 s read gate).
            let axis_values = match axis_type {
                Some(t) => Some(board::plan_axis_types(&ctx, &indices, t)?),
                None => None,
            };
            board::apply_key_settings(
                &ctx,
                &indices,
                actuation,
                release,
                rt_press,
                rt_lift,
                bottom_deadzone,
                top_deadzone,
                parsed_mode,
                rt,
            )?;
            if let Some(values) = axis_values {
                board::commit_axis_types(&ctx, &values)?;
            }
            println!("Updated {} key(s): {:?}", indices.len(), indices);
            Ok(())
        }
        Cmd::SnapTap { action } => {
            let ctx = board::connect_board()?;
            match action {
                SnapTapCmd::Pair { a, b } => {
                    let ia = board::resolve_key(&ctx.kb, &a)?;
                    let ib = board::resolve_key(&ctx.kb, &b)?;
                    board::pair_snaptap(&ctx, ia, ib)?;
                    println!("Paired {} (#{ia}) <-> {} (#{ib}) (both set to SnapTap)", a, b);
                }
                SnapTapCmd::Clear { key } => {
                    let idx = board::resolve_key(&ctx.kb, &key)?;
                    ctx.kb.clear_snaptap(idx)?;
                    println!("Cleared SnapTap on {} (#{idx})", key);
                }
            }
            Ok(())
        }
        Cmd::Calibrate { step, raw } => {
            let ctx = board::connect_board()?;
            match step {
                CalStep::Rest => {
                    println!("Calibrating rest zero (keep hands off for ~2s)...");
                    board::run_rest_calibration(&ctx)?;
                    println!("Rest calibration saved.");
                }
                CalStep::MaxStart => {
                    ctx.kb.calibrate_max(true)?;
                    println!("Max travel calibration started. Press every key cleanly, then run `calibrate max-finish`.");
                }
                CalStep::MaxProgress => {
                    let p = board::poll_max_calibration(&ctx)?;
                    println!("Progress: {}/{} missing={:?}", p.calibrated, p.total, p.missing);
                    if raw {
                        for k in &p.raw_counts {
                            println!(
                                "#{:<2} {:<12} value={:<5} ({:.2} mm) done={}",
                                k.index,
                                k.name,
                                k.value,
                                ctx.precision.raw_to_mm(k.value),
                                k.done
                            );
                        }
                    }
                }
                CalStep::MaxFinish => {
                    ctx.kb.calibrate_max(false)?;
                    println!("Max travel calibration finished.");
                }
            }
            Ok(())
        }
        Cmd::Depth { ms, key, target, band } => {
            let ctx = board::connect_board()?;
            let filter = match key {
                Some(k) => Some(board::resolve_key(&ctx.kb, &k)?),
                None => None,
            };
            let samples = board::sample_depth_burst(&ctx, ms)?;
            let mut shown = 0usize;
            for s in samples {
                if let Some(want) = filter
                    && s.index != want
                {
                    continue;
                }
                shown += 1;
                let mark = match target {
                    Some(t) if (s.depth_mm - t).abs() <= band => "  IN",
                    Some(t) if s.depth_mm < t => "  (low)",
                    Some(_) => "  (high)",
                    None => "",
                };
                println!(
                    "#{:<2} {:<10} raw={:<3} ({:.2} mm){}",
                    s.index, s.name, s.depth_raw, s.depth_mm, mark
                );
            }
            if shown == 0 {
                println!("No depth changes in the window.");
            }
            Ok(())
        }
        Cmd::Drift { seconds } => {
            let ctx = board::connect_board()?;
            let secs = seconds.clamp(5, 1800);
            println!("Capturing depth events for {secs}s. Do not touch the keys.");
            let rows = board::sample_drift(&ctx, secs * 1000)?;
            if rows.is_empty() {
                println!("No depth events: every key stayed still (below the report threshold).");
            } else {
                println!("{:<3} {:<12} {:>6} {:>8} {:>8} {:>8} {:>8} {:>8}", "idx", "key", "events", "first", "last", "min", "max", "span");
                for r in &rows {
                    println!(
                        "{:<3} {:<12} {:>6} {:>6.2}mm {:>6.2}mm {:>6.2}mm {:>6.2}mm {:>6.2}mm",
                        r.index,
                        r.name,
                        r.events,
                        ctx.precision.raw_to_mm(r.first_raw),
                        ctx.precision.raw_to_mm(r.last_raw),
                        ctx.precision.raw_to_mm(r.min_raw),
                        ctx.precision.raw_to_mm(r.max_raw),
                        ctx.precision.raw_to_mm(r.span_raw)
                    );
                }
                println!(
                    "{} keys reported movement. Keys not listed did not move by the report threshold.",
                    rows.len()
                );
            }
            Ok(())
        }
        Cmd::RawScan { repeat, out } => {
            let ctx = board::connect_board()?;
            let repeat = repeat.max(1);
            let mut rows: Vec<(usize, String, f64, u16, u16, u16, f64)> = Vec::new();
            for &idx in &ctx.real_keys {
                let (col, row) = ((idx as u8) / 6, (idx as u8) % 6);
                let mut vals: Vec<u16> = Vec::with_capacity(repeat * 8);
                for _ in 0..repeat {
                    vals.extend(ctx.kb.get_raw_adc(col, row)?);
                }
                let n = vals.len().max(1) as f64;
                let mean = vals.iter().map(|&v| v as f64).sum::<f64>() / n;
                let lo = vals.iter().copied().min().unwrap_or(0);
                let hi = vals.iter().copied().max().unwrap_or(0);
                let var = vals.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / n;
                rows.push((idx, ctx.kb.matrix_key_name(idx).to_string(), mean, lo, hi, hi - lo, var.sqrt()));
            }
            println!("{:<3} {:<12} {:>9} {:>5} {:>5} {:>5} {:>6}", "idx", "key", "mean", "min", "max", "span", "std");
            for r in &rows {
                println!("{:<3} {:<12} {:>9.1} {:>5} {:>5} {:>5} {:>6.2}", r.0, r.1, r.2, r.3, r.4, r.5, r.6);
            }
            let avg = rows.iter().map(|r| r.2).sum::<f64>() / rows.len().max(1) as f64;
            let spread = (rows.iter().map(|r| (r.2 - avg).powi(2)).sum::<f64>() / rows.len().max(1) as f64).sqrt();
            if let Some(worst) = rows.iter().max_by(|a, b| a.5.cmp(&b.5)) {
                println!("\n{} keys, mean baseline {avg:.1}, spread {spread:.1}, noisiest {} (span {} counts)",
                    rows.len(), worst.1, worst.5);
            }
            if let Some(path) = out {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let json = serde_json::json!({
                    "timestamp": ts,
                    "repeat": repeat,
                    "keys": rows.iter().map(|r| serde_json::json!({
                        "index": r.0, "name": r.1, "mean": r.2,
                        "min": r.3, "max": r.4, "span": r.5, "std": r.6,
                    })).collect::<Vec<_>>(),
                });
                std::fs::write(&path, serde_json::to_string_pretty(&json).unwrap_or_default())
                    .map_err(|e| format!("could not write {path}: {e}"))?;
                println!("saved {path}");
            }
            Ok(())
        }
        Cmd::RawAdc { key, repeat } => {
            let ctx = board::connect_board()?;
            let idx = board::resolve_key(&ctx.kb, &key)?;
            let (col, row) = (idx / 6, idx % 6);
            println!(
                "#{idx} {} (col {col}, row {row})",
                ctx.kb.matrix_key_name(idx as usize)
            );
            for run in 0..repeat.max(1) {
                let samples = ctx.kb.get_raw_adc(col, row)?;
                let mean = samples.iter().map(|&v| v as f64).sum::<f64>()
                    / samples.len().max(1) as f64;
                let lo = samples.iter().copied().min().unwrap_or(0);
                let hi = samples.iter().copied().max().unwrap_or(0);
                println!("run {}: {:?} mean={mean:.1} span={}", run + 1, samples, hi - lo);
            }
            Ok(())
        }
        Cmd::RgbLive { hex, brightness } => {
            let ctx = board::connect_board()?;
            let rgb = board::parse_hex_rgb(&hex)?;
            board::apply_live_key_colors(&ctx, rgb, brightness)?;
            println!("Live per-key buffer set to {hex} at brightness {brightness} (mode 25).");
            Ok(())
        }
        Cmd::Bench { ms, clock_mhz } => {
            let ctx = board::connect_board()?;
            let b = board::run_bench(&ctx, ms, clock_mhz)?;
            println!(
                "freq={:.0} Hz avg={:.2}us min={:.2}us max={:.2}us jitter={:.2}us ({} samples)",
                b.freq_hz, b.avg_us, b.min_us, b.max_us, b.jitter_us, b.samples
            );
            println!(
                "raw cycles: avg={} min={} max={} last={} (clock assumed {:.0} MHz)",
                b.avg_cycles,
                b.min_cycles,
                b.max_cycles,
                b.last_cycles,
                b.assumed_clock_hz / 1e6
            );
            println!(
                "scan body: max={:.2}us avg={:.2}us | post-scan: max={:.2}us avg={:.2}us",
                b.scan_max_us, b.scan_avg_us, b.post_max_us, b.post_avg_us
            );
            println!(
                "  post-scan split: exit->0x0800FB40 max={:.2}us avg={:.2}us | 0x0800FB40 tail->next scan max={:.2}us avg={:.2}us",
                b.to_post_max_us, b.to_post_avg_us, b.post_tail_max_us, b.post_tail_avg_us
            );
            println!(
                "  0x0800FB40 duration: max={:.2}us avg={:.2}us",
                b.post_dur_max_us, b.post_dur_avg_us
            );
            if b.p95_us > 0.0 {
                println!(
                    "  pass-period percentiles (log2 histogram): p50<={:.2}us p95<={:.2}us p99<={:.2}us",
                    b.p50_us, b.p95_us, b.p99_us
                );
                let buckets = b
                    .hist
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v > 0)
                    .map(|(i, v)| format!("{i}:{v}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("  pass-period buckets (log2, bucket 0 = <128 cycles): {buckets}");
            }
            if b.in_latency_samples > 0 {
                let eps = b
                    .in_latency_ep_max_us
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v > 0.0)
                    .map(|(i, v)| format!("EP{i}={v:.1}us"))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "  press->IN latency: EP1 max={:.2}us avg={:.2}us ({} samples / {} edges) | {}",
                    b.in_latency_ep_max_us[1],
                    b.in_latency_avg_us,
                    b.in_latency_samples,
                    b.in_latency_edges,
                    eps
                );
            }
            let mut cols: Vec<(usize, f64)> = b
                .scan_max_by_col_us
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, v)| *v > 0.0)
                .collect();
            if !cols.is_empty() {
                cols.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                let top = cols
                    .iter()
                    .take(3)
                    .map(|(i, v)| format!("col{i}={v:.1}us"))
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("  scan-body max by column: {top}");
            }
            let counts = b
                .scan_count_by_col
                .iter()
                .enumerate()
                .filter(|(_, v)| **v > 0)
                .map(|(i, v)| format!("c{i}:{v}"))
                .collect::<Vec<_>>()
                .join(" ");
            if !counts.is_empty() {
                println!("  column pass counts: {counts}");
            }
            const HANDLER_LABELS: [&str; 5] = ["ADC", "RT", "SnapTap", "WD", "Rec"];
            let handlers = (0..5)
                .filter(|&i| b.handler_samples[i] > 0)
                .map(|i| {
                    format!(
                        "{} max={:.1}/avg={:.1}us",
                        HANDLER_LABELS[i], b.handler_max_us[i], b.handler_avg_us[i]
                    )
                })
                .collect::<Vec<_>>();
            if !handlers.is_empty() {
                println!("  handler cost: {}", handlers.join(" | "));
            }
            if b.hclk_hz > 0 {
                println!(
                    "  HCLK: {:.3} MHz (decoded by firmware from RCC)",
                    f64::from(b.hclk_hz) / 1e6
                );
            }
            if b.usb_isr_entries > 0 || b.pending_arms > 0 {
                println!(
                    "  ISR: USB IN max={:.1}us avg={:.1}us ({}/{} runs) | post-wait max={:.1}us avg={:.1}us ({} waits / {} arms)",
                    b.usb_isr_max_us,
                    b.usb_isr_avg_us,
                    b.usb_isr_samples,
                    b.usb_isr_entries,
                    b.post_wait_max_us,
                    b.post_wait_avg_us,
                    b.post_wait_samples,
                    b.pending_arms
                );
            }
            if b.post_edge_samples > 0 || b.direct_edge_samples > 0 {
                println!(
                    "  press->IN split: post-path max={:.1}us avg={:.1}us ({}) | direct max={:.1}us avg={:.1}us ({})",
                    b.post_edge_max_us,
                    b.post_edge_avg_us,
                    b.post_edge_samples,
                    b.direct_edge_max_us,
                    b.direct_edge_avg_us,
                    b.direct_edge_samples
                );
            }
            if b.edge_to_in_samples > 0 {
                println!(
                    "  full edge->IN (scan + filter + report): max={:.1}us avg={:.1}us ({} samples)",
                    b.edge_to_in_max_us, b.edge_to_in_avg_us, b.edge_to_in_samples
                );
            }
            Ok(())
        }
        Cmd::Raw { cmd, data } => {
            let byte = parse_u8(&cmd)?;
            let ctx = board::connect_board()?;
            let resp = ctx.kb.query_raw_cmd_data(byte, &data)?;
            let hex: Vec<String> = resp.iter().map(|b| format!("{b:02x}")).collect();
            println!(
                "0x{byte:02x} -> {} bytes: {}",
                resp.len(),
                hex.join(" ")
            );
            Ok(())
        }
        Cmd::RtTrace { key, repeat, interval_ms } => {
            let ctx = board::connect_board()?;
            let u16_at = |resp: &[u8], o: usize| {
                u16::from_le_bytes([resp[o], resp[o + 1]])
            };
            for n in 0..repeat.max(1) {
                // 0xA6 is a patch-only, read-only snapshot of one matrix key.
                let resp = ctx.kb.query_raw_data(0xA6, &[key])?;
                if resp.len() < 20 {
                    return Err(format!(
                        "RT trace: got {} bytes, expected at least 20 (is MONSMOD patched?)",
                        resp.len()
                    )
                    .into());
                }
                println!(
                    "#{key}: latch={} peak={} state={} filtered={} depth={} \
                     pressed={} mode=0x{:02x} act={} rel={} rtp={} rtl={}",
                    u16_at(&resp, 0), u16_at(&resp, 2), resp[8],
                    u16_at(&resp, 4), u16_at(&resp, 6), resp[9], resp[10],
                    u16_at(&resp, 12), u16_at(&resp, 14),
                    u16_at(&resp, 16), u16_at(&resp, 18),
                );
                if n + 1 < repeat.max(1) {
                    std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                }
            }
            Ok(())
        }
        Cmd::CalDump { pages, out } => {
            let ctx = board::connect_board()?;
            let pages = pages.min(256);
            let mut data = Vec::with_capacity(pages * 64);
            for page in 0..pages {
                let resp = ctx.kb.query_raw_data(0xE9, &[page as u8])?;
                if resp.len() < 64 {
                    return Err(format!(
                        "cal page {page}: got {} bytes, expected 64",
                        resp.len()
                    )
                    .into());
                }
                data.extend_from_slice(&resp[..64]);
            }
            if let Some(path) = &out {
                std::fs::write(path, &data)?;
                println!("wrote {} bytes to {path}", data.len());
            }
            let mut nonzero = 0usize;
            let mut shown = 0usize;
            for (i, pair) in data.as_chunks::<2>().0.iter().enumerate() {
                let value = u16::from_le_bytes(*pair);
                if value != 0 {
                    nonzero += 1;
                    if shown < 24 {
                        println!("  +0x{:04x}: {value}", i * 2);
                        shown += 1;
                    }
                }
            }
            println!("{nonzero} nonzero u16 values in {} bytes", data.len());
            Ok(())
        }
        Cmd::MagRaw {
            subcmd,
            pages,
            repeat,
        } => {
            let sub = parse_u8(&subcmd)?;
            let ctx = board::connect_board()?;
            for run in 0..repeat.max(1) {
                let raw = ctx.kb.get_magnetism(sub, pages)?;
                if repeat > 1 {
                    println!("run {}/{}:", run + 1, repeat);
                } else {
                    println!("subcmd=0x{sub:02x} pages={pages} bytes={}", raw.len());
                }
                for (i, chunk) in raw.chunks(16).enumerate() {
                    let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
                    println!("  {:03}: {}", i * 16, hex.join(" "));
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_default_serve_and_per_key_set_key() {
        let def = Cli::try_parse_from(["monsgeek-web"]).unwrap();
        assert!(def.cmd.is_none());

        let parsed = Cli::try_parse_from([
            "monsgeek-web",
            "set-key",
            "A,D",
            "--actuation",
            "0.25",
            "--rt-press",
            "0.15",
            "--rt-lift",
            "0.20",
            "--bottom-deadzone",
            "0.10",
            "--top-deadzone",
            "0.05",
            "--rt",
            "true",
        ])
        .unwrap();
        match parsed.cmd {
            Some(Cmd::SetKey {
                keys,
                actuation,
                rt_press,
                rt_lift,
                bottom_deadzone,
                top_deadzone,
                rt,
                ..
            }) => {
                assert_eq!(keys, vec!["A", "D"]);
                assert_eq!(actuation, Some(0.25));
                assert_eq!(rt_press, Some(0.15));
                assert_eq!(rt_lift, Some(0.20));
                assert_eq!(bottom_deadzone, Some(0.10));
                assert_eq!(top_deadzone, Some(0.05));
                assert_eq!(rt, Some(true));
            }
            _ => panic!("expected SetKey"),
        }
    }

    #[test]
    fn cli_parses_raw_command_with_optional_payload() {
        let read = Cli::try_parse_from(["monsgeek-web", "raw", "0x9d"]).unwrap();
        match read.cmd {
            Some(Cmd::Raw { cmd, data }) => {
                assert_eq!(cmd, "0x9d");
                assert!(data.is_empty());
            }
            _ => panic!("expected Raw"),
        }
        let write = Cli::try_parse_from(["monsgeek-web", "raw", "0x1d", "--data", "1,2"]).unwrap();
        match write.cmd {
            Some(Cmd::Raw { cmd, data }) => {
                assert_eq!(cmd, "0x1d");
                assert_eq!(data, vec![1, 2]);
            }
            _ => panic!("expected Raw"),
        }
    }

    #[test]
    fn cli_parses_rt_trace_samples() {
        let one = Cli::try_parse_from(["monsgeek-web", "rt-trace", "9"]).unwrap();
        match one.cmd {
            Some(Cmd::RtTrace { key, repeat, interval_ms }) => {
                assert_eq!((key, repeat, interval_ms), (9, 1, 100));
            }
            _ => panic!("expected RtTrace"),
        }
        let watch = Cli::try_parse_from([
            "monsgeek-web", "rt-trace", "9", "--repeat", "20", "--interval-ms", "50",
        ]).unwrap();
        match watch.cmd {
            Some(Cmd::RtTrace { key, repeat, interval_ms }) => {
                assert_eq!((key, repeat, interval_ms), (9, 20, 50));
            }
            _ => panic!("expected RtTrace"),
        }
    }

    #[test]
    fn rt_flavour_mapping_matches_firmware_protocol() {
        assert_eq!(RtFlavourArg::Standard.mode(), 0);
        assert_eq!(RtFlavourArg::Continuous.mode(), 1);
        assert_eq!(RtFlavourArg::Relative.mode(), 2);
        assert_eq!(RtFlavourArg::label(0), "standard");
        assert_eq!(RtFlavourArg::label(1), "continuous");
        assert_eq!(RtFlavourArg::label(2), "relative");
    }
}
