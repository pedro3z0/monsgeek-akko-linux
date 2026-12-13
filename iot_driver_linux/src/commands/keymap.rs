//! Key remapping command handlers.

use super::CommandResult;
use iot_driver::key_action::KeyAction;
use iot_driver::keymap::{self, Layer};
use iot_driver::keymatrix_view::{self, ListOptions};
use iot_driver::protocol::hid;
use monsgeek_keyboard::KeyboardInterface;
use monsgeek_transport::protocol::{KeymatrixLayer, MatrixPos, Profile};

/// Resolve `[Fn+|L1+|L0+]key` using the connected board's own key table.
///
/// `KeyRef::from_str` uses the static M1 V5 TKL table, where a name can sit at a
/// different matrix position than on the board in front of the user (RShift is
/// 82 there, 76 on a 60%). The index is what gets written, so resolve it here.
fn resolve_key_pos(keyboard: &KeyboardInterface, s: &str) -> Result<(MatrixPos, Layer), String> {
    let lower = s.to_ascii_lowercase();
    let (layer, part) = if lower.starts_with("fn+") {
        (Layer::Fn, &s[3..])
    } else if lower.starts_with("l1+") {
        (Layer::Layer1, &s[3..])
    } else if lower.starts_with("l0+") {
        (Layer::Base, &s[3..])
    } else {
        (Layer::Base, s)
    };
    let idx = part
        .parse::<u8>()
        .ok()
        .map(MatrixPos::new)
        .or_else(|| keyboard.matrix_key_index(part).map(MatrixPos::new))
        .ok_or_else(|| format!("unknown key: \"{s}\""))?;
    Ok((idx, layer))
}

/// Remap a key.
///
/// `from` can include a layer prefix: `"Fn+Caps"`, `"L1+A"`, `"42"`.
/// When a layer prefix is present, it takes precedence over the `--layer` flag.
pub fn remap(keyboard: &KeyboardInterface, from: &str, to: &str, layer: Layer) -> CommandResult {
    let (key_index, parsed_layer) = match resolve_key_pos(keyboard, from) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{msg}");
            return Ok(());
        }
    };

    // If from has a layer prefix (not Base when the raw string contains "+"),
    // use that; otherwise use the --layer flag as override.
    let effective_layer = if from.contains('+') {
        parsed_layer
    } else {
        layer
    };

    let action: KeyAction = match to.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Invalid target key: {e}");
            return Ok(());
        }
    };

    let display_ref = format!(
        "{}{}",
        match effective_layer {
            Layer::Base => "",
            Layer::Layer1 => "L1+",
            Layer::Fn => "Fn+",
        },
        keyboard.matrix_key_name(key_index.into())
    );
    println!(
        "Remapping {} (index {}) to {action} on {} layer...",
        display_ref,
        key_index.get(),
        effective_layer.name()
    );
    match keymap::set_key(keyboard, key_index, effective_layer, &action) {
        Ok(()) => println!("{display_ref} remapped to {action}"),
        Err(e) => eprintln!("Failed to remap key: {e}"),
    }
    Ok(())
}

/// Reset a key to default.
///
/// `key` can include a layer prefix: `"Fn+Caps"`, `"L1+A"`.
pub fn reset_key(keyboard: &KeyboardInterface, key: &str, layer: Layer) -> CommandResult {
    let (key_index, parsed_layer) = match resolve_key_pos(keyboard, key) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{msg}");
            return Ok(());
        }
    };

    let effective_layer = if key.contains('+') {
        parsed_layer
    } else {
        layer
    };

    let display_ref = format!(
        "{}{}",
        match effective_layer {
            Layer::Base => "",
            Layer::Layer1 => "L1+",
            Layer::Fn => "Fn+",
        },
        keyboard.matrix_key_name(key_index.into())
    );
    println!(
        "Resetting {} (index {}) on {}...",
        display_ref,
        key_index.get(),
        effective_layer.name()
    );
    match keymap::reset_key(keyboard, key_index, effective_layer) {
        Ok(()) => println!("{display_ref} reset to default"),
        Err(e) => eprintln!("Failed to reset key: {e}"),
    }
    Ok(())
}

/// Swap two keys within a profile.
///
/// Only ever touches keymatrix layer 0: `swap_keys` writes through
/// `set_keymatrix(profile, .., layer: 0)`, so the read must match.
pub fn swap(
    keyboard: &KeyboardInterface,
    key1: &str,
    key2: &str,
    profile: Profile,
) -> CommandResult {
    let (key_a, _) = match resolve_key_pos(keyboard, key1) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{msg}");
            return Ok(());
        }
    };
    let (key_b, _) = match resolve_key_pos(keyboard, key2) {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("{msg}");
            return Ok(());
        }
    };

    match keyboard.get_keymatrix(profile, KeymatrixLayer::BASE, 8) {
        Ok(data) => {
            // Exchange the whole 4-byte slot, not just the usage byte: the
            // other bytes carry the binding type, modifier and macro index.
            let entry_at = |pos: monsgeek_transport::protocol::MatrixPos| -> [u8; 4] {
                let off = usize::from(pos) * 4;
                data.get(off..off + 4)
                    .and_then(|s| s.try_into().ok())
                    .unwrap_or([0, 0, 0, 0])
            };
            let (entry_a, entry_b) = (entry_at(key_a), entry_at(key_b));

            let name_a = keyboard.matrix_key_name(key_a.into());
            let name_b = keyboard.matrix_key_name(key_b.into());
            let action_a = hid::key_name(monsgeek_transport::protocol::HidUsage::new(entry_a[2]));
            let action_b = hid::key_name(monsgeek_transport::protocol::HidUsage::new(entry_b[2]));
            println!("Swapping {name_a} ({action_a}) <-> {name_b} ({action_b})...");

            match keyboard.swap_keys(profile, key_a.get(), entry_a, key_b.get(), entry_b) {
                Ok(()) => println!("Keys swapped successfully"),
                Err(e) => eprintln!("Failed to swap keys: {e}"),
            }
        }
        Err(e) => eprintln!("Failed to read current key mappings: {e}"),
    }
    Ok(())
}

/// Show per-key bindings across layers.
pub fn keymatrix(
    keyboard: &KeyboardInterface,
    layers: &[crate::cli::LayerArg],
    unset: bool,
    keys: &[iot_driver::keyclass::KeySelector],
    sys: crate::cli::SysArg,
    raw: bool,
) -> CommandResult {
    let rows = match keymap::load_key_rows(keyboard, sys.wire(), &progress_to_stderr) {
        Ok(rows) => rows,
        Err(e) => {
            clear_progress_line();
            eprintln!("Failed to read key matrix: {e}");
            return Ok(());
        }
    };
    clear_progress_line();
    // An empty selector list means "every key", which is what resolve() returns —
    // but pass it through as empty so the renderer skips the per-key filter.
    let selected = if keys.is_empty() {
        Vec::new()
    } else {
        iot_driver::keyclass::KeySelector::resolve_with(keys, |name| {
            keyboard.matrix_key_index(name).map(MatrixPos::new)
        })
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?
    };
    let opts = ListOptions {
        layers: layers.iter().map(|&l| l.into()).collect(),
        keys: selected,
        show_unset: unset,
        raw,
        precision: keyboard.get_precision().unwrap_or_default(),
    };
    print!("{}", keymatrix_view::render(&rows, &opts));
    Ok(())
}

/// Get, set, or reapply remembered hardware `Fn + WASD → Arrow keys` across Fn/OS/profile layers.
pub fn fn_arrows(keyboard: &KeyboardInterface, mode: Option<&str>) -> CommandResult {
    use iot_driver::settings::Settings;
    use keymap::FnArrowsState;

    match mode {
        None => {
            let state = keymap::fn_wasd_arrows_state(keyboard)?;
            let saved = Settings::load().fn_arrows;
            println!(
                "Fn+WASD arrows: {} (profile {}, remembered: {})",
                match state {
                    FnArrowsState::On => "on (Fn+W=Up, Fn+A=Left, Fn+S=Down, Fn+D=Right)",
                    FnArrowsState::Off => "off (default fall-through)",
                    FnArrowsState::Custom => "custom (partial or non-arrow Fn+WASD bindings)",
                },
                keyboard.active_profile().get() + 1,
                match saved {
                    Some(true) => "on",
                    Some(false) => "off",
                    None => "unset",
                },
            );
        }
        Some(m) => {
            let lower = m.to_lowercase();
            if matches!(lower.as_str(), "apply" | "reapply") {
                match keymap::ensure_remembered_fn_arrows(keyboard)? {
                    true => println!("Reapplied remembered Fn+WASD arrows across layers/profiles"),
                    false => println!(
                        "Fn+WASD arrows already up to date (remembered: {})",
                        match Settings::load().fn_arrows {
                            Some(true) => "on",
                            Some(false) => "off",
                            None => "unset",
                        }
                    ),
                }
                return Ok(());
            }
            let enable = match lower.as_str() {
                "1" | "on" | "enable" | "enabled" | "true" | "yes" => true,
                "0" | "off" | "disable" | "disabled" | "false" | "no" => false,
                other => {
                    return Err(format!(
                        "unknown mode {other:?} — use 'on', 'off', or 'apply'"
                    )
                    .into());
                }
            };
            keymap::set_fn_wasd_arrows(keyboard, enable)?;
            Settings::update(|s| s.fn_arrows = Some(enable));
            std::thread::sleep(std::time::Duration::from_millis(40));
            let verify = keymap::fn_wasd_arrows_state(keyboard)?;
            if enable {
                println!(
                    "Fn+WASD arrows enabled on profile {} and remembered (Fn+W=Up, Fn+A=Left, Fn+S=Down, Fn+D=Right)",
                    keyboard.active_profile().get() + 1
                );
                if verify != FnArrowsState::On {
                    println!("  warning: read-back reported {verify:?}");
                }
            } else {
                println!(
                    "Fn+WASD arrows disabled on profile {} and remembered (reset to fall-through)",
                    keyboard.active_profile().get() + 1
                );
                if verify != FnArrowsState::Off {
                    println!("  warning: read-back reported {verify:?}");
                }
            }
        }
    }
    Ok(())
}

/// Progress line for the paged reads behind a full key-matrix load.
///
/// Reading every table is ~70 round trips, and on BLE each carries a 150 ms settle
/// gap — long enough to look hung. Stays on one line via `\r` and only when stderr
/// is a terminal, so piped or redirected output is unchanged.
fn progress_to_stderr(stage: keymap::LoadStage) {
    use std::io::{IsTerminal, Write};
    let mut err = std::io::stderr();
    if !err.is_terminal() {
        return;
    }
    // done + 1, matching the TUI gauge: the named stage is in flight, not finished.
    let width = 20;
    let filled = (stage.done + 1) * width / stage.total;
    let _ = write!(
        err,
        "\r\x1b[2Kreading {stage} [{}{}]",
        "#".repeat(filled),
        "·".repeat(width - filled),
    );
    let _ = err.flush();
}

/// Clear the progress line once the load is done.
fn clear_progress_line() {
    use std::io::{IsTerminal, Write};
    let mut err = std::io::stderr();
    if err.is_terminal() {
        let _ = write!(err, "\r\x1b[2K");
        let _ = err.flush();
    }
}
