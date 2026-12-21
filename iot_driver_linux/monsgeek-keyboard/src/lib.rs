//! High-level keyboard interface for MonsGeek/Akko keyboards
//!
//! This crate provides a convenient API for interacting with keyboard features
//! on top of any transport layer (HID wired, dongle, Bluetooth, etc.)

pub mod error;
pub mod hid_codes;
pub mod led;
pub mod magnetism;
pub mod screen;
pub mod settings;
pub mod sync;

pub use error::KeyboardError;
pub use led::{LedMode, LedParams, RgbColor, SideLedMode};
pub use magnetism::{
    DksAction, DksBinding, DksConfig, DksPhase, KeyDepthEvent, KeyMode, KeyTriggerSettings,
    KeyTriggerSettingsDetail, MagnetismMode, ModeByte, TravelDepth, TriggerSettings,
};
pub use settings::{
    BatteryInfo, FeatureList, FirmwareVersion, KeyboardOptions, PollingRate, Precision,
    RT_STABILITY_MAX, RT_STABILITY_STEP_MS, SleepTimeSettings, os_mode_name,
};
pub use sync::list_keyboards;

pub use monsgeek_transport::protocol::ProtocolFamily;

/// Information about firmware patches applied to the keyboard
#[derive(Debug, Clone)]
pub struct PatchInfo {
    pub version: u8,
    pub capabilities: u16,
    pub name: String,
}

impl PatchInfo {
    pub fn has_led_stream(&self) -> bool {
        self.capabilities & 0x02 != 0
    }

    pub fn has_anim_engine(&self) -> bool {
        self.capabilities & 0x40 != 0
    }

    pub fn has_turbo(&self) -> bool {
        self.capabilities & (1 << 9) != 0
    }

    pub fn has_priority_scan(&self) -> bool {
        self.capabilities & (1 << 10) != 0
    }

    /// Firmware exposes a paged per-key peak-travel latch for max calibration
    /// (`GET_CAL_LATCH`, opcode 0xA3). Without it the host can only read the
    /// stock 0xFE table, which zeroes released keys.
    pub fn has_cal_latch(&self) -> bool {
        // Capability bit 11 (`cal_latch`), matching the firmware's CAPABILITIES mask.
        self.capabilities & (1 << 11) != 0
    }

    /// Firmware serves the pass-period log2 histogram on `GET_BENCH` page 1.
    pub fn has_bench_hist(&self) -> bool {
        self.capabilities & (1 << 12) != 0
    }

    /// Firmware serves edge-to-USB-IN latency counters on `GET_BENCH` page 2.
    pub fn has_bench_in_lat(&self) -> bool {
        self.capabilities & (1 << 13) != 0
    }

    /// Firmware serves the per-column scan-body max on `GET_BENCH` page 3.
    pub fn has_bench_col(&self) -> bool {
        self.capabilities & (1 << 14) != 0
    }

    /// Firmware serves per-handler cycle attribution on `GET_BENCH` page 4.
    pub fn has_bench_perf(&self) -> bool {
        self.capabilities & (1 << 15) != 0
    }
}

/// Status of a single animation definition slot.
#[derive(Debug, Clone)]
pub struct AnimDefStatus {
    pub id: DefId,
    pub num_kf: u8,
    pub flags: u8,
    pub priority: i8,
    pub key_count: u8,
    pub duration_ticks: u16,
}

impl AnimDefStatus {
    pub fn is_one_shot(&self) -> bool {
        self.flags & 0x01 != 0
    }
    pub fn is_rainbow(&self) -> bool {
        self.flags & 0x04 != 0
    }
}

/// Animation engine status from firmware query.
#[derive(Debug, Clone)]
pub struct AnimStatus {
    pub active_count: u8,
    pub frame_count: u32,
    pub overlay_active: bool,
    pub defs: Vec<AnimDefStatus>,
}

// Macro parsing
// (MacroEvent struct and parse_macro_events fn are defined after KeyboardInterface impl)

// Re-export VendorEvent and TimestampedEvent for use by consumers (TUI notification handling)
pub use monsgeek_transport::{TimestampedEvent, VendorEvent};

use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use monsgeek_transport::protocol::{
    CommandTable, DefId, INPUT_REPORT_SIZE, KeymatrixLayer, Layer, LedPos, MacroSlot, Profile,
    StripIdx, cmd, magnetism as mag_cmd,
};
use monsgeek_transport::{ChecksumType, FlowControlTransport, Transport};
// Typed commands
use monsgeek_transport::command::{
    GetFnData, GetKeyMatrixData, GetMacroData, GetMultiMagnetismData, HidCommand,
    LedParamsResponse as TransportLedParamsResponse, QueryLedParams, SetFnData, SetKeyMatrixData,
    SetMacroCommand, SetMagnetismReport, SetMultiMagnetismCommand, SetMultiMagnetismHeader,
};
use zerocopy::IntoBytes;

/// Wire step for the Mod-Tap decision time: the firmware stores `ms / 10` in a
/// single byte, so times are quantized to 10 ms (0–2550 ms).
const MODTAP_TIME_STEP_MS: u16 = 10;

/// Frame offset of the polling-rate code in SET_REPORT/GET_REPORT: `[cmd, 0, code, ...]`.
/// The byte directly after the command is reserved and stays zero — reading or writing
/// there instead makes every rate look like the 8 kHz code 0.
const POLLING_RATE_FRAME_OFFSET: usize = 2;

/// Sentinel partner index meaning "this key has no Snap-Tap pair".
///
/// NOTE: pending firmware confirmation on v407 — `0xFF` is the conventional
/// unbound marker and is out of the valid key-index range.
pub const SNAPTAP_UNBOUND: u8 = 0xFF;

/// Settle time after the final ("simple", flag=0) per-key SET_MULTI_MAGNETISM
/// write of a batch before the firmware answers GET_MULTI_MAGNETISM correctly.
/// Reading sooner returns the *whole* trigger table shifted/garbled — not just
/// the written key. Measured floor is ~200 ms; this carries margin.
const MAGNETISM_SETTLE_MS: u64 = 250;

/// Minimum window after any committed magnetism write before reading tables back
/// on `v309` firmware; reading sooner can return shifted/stale tables.
const MAGNETISM_READ_GATE: Duration = Duration::from_millis(2000);

/// Minimum window after `SET_REPORT` (0x03) before `GET_REPORT` (0x83) stops
/// echoing the previous polling rate code on `v309`.
const POLLING_RATE_READ_GATE: Duration = Duration::from_millis(400);

/// Rapid Trigger flavour opcodes — a **ry5088-flasher firmware extension** (the
/// custom open firmware at github.com/puremind/ry5088-flasher, `common/
/// vendor_proto.c`). `RT_FLAVOUR_SET` writes byte 1 = 0 (traditional RT) or
/// 1 (continuous RT, the stock CRT behaviour); `RT_FLAVOUR_GET` reads it back
/// the same way. Stock RongYuan firmware does not implement these, so on stock
/// the GET only echoes the opcode and reads back as 0.
pub const RT_FLAVOUR_SET: u8 = 0x1F;
pub const RT_FLAVOUR_GET: u8 = 0x9F;

/// Turbo mode opcodes (firmware extension, orthogonal to priority scan)
/// 0x20 SET_TURBO: 0 = off (normal scan + RGB), 1 = on (zero-jitter tight loop)
/// 0xA0 GET_TURBO: reads current turbo mode (0/1)
pub const TURBO_MODE_SET: u8 = 0x20;
pub const TURBO_MODE_GET: u8 = 0xA0;

/// Benchmark / hardware cycle profiler opcodes (firmware extension)
/// 0x22 SET_BENCH: 0 = off, 1 = on & reset accumulators
/// 0xA2 GET_BENCH: read loop & scan cycle stats from ARM DWT counter
pub const BENCH_MODE_SET: u8 = 0x22;
pub const BENCH_MODE_GET: u8 = 0xA2;

#[derive(Debug, Clone, Copy)]
pub struct BenchmarkTelemetry {
    pub enabled: bool,
    pub min_cycles: u32,
    pub max_cycles: u32,
    pub last_cycles: u32,
    pub avg_cycles: u32,
    pub sample_count: u32,
    /// Longest time spent inside one matrix-scan pass (entry to exit hook).
    pub scan_max_cycles: u32,
    /// Average time spent inside a matrix-scan pass.
    pub scan_avg_cycles: u32,
    /// Longest/average post-scan gap (period minus the previous scan body).
    pub post_max_cycles: u32,
    pub post_avg_cycles: u32,
    /// Gap from our exit hook to the stock 0x0800FB40 entry, and that routine's
    /// tail until the next scan entry.
    pub to_post_max_cycles: u32,
    pub to_post_avg_cycles: u32,
    pub post_tail_max_cycles: u32,
    pub post_tail_avg_cycles: u32,
    /// Duration of the stock post-scan routine itself (entry to main return).
    pub post_dur_max_cycles: u32,
    pub post_dur_avg_cycles: u32,
}

impl BenchmarkTelemetry {
    /// Clock used to convert DWT cycles to time.
    ///
    /// The image has no clock constant; this value was measured on the FUN60
    /// from DWT cycles over a host-timed window (216.36 MHz, see
    /// `docs/STABILITY_REVIEW.md`). Raw cycle fields are exposed so the numbers
    /// can be recomputed for another HCLK.
    pub const ASSUMED_CLOCK_HZ: f64 = 216_000_000.0;

    /// Convert cycles at [`Self::ASSUMED_CLOCK_HZ`] to microseconds (µs)
    pub fn min_us(&self) -> f64 {
        self.min_us_at(Self::ASSUMED_CLOCK_HZ)
    }
    pub fn max_us(&self) -> f64 {
        self.max_us_at(Self::ASSUMED_CLOCK_HZ)
    }
    pub fn last_us(&self) -> f64 {
        self.last_us_at(Self::ASSUMED_CLOCK_HZ)
    }
    pub fn avg_us(&self) -> f64 {
        self.avg_us_at(Self::ASSUMED_CLOCK_HZ)
    }
    pub fn jitter_us(&self) -> f64 {
        self.jitter_us_at(Self::ASSUMED_CLOCK_HZ)
    }
    pub fn freq_hz(&self) -> f64 {
        self.freq_hz_at(Self::ASSUMED_CLOCK_HZ)
    }

    // Same conversions for another HCLK, for the `--clock-mhz` override.
    pub fn min_us_at(&self, clock_hz: f64) -> f64 {
        self.min_cycles as f64 / (clock_hz / 1e6)
    }
    pub fn max_us_at(&self, clock_hz: f64) -> f64 {
        self.max_cycles as f64 / (clock_hz / 1e6)
    }
    pub fn last_us_at(&self, clock_hz: f64) -> f64 {
        self.last_cycles as f64 / (clock_hz / 1e6)
    }
    pub fn avg_us_at(&self, clock_hz: f64) -> f64 {
        self.avg_cycles as f64 / (clock_hz / 1e6)
    }
    pub fn jitter_us_at(&self, clock_hz: f64) -> f64 {
        (self.max_cycles.saturating_sub(self.min_cycles)) as f64 / (clock_hz / 1e6)
    }
    pub fn freq_hz_at(&self, clock_hz: f64) -> f64 {
        if self.avg_cycles > 0 {
            clock_hz / self.avg_cycles as f64
        } else {
            0.0
        }
    }
    /// Longest matrix-scan body in µs (compare with [`Self::max_us_at`]).
    pub fn scan_max_us_at(&self, clock_hz: f64) -> f64 {
        self.scan_max_cycles as f64 / (clock_hz / 1e6)
    }
    /// Average matrix-scan body in µs.
    pub fn scan_avg_us_at(&self, clock_hz: f64) -> f64 {
        self.scan_avg_cycles as f64 / (clock_hz / 1e6)
    }
    /// Longest post-scan gap in µs.
    pub fn post_max_us_at(&self, clock_hz: f64) -> f64 {
        self.post_max_cycles as f64 / (clock_hz / 1e6)
    }
    /// Average post-scan gap in µs.
    pub fn post_avg_us_at(&self, clock_hz: f64) -> f64 {
        self.post_avg_cycles as f64 / (clock_hz / 1e6)
    }
}

/// Edge-to-USB-IN latency counters from `GET_BENCH` page 2.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InLatency {
    /// Per-endpoint maximum, in DWT cycles.
    pub ep_max_cycles: [u32; 8],
    /// Average cycles from a press edge to the EP1 IN completion.
    pub avg_cycles: u32,
    pub samples: u32,
    /// Press edges timestamped (some may not have an EP1 completion yet).
    pub edges: u32,
    pub last_ep: u32,
}

/// Per-handler cycle attribution from `GET_BENCH` page 4.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandlerPerf {
    pub max_cycles: [u32; 5],
    pub avg_cycles: [u32; 5],
    pub samples: [u32; 5],
}

impl HandlerPerf {
    /// Handler order on the wire.
    pub const NAMES: [&'static str; 5] =
        ["ADC filter", "RT eval", "SnapTap eval", "Watchdog", "Recorder"];
}

/// ISR brackets and the HCLK the firmware computed from its clock registers
/// (`GET_BENCH` page 5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IsrPerf {
    /// HCLK in Hz as decoded by the stock clock routine.
    pub hclk_hz: u32,
    pub usb_max_cycles: u32,
    pub usb_avg_cycles: u32,
    pub usb_samples: u32,
    /// Wait from the first newly pressed key to the next 200 Hz post tick.
    pub post_wait_max_cycles: u32,
    pub post_wait_avg_cycles: u32,
    pub post_wait_samples: u32,
    /// USB IN bracket entries, and how often a post-wait was armed.
    pub usb_entries: u32,
    pub pending_arms: u32,
    /// Press->IN completion split by whether the edge happened inside the
    /// 200 Hz post-scan routine.
    pub post_edge_max_cycles: u32,
    pub post_edge_avg_cycles: u32,
    pub post_edge_samples: u32,
    pub direct_edge_max_cycles: u32,
    pub direct_edge_avg_cycles: u32,
    pub direct_edge_samples: u32,
}

/// Full actuation-crossing -> EP1 IN completion counters (`GET_BENCH` page 7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdgeToIn {
    pub max_cycles: u32,
    pub avg_cycles: u32,
    pub samples: u32,
}

/// Priority scan opcodes (firmware extension)
/// 0x21 SET_PRIORITY_MASK: mode byte (0=off, 1=FPS/WASD, 2=MOBA, 3=custom 5-key list, 4=dynamic auto-5, 0xFF=mask) + 8-byte LE payload
/// 0xA1 GET_PRIORITY_MASK: reads mode byte + 8-byte LE active mask
pub const PRIORITY_MASK_SET: u8 = 0x21;
pub const PRIORITY_MASK_GET: u8 = 0xA1;


/// High-level keyboard interface using any transport
///
/// Provides convenient methods for keyboard features like LED control,
/// key mapping, trigger settings, etc.
pub struct KeyboardInterface {
    transport: Arc<FlowControlTransport>,
    key_count: u8,
    has_magnetism: bool,
    /// Key names indexed by matrix position. Empty string = no physical key at that position.
    matrix_key_names: Vec<String>,
    /// Factory HID keycode per matrix position, from the device database. Empty when
    /// unknown, in which case callers fall back to deriving it from the position name.
    matrix_defaults: Vec<u8>,
    /// Matrix positions that are non-analog (GPIO/encoder, not magnetic switches).
    non_analog_positions: Vec<u8>,
    /// Polling rates this model accepts, from the device database.
    /// Empty means unknown, in which case no restriction is applied.
    polling_rates: Vec<u16>,
    /// Full travel in millimetres from the device database (vendor
    /// `travelSetting.travel.max`), when the model defines it. Overrides the
    /// per-device-id fallback in [`Self::max_travel_mm`].
    travel_max_mm: Option<f32>,
    /// Profile every keymatrix / Fn read and write operates on.
    ///
    /// Resolved at connect from the board's own active profile, or forced by the
    /// caller. Keeping it here rather than passing it per call means a keymap read
    /// and the write that follows it can't disagree. Atomic because the interface is
    /// shared behind an `Arc` and the profile changes mid-session when the user
    /// switches profiles.
    active_profile: AtomicU8,
    /// Command table for the active protocol family. The `ProtocolFamily` itself
    /// is not kept — it is only ever consulted to pick this table.
    commands: &'static CommandTable,
    /// Last committed magnetism write timestamp (`v309` stale-table read gate).
    last_mag_commit: Mutex<Option<Instant>>,
    /// Last `SET_REPORT` polling-rate write timestamp (`v309` 400 ms read lag).
    last_rate_write: Mutex<Option<Instant>>,
    /// How many consumers currently want depth reporting. The firmware has a
    /// single on/off switch, so the last one off must not disable it while
    /// another (web monitor, gamepad, analog SDK) is still reading.
    depth_users: AtomicU32,
    /// Serializes the refcount change and the enable/disable report, so a
    /// concurrent start cannot enable the stream after the last stop disabled
    /// it (or vice versa).
    depth_lock: std::sync::Mutex<()>,
}

/// Userpic flash slots: the firmware keeps them in one 2 KB sector at 384 bytes each.
const USERPIC_SLOTS: u8 = 5;

/// RGB bytes a userpic carries — one triple for each of the 126 matrix positions
/// (21 columns × 6 rows) the SET_USERPIC pages cover.
pub const USERPIC_BYTES: usize = 126 * 3;

fn check_userpic_slot(slot: u8) -> Result<(), KeyboardError> {
    if slot < USERPIC_SLOTS {
        Ok(())
    } else {
        Err(KeyboardError::InvalidParameter(format!(
            "Userpic slot must be 0-{}",
            USERPIC_SLOTS - 1
        )))
    }
}

/// Which config to write into DKS slot 0.
///
/// Slot 0 doubles as keymatrix layer 0 — the key's *base* output once it leaves DKS
/// mode — and the base layer has no ROM fallback, so writing it empty silences the
/// key. When the caller leaves slot 0 empty, keep whatever the key emits today.
fn resolve_slot0(requested: [u8; 4], current: [u8; 4]) -> [u8; 4] {
    if requested == [0; 4] {
        current
    } else {
        requested
    }
}

impl KeyboardInterface {
    /// Create a new keyboard interface
    ///
    /// # Arguments
    /// * `transport` - Flow-controlled transport layer
    /// * `key_count` - Number of keys on the keyboard
    /// * `has_magnetism` - Whether the keyboard has Hall Effect switches
    /// * `protocol` - Protocol family (RY5088 or YiChip)
    pub fn new(
        transport: Arc<FlowControlTransport>,
        key_count: u8,
        has_magnetism: bool,
        protocol: ProtocolFamily,
    ) -> Self {
        Self {
            transport,
            key_count,
            has_magnetism,
            matrix_key_names: Vec::new(),
            matrix_defaults: Vec::new(),
            non_analog_positions: Vec::new(),
            polling_rates: Vec::new(),
            travel_max_mm: None,
            active_profile: AtomicU8::new(0),
            commands: protocol.commands(),
            last_mag_commit: Mutex::new(None),
            last_rate_write: Mutex::new(None),
            depth_users: AtomicU32::new(0),
            depth_lock: std::sync::Mutex::new(()),
        }
    }

    fn record_write(slot: &Mutex<Option<Instant>>) {
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(Instant::now());
        }
    }

    fn wait_since(slot: &Mutex<Option<Instant>>, min_wait: Duration) {
        let elapsed = slot
            .lock()
            .ok()
            .and_then(|guard| guard.map(|t| t.elapsed()));
        if let Some(el) = elapsed
            && el < min_wait
        {
            std::thread::sleep(min_wait - el);
        }
    }

    /// Set the profile that keymatrix and Fn operations target.
    ///
    /// Does not switch the keyboard — see [`set_profile`](Self::set_profile) for that.
    /// This selects which profile's stored keymap is read and written.
    pub fn set_active_profile(&self, profile: Profile) {
        self.active_profile.store(profile.get(), Ordering::Relaxed);
    }

    /// Profile that keymatrix and Fn operations target.
    pub fn active_profile(&self) -> Profile {
        Profile::try_from(self.active_profile.load(Ordering::Relaxed)).unwrap_or_default()
    }

    /// Usable travel range for trigger settings, in millimetres.
    ///
    /// The FUN60 Pro's Akko Glare switch is a 3.4 mm-travel part and the vendor
    /// driver caps actuation at 3.4 mm. Accepting 4.0 mm there lets a key be
    /// configured beyond the point it can physically reach (it would never
    /// actuate). Other boards keep the protocol's 4.0 mm maximum.
    pub fn max_travel_mm(&self) -> f32 {
        if let Some(mm) = self.travel_max_mm {
            return mm;
        }
        match self.get_device_id() {
            Ok(2304) => 3.4,
            _ => 4.0,
        }
    }

    /// Set the full travel from the device database. The vendor records it as
    /// `travelSetting.travel.max` per model, which is more reliable than the
    /// per-device-id fallback (most boards are not 4.0 mm).
    pub fn set_max_travel_mm(&mut self, mm: f32) {
        if mm.is_finite() && mm > 0.0 {
            self.travel_max_mm = Some(mm);
        }
    }

    /// Pages this interface has read, for progress reporting.
    ///
    /// Sample it either side of a long paged load to show how far along it is —
    /// see [`FlowControlTransport::pages_read`].
    pub fn pages_read(&self) -> u64 {
        self.transport.pages_read()
    }

    /// Set matrix key names from a device profile.
    pub fn set_matrix_key_names(&mut self, names: Vec<String>) {
        self.matrix_key_names = names;
    }

    /// Set the factory keycode per matrix position from the device database.
    pub fn set_matrix_defaults(&mut self, defaults: Vec<u8>) {
        self.matrix_defaults = defaults;
    }

    /// Factory HID keycode for a matrix position, or `None` when this device's
    /// layout is not in the database.
    ///
    /// Deriving it from the position's name only works when the board matches the
    /// generic matrix; boards that differ (the Womier SK75 has LMeta where the
    /// generic table has LAlt) need their own table, or every such key reads as
    /// customised.
    pub fn matrix_default(&self, position: usize) -> Option<u8> {
        self.matrix_defaults
            .get(position)
            .copied()
            .filter(|&c| c != 0)
    }

    /// Get the display name for a matrix position.
    /// Returns empty string for positions with no physical key.
    pub fn matrix_key_name(&self, position: usize) -> &str {
        self.matrix_key_names
            .get(position)
            .map(|s| s.as_str())
            .unwrap_or("")
    }

    /// Find a matrix position by the name of the key sitting there.
    ///
    /// Case-insensitive, and matched against *this board's* names rather than
    /// the generic table in `monsgeek_transport::protocol::matrix`: that table
    /// is the M1 V5 TKL layout, which agrees with a 60% board through the alpha
    /// block and then diverges (`RShift` is 82 there, 76 on a FUN60 Pro), so a
    /// lookup that trusted it would address the wrong key. Gaps and unnamed
    /// positions never match.
    ///
    /// A board with no name table at all (nothing in the device database) falls
    /// back to the generic table: names are all we have there, and refusing
    /// every one of them would make the commands unusable rather than merely
    /// approximate. The fallback is deliberately per-*board*, not per-key — a
    /// board that names its keys never mixes the two layouts.
    pub fn matrix_key_index(&self, name: &str) -> Option<u8> {
        let want = name.trim();
        if want.is_empty() {
            return None;
        }
        if self
            .matrix_key_names
            .iter()
            .any(|n| !n.is_empty() && n != "?")
        {
            return self
                .matrix_key_names
                .iter()
                .position(|n| !n.is_empty() && n != "?" && n.eq_ignore_ascii_case(want))
                .and_then(|i| u8::try_from(i).ok());
        }
        monsgeek_transport::protocol::matrix::key_index_from_name(want).map(|p| p.get())
    }

    /// Set non-analog matrix positions (GPIO/encoder keys that can't be calibrated).
    pub fn set_non_analog_positions(&mut self, positions: Vec<u8>) {
        self.non_analog_positions = positions;
    }

    /// Restrict which polling rates may be set, capping at the model's maximum.
    /// Leave unset for devices missing from the database to keep them unrestricted.
    pub fn set_polling_rates(&mut self, rates: Vec<u16>) {
        self.polling_rates = rates;
    }

    /// Check if a matrix position is non-analog (GPIO/encoder, not a magnetic switch).
    pub fn is_non_analog(&self, position: usize) -> bool {
        self.non_analog_positions.contains(&(position as u8))
    }

    /// Get the matrix size (number of positions including empty slots).
    /// Uses matrix_key_names length if populated, otherwise falls back to key_count.
    pub fn matrix_size(&self) -> usize {
        if self.matrix_key_names.is_empty() {
            self.key_count as usize
        } else {
            self.matrix_key_names.len()
        }
    }

    /// Open a specific discovered device with metadata from the device database.
    pub fn open_device(
        device: &monsgeek_transport::DiscoveredDevice,
        key_count: u8,
        has_magnetism: bool,
        protocol: ProtocolFamily,
    ) -> Result<Self, KeyboardError> {
        let transport = monsgeek_transport::open_device_sync(device)?;
        Ok(Self::new(transport, key_count, has_magnetism, protocol))
    }

    /// Get the underlying transport
    pub fn transport(&self) -> &Arc<FlowControlTransport> {
        &self.transport
    }

    /// How many matrix positions to scan, i.e. one past the highest position the
    /// board uses.
    ///
    /// **Not** the number of keys. The matrix is sparse: it has gaps, and on this
    /// family the tail holds an encoder and a couple of pseudo-entries. Callers walk
    /// `0..matrix_positions()` and filter by name — see `keymap::build_key_rows` or
    /// `commands::triggers::calibrate`. For a count to show a user, take the named
    /// or analog positions from the matrix database instead.
    pub fn matrix_positions(&self) -> u8 {
        self.key_count
    }

    /// Check if keyboard has magnetism (Hall Effect) support
    pub fn has_magnetism(&self) -> bool {
        self.has_magnetism
    }

    /// Check if using wireless transport
    pub fn is_wireless(&self) -> bool {
        self.transport.device_info().is_wireless()
    }

    /// Check if connected via dongle
    pub fn is_dongle(&self) -> bool {
        self.transport.device_info().is_dongle()
    }

    // === Device Info ===

    /// Get device ID (unique identifier), retrying once on a transient zeroed frame.
    pub fn get_device_id(&self) -> Result<u32, KeyboardError> {
        for attempt in 0..2 {
            let resp = self
                .transport
                .query_command(cmd::GET_USB_VERSION, &[], ChecksumType::Bit7)?;

            if resp.len() < 5 || resp[0] != cmd::GET_USB_VERSION {
                return Err(KeyboardError::UnexpectedResponse(
                    "Invalid device ID response".into(),
                ));
            }

            let device_id = u32::from_le_bytes([resp[1], resp[2], resp[3], resp[4]]);
            if device_id != 0 || attempt == 1 {
                return Ok(device_id);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        unreachable!()
    }

    /// Get firmware version, retrying once if a stale frame yields version 0.
    pub fn get_version(&self) -> Result<FirmwareVersion, KeyboardError> {
        for attempt in 0..2 {
            // Use GET_USB_VERSION which returns device_id and version
            let resp = self
                .transport
                .query_command(cmd::GET_USB_VERSION, &[], ChecksumType::Bit7)?;

            if resp.len() < 9 || resp[0] != cmd::GET_USB_VERSION {
                return Err(KeyboardError::UnexpectedResponse(
                    "Invalid version response".into(),
                ));
            }

            // GET_USB_VERSION response (after report ID stripped):
            // [0] = cmd echo, [1..5] = device_id, [7..9] = version
            let raw = u16::from_le_bytes([resp[7], resp[8]]);
            if raw != 0 || attempt == 1 {
                return Ok(FirmwareVersion::new(raw));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        unreachable!()
    }

    /// Get battery info (dongle/wireless only)
    ///
    /// For dongle connections, this sends F7 to refresh and reads the cached
    /// value from feature report 0x05. For wired connections, returns full battery.
    pub fn get_battery(&self) -> Result<BatteryInfo, KeyboardError> {
        let (level, online, idle) = self.transport.get_battery_status()?;
        Ok(BatteryInfo {
            level,
            online,
            charging: false, // Not available via dongle protocol
            idle,
        })
    }

    // === LED Control ===

    /// Read the master LED switch (`0x85`).
    ///
    /// The wire value is inverted: `0` means the LEDs are on (verified on the
    /// FUN60 Pro, whose LEDs are lit while the reply is 0). Returns `true`
    /// when the LEDs are on.
    pub fn get_led_on(&self) -> Result<bool, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_LEDONOFF, &[], ChecksumType::Bit7)?;
        if resp.len() < 2 || resp[0] != cmd::GET_LEDONOFF {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid LED on/off response".into(),
            ));
        }
        Ok(resp[1] == 0)
    }

    /// Set the master LED switch (`0x05`), using the same inverted encoding.
    pub fn set_led_on(&self, on: bool) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_LEDONOFF,
            &[u8::from(!on)],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Get current LED parameters
    pub fn get_led_params(&self) -> Result<LedParams, KeyboardError> {
        let resp: TransportLedParamsResponse = self.transport.query(&QueryLedParams::default())?;
        Ok(LedParams::from_transport_response(&resp))
    }

    /// Set LED mode
    pub fn set_led_mode(&self, mode: LedMode) -> Result<(), KeyboardError> {
        let mut params = self.get_led_params()?;
        params.mode = mode;
        self.set_led_params(&params)
    }

    /// Set LED parameters
    pub fn set_led_params(&self, params: &LedParams) -> Result<(), KeyboardError> {
        self.transport.send(&params.to_transport_cmd())?;
        Ok(())
    }

    // === Settings ===

    /// Get the profile the keyboard is currently switched to.
    pub fn get_profile(&self) -> Result<Profile, KeyboardError> {
        let cmd = self.commands.get_profile;
        let resp = self.transport.query_command(cmd, &[], ChecksumType::Bit7)?;
        if resp.is_empty() || resp[0] != cmd {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid profile response".into(),
            ));
        }
        Profile::try_from(resp[1]).map_err(KeyboardError::InvalidParameter)
    }

    /// Switch the keyboard to a profile.
    pub fn set_profile(&self, profile: Profile) -> Result<(), KeyboardError> {
        self.transport.send_command(
            self.commands.set_profile,
            &[profile.get()],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Get polling rate (RY5088-only, uses GET_REPORT)
    pub fn get_polling_rate(&self) -> Result<PollingRate, KeyboardError> {
        Self::wait_since(&self.last_rate_write, POLLING_RATE_READ_GATE);
        let cmd_byte = self.commands.get_report.ok_or_else(|| {
            KeyboardError::NotSupported("Polling rate not available on this device".into())
        })?;
        let resp = self
            .transport
            .query_command(cmd_byte, &[], ChecksumType::Bit7)?;
        if resp.len() < POLLING_RATE_FRAME_OFFSET + 1 || resp[0] != cmd_byte {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid polling rate response".into(),
            ));
        }
        let code = resp[POLLING_RATE_FRAME_OFFSET];
        PollingRate::from_protocol(code).ok_or_else(|| {
            KeyboardError::UnexpectedResponse(format!("Unknown polling rate: 0x{code:02X}"))
        })
    }

    /// Set polling rate (RY5088-only, uses SET_REPORT)
    pub fn set_polling_rate(&self, rate: PollingRate) -> Result<(), KeyboardError> {
        let cmd_byte = self.commands.set_report.ok_or_else(|| {
            KeyboardError::NotSupported("Polling rate not available on this device".into())
        })?;
        let hz = rate.to_hz();
        if !self.polling_rates.is_empty() && !self.polling_rates.contains(&hz) {
            let max = self.polling_rates.iter().max().copied().unwrap_or(0);
            return Err(KeyboardError::NotSupported(format!(
                "{hz} Hz is above this device's maximum of {max} Hz"
            )));
        }
        // Payload starts one byte after the command, so pad to reach the code's slot.
        self.transport
            .send_command(cmd_byte, &[0, rate as u8], ChecksumType::Bit7)?;
        Self::record_write(&self.last_rate_write);
        Ok(())
    }

    // === Debounce ===

    /// Get debounce time in milliseconds
    pub fn get_debounce(&self) -> Result<u8, KeyboardError> {
        let cmd_byte = self.commands.get_debounce;
        let resp = self
            .transport
            .query_command(cmd_byte, &[], ChecksumType::Bit7)?;
        if resp.is_empty() || resp[0] != cmd_byte {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid debounce response".into(),
            ));
        }
        Ok(resp[1])
    }

    /// Set debounce time in milliseconds (0-50)
    pub fn set_debounce(&self, ms: u8) -> Result<(), KeyboardError> {
        if ms > 50 {
            return Err(KeyboardError::InvalidParameter(
                "Debounce must be 0-50ms".into(),
            ));
        }
        self.transport
            .send_command(self.commands.set_debounce, &[ms], ChecksumType::Bit7)?;
        Ok(())
    }

    // === Sleep ===

    /// Get sleep time settings for all wireless modes (RY5088-only)
    ///
    /// Returns idle and deep sleep timeouts for both Bluetooth and 2.4GHz.
    /// All values are in seconds.
    pub fn get_sleep_time(&self) -> Result<SleepTimeSettings, KeyboardError> {
        let cmd_byte = self.commands.get_sleeptime.ok_or_else(|| {
            KeyboardError::NotSupported("Sleep time not available on this device".into())
        })?;
        let resp = self
            .transport
            .query_command(cmd_byte, &[], ChecksumType::Bit7)?;
        if resp.len() < 16 || resp[0] != cmd_byte {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid sleep time response".into(),
            ));
        }
        Ok(SleepTimeSettings {
            idle_bt: u16::from_le_bytes([resp[8], resp[9]]),
            idle_24g: u16::from_le_bytes([resp[10], resp[11]]),
            deep_bt: u16::from_le_bytes([resp[12], resp[13]]),
            deep_24g: u16::from_le_bytes([resp[14], resp[15]]),
        })
    }

    /// Set sleep time settings for all wireless modes (RY5088-only)
    ///
    /// Sets idle and deep sleep timeouts for both Bluetooth and 2.4GHz.
    /// All values are in seconds. Set to 0 to disable a particular timeout.
    pub fn set_sleep_time(&self, settings: &SleepTimeSettings) -> Result<(), KeyboardError> {
        let cmd_byte = self.commands.set_sleeptime.ok_or_else(|| {
            KeyboardError::NotSupported("Sleep time not available on this device".into())
        })?;
        // Build data with same layout as SetSleepTime::to_data()
        let mut data = vec![0u8; 15];
        data[7..9].copy_from_slice(&settings.idle_bt.to_le_bytes());
        data[9..11].copy_from_slice(&settings.idle_24g.to_le_bytes());
        data[11..13].copy_from_slice(&settings.deep_bt.to_le_bytes());
        data[13..15].copy_from_slice(&settings.deep_24g.to_le_bytes());
        self.transport
            .send_command(cmd_byte, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    // === Keyboard Options ===

    /// Get keyboard options (OS mode, Fn layer, etc.)
    pub fn get_kb_options(&self) -> Result<KeyboardOptions, KeyboardError> {
        let cmd_byte = self.commands.get_kboption.ok_or_else(|| {
            KeyboardError::NotSupported("KB options not available on this device".into())
        })?;
        let resp = self
            .transport
            .query_command(cmd_byte, &[], ChecksumType::Bit7)?;

        if resp.len() < 6 || resp[0] != cmd_byte {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid KB options response".into(),
            ));
        }

        Ok(KeyboardOptions::from_bytes(&resp[1..]))
    }

    /// Set keyboard options
    pub fn set_kb_options(&self, options: &KeyboardOptions) -> Result<(), KeyboardError> {
        let cmd_byte = self.commands.set_kboption.ok_or_else(|| {
            KeyboardError::NotSupported("KB options not available on this device".into())
        })?;
        self.transport
            .send_command(cmd_byte, &options.to_bytes(), ChecksumType::Bit7)?;

        Ok(())
    }

    /// Read the "auto-detect operating system" setting (`0x97`).
    pub fn get_auto_os(&self) -> Result<bool, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_AUTOOS_EN, &[], ChecksumType::Bit7)?;
        if resp.len() < 2 || resp[0] != cmd::GET_AUTOOS_EN {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid auto-OS response".into(),
            ));
        }
        Ok(resp[1] == 1)
    }

    /// Enable or disable automatic OS detection (`0x17`).
    pub fn set_auto_os(&self, enabled: bool) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_AUTOOS_EN,
            &[u8::from(enabled)],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Read the global magnetic response preset (`0x9D`).
    ///
    /// Distinct from per-key trigger data: the vendor UI presents these as
    /// Comfort / Sensitive / Gaming / Custom profiles for the Hall curve.
    pub fn get_magnetism_mode(&self) -> Result<MagnetismMode, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_KEY_MAGNETISM_MODE, &[], ChecksumType::Bit7)?;
        if resp.len() < 2 || resp[0] != cmd::GET_KEY_MAGNETISM_MODE {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid magnetism mode response".into(),
            ));
        }
        MagnetismMode::from_u8(resp[1]).ok_or_else(|| {
            KeyboardError::UnexpectedResponse(format!("Unknown magnetism mode {}", resp[1]))
        })
    }

    /// Select the global magnetic response preset (`0x1D`).
    pub fn set_magnetism_mode(&self, mode: MagnetismMode) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_KEY_MAGNETISM_MODE,
            &[mode.to_u8()],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    // === Feature List ===

    /// Get device feature list (precision, capabilities)
    pub fn get_feature_list(&self) -> Result<FeatureList, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_FEATURE_LIST, &[], ChecksumType::Bit7)?;

        if resp.is_empty() || resp[0] != cmd::GET_FEATURE_LIST {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid feature list response".into(),
            ));
        }

        Ok(FeatureList::from_bytes(&resp[1..]))
    }

    /// Get precision level for travel/trigger settings
    ///
    /// This method tries to get precision from the feature list first.
    /// If the keyboard doesn't support the feature list command (returns invalid response),
    /// it falls back to inferring precision from the firmware version.
    ///
    /// This is the recommended way to get precision - consumers should use this
    /// instead of calling get_feature_list() or get_version() directly for precision.
    pub fn get_precision(&self) -> Result<settings::Precision, KeyboardError> {
        // Try feature list first
        if let Ok(features) = self.get_feature_list()
            && let Some(precision) = features.precision()
        {
            return Ok(precision);
        }

        // Fall back to firmware version
        let version = self.get_version()?;
        Ok(version.precision())
    }

    // === Side LED (Sidelight) ===

    /// Read the side strip with its own mode enum and raw option byte.
    ///
    /// Returns `(mode, brightness, speed, option, color)`. `option` packs the
    /// effect option in the high nibble and dazzle in the low nibble.
    pub fn get_side_led_raw(
        &self,
    ) -> Result<(SideLedMode, u8, u8, u8, RgbColor), KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_SLEDPARAM, &[], ChecksumType::Bit7)?;
        if resp.len() < 8 || resp[0] != cmd::GET_SLEDPARAM {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid side LED params response".into(),
            ));
        }
        Ok((
            SideLedMode::from_u8(resp[1]).unwrap_or_default(),
            resp[3],
            resp[2], // side speed is NOT inverted
            resp[4],
            RgbColor::new(resp[5], resp[6], resp[7]),
        ))
    }

    /// Write the side strip using its compact mode enum.
    pub fn set_side_led_raw(
        &self,
        mode: SideLedMode,
        brightness: u8,
        speed: u8,
        option: u8,
        color: RgbColor,
    ) -> Result<(), KeyboardError> {
        let data = [
            mode.to_u8(),
            speed.min(led::SPEED_MAX),
            brightness.min(led::BRIGHTNESS_MAX),
            option,
            color.r,
            color.g,
            color.b,
        ];
        self.transport
            .send_command(cmd::SET_SLEDPARAM, &data, ChecksumType::Bit8)?;
        Ok(())
    }

    /// Get side LED parameters
    pub fn get_side_led_params(&self) -> Result<LedParams, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_SLEDPARAM, &[], ChecksumType::Bit7)?;

        if resp.len() < 8 || resp[0] != cmd::GET_SLEDPARAM {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid side LED params response".into(),
            ));
        }

        // Protocol format: [cmd, mode, speed, brightness, option, r, g, b]
        // Note: Side LED speed is NOT inverted (unlike main LED)
        Ok(LedParams {
            mode: LedMode::from_u8(resp[1]).unwrap_or(LedMode::Off),
            speed: resp[2],
            brightness: resp[3],
            color: RgbColor::new(resp[5], resp[6], resp[7]),
            direction: resp.get(4).copied().unwrap_or(0), // Option byte (dazzle info)
        })
    }

    /// Set side LED parameters
    pub fn set_side_led_params(&self, params: &LedParams) -> Result<(), KeyboardError> {
        // Protocol format: [mode, speed, brightness, option, r, g, b]
        // Note: Side LED speed is NOT inverted (unlike main LED)
        let data = [
            params.mode as u8,
            params.speed.min(led::SPEED_MAX),
            params.brightness.min(led::BRIGHTNESS_MAX),
            params.direction, // Option byte (dazzle info)
            params.color.r,
            params.color.g,
            params.color.b,
        ];

        self.transport
            .send_command(cmd::SET_SLEDPARAM, &data, ChecksumType::Bit8)?;

        Ok(())
    }

    // === Per-Key RGB ===

    /// Set all keys to a single color (for per-key RGB mode)
    pub fn set_all_keys_color(&self, color: RgbColor, led_layer: u8) -> Result<(), KeyboardError> {
        let colors = vec![(color.r, color.g, color.b); self.matrix_size()];
        self.set_per_key_colors_to_layer(&colors, led_layer)
    }

    // === Userpic (Flash-Based Per-Key Colors, Mode 13) ===

    /// Upload a userpic to a flash slot (0-4).
    ///
    /// `data` holds one RGB triple per matrix position (column-major, `col * 6 + row`),
    /// at most [`USERPIC_BYTES`] of it; the rest of the slot is written black.
    ///
    /// Sent as SET_USERPIC pages of 56 bytes, the last one short (42 bytes).
    pub fn upload_userpic(&self, slot: u8, data: &[u8]) -> Result<(), KeyboardError> {
        let cmd_byte = self.commands.set_userpic.ok_or_else(|| {
            KeyboardError::NotSupported("User pictures not available on this device".into())
        })?;
        check_userpic_slot(slot)?;
        if data.len() > USERPIC_BYTES {
            return Err(KeyboardError::InvalidParameter(format!(
                "Userpic data is {} bytes, a slot holds {USERPIC_BYTES}",
                data.len()
            )));
        }
        let mut slot_data = [0u8; USERPIC_BYTES];
        slot_data[..data.len()].copy_from_slice(data);

        const PAGE_SIZE: usize = 56;
        let last_page = USERPIC_BYTES.div_ceil(PAGE_SIZE) - 1;
        for (page, chunk) in slot_data.chunks(PAGE_SIZE).enumerate() {
            // [slot, 0xFF, page, data_size, last_flag, 0, 0, rgb...]
            let mut payload = vec![
                slot,
                0xFF,
                page as u8,
                chunk.len() as u8,
                u8::from(page == last_page),
                0,
                0,
            ];
            payload.extend_from_slice(chunk);
            self.transport
                .send_command(cmd_byte, &payload, ChecksumType::Bit7)?;

            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        Ok(())
    }

    /// Download a userpic from a flash slot (0-4).
    ///
    /// Returns [`USERPIC_BYTES`] bytes in the layout [`upload_userpic`](Self::upload_userpic)
    /// takes. Uses the GET_USERPIC (0x8C) block read protocol.
    pub fn download_userpic(&self, slot: u8) -> Result<Vec<u8>, KeyboardError> {
        let cmd_byte = self.commands.get_userpic.ok_or_else(|| {
            KeyboardError::NotSupported("User pictures not available on this device".into())
        })?;
        check_userpic_slot(slot)?;

        let mut data = Vec::with_capacity(USERPIC_BYTES.next_multiple_of(INPUT_REPORT_SIZE));
        for block in 0..USERPIC_BYTES.div_ceil(INPUT_REPORT_SIZE) as u8 {
            let query = [slot, 0xFF, block];
            let resp = self.transport.query_page(
                cmd_byte,
                &query,
                ChecksumType::Bit7,
                INPUT_REPORT_SIZE,
            )?;
            data.extend_from_slice(&resp);
        }

        data.truncate(USERPIC_BYTES);
        Ok(data)
    }

    // === Screen / TFT ===

    /// Handshake before a screen write: the vendor app issues the matching
    /// GET command with the frame header, data length and rectangle, and
    /// expects the device to answer `1`. The rectangle is
    /// `(left, top, right, bottom)` with right/bottom exclusive (width/height).
    pub fn prepare_screen_frame(
        &self,
        mode: crate::screen::ScreenColorMode,
        current_frame: u8,
        frame_num: u8,
        frame_delay: u8,
        data_len: usize,
        rect: (u16, u16, u16, u16),
    ) -> Result<bool, KeyboardError> {
        let (cmd_byte, data) = crate::screen::encode_prepare_request(
            mode,
            current_frame,
            frame_num,
            frame_delay,
            data_len,
            rect,
        );
        let resp = self
            .transport
            .query_command(cmd_byte, &data, ChecksumType::Bit7)?;
        Ok(resp.get(1).copied().unwrap_or(0) == 1)
    }

    /// Upload one screen frame (16- or 24-bit image) as the vendor's 56-byte
    /// pages. Returns how many pages were sent.
    ///
    /// `data` is one raw frame in row-major pixel order (`w * h * bpp` bytes);
    /// `frame_num` is the animation length and `frame_delay` its per-frame
    /// delay. The device's own `screen` metadata supplies the geometry.
    pub fn write_screen_frame(
        &self,
        mode: crate::screen::ScreenColorMode,
        data: &[u8],
        current_frame: u8,
        frame_num: u8,
        frame_delay: u8,
    ) -> Result<usize, KeyboardError> {
        let pages = crate::screen::encode_screen_pages(
            mode,
            data,
            current_frame,
            frame_num,
            frame_delay,
        );
        let count = pages.len();
        for page in pages {
            self.transport.send_command_with_delay(
                page.command,
                &page.to_command_data(),
                ChecksumType::Bit7,
                2,
            )?;
        }
        Ok(count)
    }

    /// Set the screen's clock. Fields are written at the vendor offsets.
    pub fn set_oled_clock(
        &self,
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<(), KeyboardError> {
        let data = crate::screen::encode_oled_clock(year, month, day, hour, minute, second)
            .map_err(KeyboardError::InvalidParameter)?;
        self.transport
            .send_command(cmd::SET_OLED_CLOCK, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    /// Write the host system-info fields the OLED can display (`0x22`).
    pub fn set_oled_sysinfo(
        &self,
        info: &crate::screen::OledSysInfo,
    ) -> Result<(), KeyboardError> {
        let data = crate::screen::encode_oled_sysinfo(info);
        self.transport
            .send_command(cmd::SET_OLED_OPTION, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    /// Toggle the OLED language switch (`0x27`, one byte).
    pub fn set_oled_language(&self, enabled: bool) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_OLED_LANGUAGE,
            &[u8::from(enabled)],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Read the OLED/TFT firmware version (`0xAD`, u16 LE).
    pub fn get_oled_version(&self) -> Result<u16, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd::GET_OLED_VERSION, &[], ChecksumType::Bit7)?;
        if resp.len() < 3 || resp[0] != cmd::GET_OLED_VERSION {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid OLED version response".into(),
            ));
        }
        Ok(u16::from_le_bytes([resp[1], resp[2]]))
    }

    // === Magnetism / Hall Effect ===

    /// Start magnetism (key depth) reporting.
    ///
    /// Reference-counted: the first caller enables the firmware stream and the
    /// last one leaving disables it, so a web monitor stopping cannot silence a
    /// gamepad reader that is still running.
    pub fn start_magnetism_report(&self) -> Result<(), KeyboardError> {
        if !self.has_magnetism {
            return Err(KeyboardError::NotSupported(
                "Device does not have Hall Effect switches".into(),
            ));
        }
        let _guard = self
            .depth_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = self.depth_users.fetch_add(1, Ordering::SeqCst);
        if prev == 0
            && let Err(e) = self.transport.send(&SetMagnetismReport::enable())
        {
            self.depth_users.fetch_sub(1, Ordering::SeqCst);
            return Err(e.into());
        }
        Ok(())
    }

    /// Stop magnetism (key depth) reporting for one consumer.
    pub fn stop_magnetism_report(&self) -> Result<(), KeyboardError> {
        if !self.has_magnetism {
            return Ok(());
        }
        let _guard = self
            .depth_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.depth_users.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let prev = self.depth_users.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            self.transport.send(&SetMagnetismReport::disable())?;
        }
        Ok(())
    }

    /// Read a key depth event
    ///
    /// Returns None on timeout
    pub fn read_key_depth(
        &self,
        timeout_ms: u32,
        precision_factor: f64,
    ) -> Result<Option<KeyDepthEvent>, KeyboardError> {
        match self.transport.read_event(timeout_ms)? {
            Some(VendorEvent::KeyDepth {
                key_index,
                depth_raw,
            }) => Ok(Some(KeyDepthEvent {
                key_index,
                depth_raw,
                depth_mm: depth_raw as f32 / precision_factor as f32,
            })),
            _ => Ok(None),
        }
    }

    /// Get trigger settings for a specific key.
    ///
    /// Per-key config lives in the multi-magnetism table (subcmd 0x00 actuation,
    /// 0x01 release, 0x07 mode). The legacy single-key command (`GET_KEY_MAGNETISM_MODE`
    /// 0x9D) is a no-op on the RY5088 — the vendor web app stubs it out — so we
    /// read the bulk table and index it.
    pub fn get_key_trigger(&self, key_index: u8) -> Result<KeyTriggerSettings, KeyboardError> {
        let all = self.get_all_triggers()?;
        let idx = key_index as usize;
        let mode_byte = ModeByte::from_u8(all.key_modes.get(idx).copied().unwrap_or(0));
        Ok(KeyTriggerSettings {
            key_index,
            actuation: all.press_travel.get(idx).copied().unwrap_or(0),
            deactuation: all.lift_travel.get(idx).copied().unwrap_or(0),
            rt_press: all.rt_press.get(idx).copied().unwrap_or(0),
            rt_lift: all.rt_lift.get(idx).copied().unwrap_or(0),
            mode: mode_byte.base,
            rapid_trigger: mode_byte.rapid_trigger,
        })
    }

    /// Set trigger settings for a specific key.
    ///
    /// Writes actuation (subcmd 0x00), release (0x01), RT sensitivity (0x02,
    /// 0x03) and mode (0x07) via the per-key "simple" multi-magnetism form,
    /// exactly as the vendor web app does. The old
    /// `SET_KEY_MAGNETISM_MODE` (0x1D) command is a no-op on the RY5088 (it
    /// belongs to a different chip family), so writes through it never landed.
    ///
    /// The mode byte goes last because it carries commit=1, and the firmware
    /// only starts serving correct table reads after the settle delay that
    /// follows the committed write.
    pub fn set_key_trigger(&self, settings: &KeyTriggerSettings) -> Result<(), KeyboardError> {
        if !self.has_magnetism {
            return Err(KeyboardError::NotSupported(
                "Device does not have Hall Effect switches".into(),
            ));
        }

        let key = settings.key_index;
        self.set_magnetism_simple(
            mag_cmd::PRESS_TRAVEL,
            key,
            false,
            &settings.actuation.to_le_bytes(),
        )?;
        self.set_magnetism_simple(
            mag_cmd::LIFT_TRAVEL,
            key,
            false,
            &settings.deactuation.to_le_bytes(),
        )?;
        self.set_magnetism_simple(
            mag_cmd::RT_PRESS,
            key,
            false,
            &settings.rt_press.to_le_bytes(),
        )?;
        self.set_magnetism_simple(
            mag_cmd::RT_LIFT,
            key,
            false,
            &settings.rt_lift.to_le_bytes(),
        )?;
        let mode = ModeByte::new(settings.mode, settings.rapid_trigger).to_u8();
        self.set_magnetism_simple(mag_cmd::KEY_MODE, key, true, &[mode])?;
        Ok(())
    }

    /// Query magnetism data for a specific sub-command
    ///
    /// Magnetism queries use a multi-page protocol:
    /// - Send: [sub_cmd, flag=1, page]
    /// - Response doesn't echo command, data starts at byte 0
    ///
    /// Public so diagnostics can dump a raw table when a parsed read looks wrong.
    pub fn get_magnetism(&self, sub_cmd: u8, num_pages: usize) -> Result<Vec<u8>, KeyboardError> {
        Self::wait_since(&self.last_mag_commit, MAGNETISM_READ_GATE);
        let mut all_data = Vec::new();

        for page in 0..num_pages {
            let query = GetMultiMagnetismData::paged(sub_cmd, page as u8);
            // Propagate rather than padding with zeros: a fabricated page reads back
            // as a whole block of keys with 0.00 mm actuation, which is indis-
            // tinguishable from a real setting. Callers that treat a sub-command as
            // optional (deadzones on older firmware) already handle the error.
            let resp = self.transport.query_page(
                cmd::GET_MULTI_MAGNETISM,
                query.as_bytes(),
                ChecksumType::Bit7,
                INPUT_REPORT_SIZE,
            )?;
            all_data.extend_from_slice(&resp);
        }

        Ok(all_data)
    }

    /// Get all trigger settings
    pub fn get_all_triggers(&self) -> Result<TriggerSettings, KeyboardError> {
        // Fail closed: an unreadable identity is not evidence that 0xFB is safe.
        let top_supported = self.get_version().map(|v| v.raw >= 1024).unwrap_or(false)
            || self.get_patch_info().map(|p| p.is_some()).unwrap_or(false);
        self.get_all_triggers_with_top_support(top_supported)
    }

    /// Get all trigger settings when the caller already knows whether the top
    /// deadzone (`0xFB`) is safe to read.
    ///
    /// Saves the two identity round trips `get_all_triggers` needs on every
    /// snapshot; callers that cached the version/patch info should use this.
    pub fn get_all_triggers_with_top_support(
        &self,
        top_supported: bool,
    ) -> Result<TriggerSettings, KeyboardError> {
        self.get_all_triggers_with_options(top_supported, true, true)
    }

    /// Like [`Self::get_all_triggers_with_top_support`], but the caller can
    /// skip the deadzone pages when it has them cached.
    pub fn get_all_triggers_with_options(
        &self,
        top_supported: bool,
        read_deadzones: bool,
        read_rt_sensitivity: bool,
    ) -> Result<TriggerSettings, KeyboardError> {
        if !self.has_magnetism {
            return Err(KeyboardError::NotSupported(
                "Device does not have Hall Effect switches".into(),
            ));
        }

        // Calculate pages needed based on key count (64 bytes per page)
        let pages_u8 = (self.key_count as usize).div_ceil(64); // 1 byte per key
        let pages_u16 = (self.key_count as usize * 2).div_ceil(64); // 2 bytes per key

        // Key modes use 1 byte per key
        let modes = self.get_magnetism(mag_cmd::KEY_MODE, pages_u8)?;

        let kc = self.key_count as usize;

        // Travel values use 2 bytes per key (16-bit little-endian)
        let press = self.get_magnetism(mag_cmd::PRESS_TRAVEL, pages_u16)?;
        let lift = self.get_magnetism(mag_cmd::LIFT_TRAVEL, pages_u16)?;
        let rt_press = if read_rt_sensitivity {
            self.get_magnetism(mag_cmd::RT_PRESS, pages_u16)?
        } else {
            Vec::new()
        };
        let rt_lift = if read_rt_sensitivity {
            self.get_magnetism(mag_cmd::RT_LIFT, pages_u16)?
        } else {
            Vec::new()
        };

        // Deadzones - top deadzone requires firmware >= 1024 or patched firmware
        let bottom_dz = if read_deadzones {
            self.get_magnetism(mag_cmd::BOTTOM_DEADZONE, pages_u16)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let top_dz = if read_deadzones && top_supported {
            self.get_magnetism(mag_cmd::TOP_DEADZONE, pages_u16)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        Ok(TriggerSettings {
            key_count: kc,
            press_travel: TriggerSettings::decode_u16_values(&press, kc),
            lift_travel: TriggerSettings::decode_u16_values(&lift, kc),
            rt_press: TriggerSettings::decode_u16_values(&rt_press, kc),
            rt_lift: TriggerSettings::decode_u16_values(&rt_lift, kc),
            // The mode table is read in whole 64-byte pages; keep only real
            // keys or callers iterate past the matrix and write phantom keys.
            key_modes: modes[..kc.min(modes.len())].to_vec(),
            bottom_deadzone: TriggerSettings::decode_u16_values(&bottom_dz, kc),
            top_deadzone: TriggerSettings::decode_u16_values(&top_dz, kc),
        })
    }

    // === Bulk Trigger Setters ===

    /// Set magnetism values for all keys (u16 version, used by newer firmware)
    ///
    /// Sends values in pages of 56 bytes each.
    /// Format: [sub_cmd, flag=1, page, commit, 0, 0, 0, data...]
    fn set_magnetism_u16(&self, sub_cmd: u8, values: &[u16]) -> Result<(), KeyboardError> {
        if values.len() < self.key_count as usize {
            return Err(KeyboardError::InvalidParameter(format!(
                "need {} values, got {}",
                self.key_count,
                values.len()
            )));
        }
        // FUN60 Pro (2304) acks the all-keys paged form but keeps serving the
        // old table; the vendor app's per-key "simple" form is the one that
        // lands. Route every bulk u16 write through it on that board.
        if self.uses_per_key_magnetism() {
            for (i, v) in values.iter().take(self.key_count as usize).enumerate() {
                let is_last = i + 1 == self.key_count as usize;
                self.set_magnetism_simple(sub_cmd, i as u8, is_last, &v.to_le_bytes())?;
            }
            return Ok(());
        }
        // Convert u16 values to bytes (little-endian)
        let bytes: Vec<u8> = values
            .iter()
            .take(self.key_count as usize)
            .flat_map(|&v| v.to_le_bytes())
            .collect();

        // Send in pages (56 bytes per page)
        const PAGE_SIZE: usize = 56;
        let num_pages = bytes.len().div_ceil(PAGE_SIZE);

        for (page, chunk) in bytes.chunks(PAGE_SIZE).enumerate() {
            let is_last = page == num_pages - 1;
            let cmd = SetMultiMagnetismCommand {
                header: SetMultiMagnetismHeader::paged(sub_cmd, page as u8, is_last),
                payload: chunk.to_vec(),
            };

            self.transport.send_with_delay(&cmd, 30)?;
            if is_last {
                Self::record_write(&self.last_mag_commit);
            }
        }

        Ok(())
    }

    /// Set magnetism values for all keys (u8 version, paged).
    ///
    /// The old single-report form silently truncated at `REPORT_SIZE - 2`
    /// bytes: on an 82-key board only the first 62 key-mode bytes reached the
    /// firmware (and the Bit7 checksum overwrote one of them). Page it exactly
    /// like the u16 setter instead.
    fn set_magnetism_u8(&self, sub_cmd: u8, values: &[u8]) -> Result<(), KeyboardError> {
        let kc = self.key_count as usize;
        if values.len() < kc {
            return Err(KeyboardError::InvalidParameter(format!(
                "need {kc} values, got {}",
                values.len()
            )));
        }
        if self.uses_per_key_magnetism() {
            for (i, v) in values.iter().take(kc).enumerate() {
                let is_last = i + 1 == kc;
                self.set_magnetism_simple(sub_cmd, i as u8, is_last, &[*v])?;
            }
            return Ok(());
        }
        self.set_magnetism_u8_paged(sub_cmd, &values[..kc])
    }

    /// Paged u8 write, always using the whole-table form.
    ///
    /// Kept separate from [`Self::set_magnetism_u8`] because the switch-type
    /// table (`0xFC`) is only written paged by the vendor app, even on boards
    /// where the travel tables need the per-key form.
    fn set_magnetism_u8_paged(&self, sub_cmd: u8, values: &[u8]) -> Result<(), KeyboardError> {
        const PAGE_SIZE: usize = 56;
        let num_pages = values.len().div_ceil(PAGE_SIZE);
        for (page, chunk) in values.chunks(PAGE_SIZE).enumerate() {
            let is_last = page == num_pages - 1;
            let pkt = SetMultiMagnetismCommand {
                header: SetMultiMagnetismHeader::paged(sub_cmd, page as u8, is_last),
                payload: chunk.to_vec(),
            };
            self.transport
                .send_with_delay(&pkt, if is_last { MAGNETISM_SETTLE_MS } else { 30 })?;
            if is_last {
                Self::record_write(&self.last_mag_commit);
            }
        }
        Ok(())
    }

    /// Set the actuation point for all keys.
    pub fn set_actuation_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::PRESS_TRAVEL, &values)
    }

    /// Set the release point for all keys.
    pub fn set_release_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::LIFT_TRAVEL, &values)
    }

    /// Set Rapid Trigger press sensitivity for all keys.
    pub fn set_rt_press_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::RT_PRESS, &values)
    }

    /// Set Rapid Trigger release sensitivity for all keys.
    pub fn set_rt_lift_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::RT_LIFT, &values)
    }

    /// Enable/disable the Rapid-Trigger flag (`0x80`) for all keys, preserving
    /// each key's base mode (read-modify-write of the KEY_MODE bytes).
    pub fn set_rapid_trigger_all(&self, enable: bool) -> Result<(), KeyboardError> {
        let kc = self.key_count as usize;
        let mut modes = self.get_magnetism(mag_cmd::KEY_MODE, kc.div_ceil(64))?;
        modes.resize(kc, 0);
        for m in &mut modes {
            if enable {
                *m |= ModeByte::RT_FLAG;
            } else {
                *m &= !ModeByte::RT_FLAG;
            }
        }
        self.set_magnetism_u8(mag_cmd::KEY_MODE, &modes)
    }

    /// Set the base mode (`0x80` RT flag cleared) for all keys.
    pub fn set_mode_all(&self, mode: ModeByte) -> Result<(), KeyboardError> {
        let values = vec![mode.to_u8(); self.key_count as usize];
        self.set_magnetism_u8(mag_cmd::KEY_MODE, &values)
    }

    /// Write a single key's bytes for a magnetism sub-command (the "simple",
    /// non-paged form used by the webapp: `flag=0`, `page=key_index`,
    /// `commit=is_final`). Mirrors `_sendMagnetismInfoSimpleCMD` in the vendor
    /// web app exactly.
    /// True for boards whose firmware ignores the all-keys paged magnetism
    /// write (currently the FUN60 Pro, dev_id 2304), so callers use the
    /// vendor app's per-key form instead.
    fn uses_per_key_magnetism(&self) -> bool {
        self.get_device_id().map(|id| id == 2304).unwrap_or(false)
    }

    fn set_magnetism_simple(
        &self,
        sub_cmd: u8,
        key_index: u8,
        is_final: bool,
        payload: &[u8],
    ) -> Result<(), KeyboardError> {
        let pkt = SetMultiMagnetismCommand {
            header: SetMultiMagnetismHeader::per_key(sub_cmd, key_index, is_final),
            payload: payload.to_vec(),
        };
        // After the final write of a batch (commit=1) the firmware needs to settle
        // before it will answer GET_MULTI_MAGNETISM correctly. Read it back too
        // soon and every key comes back shifted/garbage (the whole trigger table
        // reads wrong, not just this key). ~200ms is the observed floor; use margin.
        // Mirrors the vendor web app's `vendorSleep()` after each simple-write batch.
        let settle_ms = if is_final { MAGNETISM_SETTLE_MS } else { 30 };
        self.transport.send_with_delay(&pkt, settle_ms)?;
        if is_final {
            Self::record_write(&self.last_mag_commit);
        }
        Ok(())
    }

    // === DKS (Dynamic Keystroke) ===

    /// Read the 512-byte DKS trigger-modes blob (GET subcmd 0x0A, 8 pages).
    pub fn get_dks_trigger_modes_blob(&self) -> Result<Vec<u8>, KeyboardError> {
        self.get_magnetism(mag_cmd::DKS_MODES, 8)
    }

    /// Read per-key DKS activation travel values (GET subcmd 0x04, u16 LE per key).
    pub fn get_dks_travels(&self) -> Result<Vec<u16>, KeyboardError> {
        let kc = self.key_count as usize;
        let raw = self.get_magnetism(mag_cmd::DKS_TRAVEL, kc.div_ceil(32))?;
        Ok(raw
            .chunks(2)
            .take(kc)
            .map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)]))
            .collect())
    }

    /// Read the 4-byte key config stored on a keymatrix sub-layer (0–3).
    ///
    /// DKS modify-key combos live on layers 0–3 (`setKeyConfigSimple` in the
    /// vendor webapp). `profile` is the keyboard profile (usually 0).
    pub fn get_key_config_at_layer(
        &self,
        profile: Profile,
        layer: KeymatrixLayer,
        key_index: u8,
    ) -> Result<[u8; 4], KeyboardError> {
        let matrix = self.get_keymatrix(profile, layer, 8)?;
        let off = key_index as usize * 4;
        if off + 4 > matrix.len() {
            return Err(KeyboardError::InvalidParameter(format!(
                "key_index {key_index} out of range for keymatrix"
            )));
        }
        Ok([
            matrix[off],
            matrix[off + 1],
            matrix[off + 2],
            matrix[off + 3],
        ])
    }

    /// Read the full DKS configuration for one key.
    pub fn get_dks_config(&self, key_index: u8) -> Result<DksConfig, KeyboardError> {
        let idx = key_index as usize;
        let travels = self.get_dks_travels()?;
        let travel_raw = travels.get(idx).copied().unwrap_or(0);
        let blob = self.get_dks_trigger_modes_blob()?;
        let modes = DksConfig::trigger_modes_from_blob(&blob, idx);
        // Raw bytes: a DKS slot may hold any action, and decoding to a key-only
        // type here would silently drop macros/consumer usages on the next write.
        let mut configs = [[0u8; 4]; 4];
        for (slot, config) in KeymatrixLayer::ALL.iter().zip(configs.iter_mut()) {
            *config = self.get_key_config_at_layer(self.active_profile(), *slot, key_index)?;
        }
        Ok(DksConfig::from_parts(travel_raw, modes, configs))
    }

    /// Write DKS trigger-point travel (触发点行程, u16 raw) for one key (SET subcmd 0x04).
    pub fn set_dks_trigger_point_travel_raw(
        &self,
        key_index: u8,
        trigger_point_travel_raw: u16,
    ) -> Result<(), KeyboardError> {
        let bytes = trigger_point_travel_raw.to_le_bytes();
        self.set_magnetism_simple(mag_cmd::DKS_TRAVEL, key_index, true, &bytes)
    }

    /// Write four packed binding-row bytes for one key (SET subcmd 0x08).
    pub fn set_dks_trigger_modes(
        &self,
        key_index: u8,
        modes: [u8; 4],
    ) -> Result<(), KeyboardError> {
        self.set_magnetism_simple(mag_cmd::DKS_TRIGGER_MODES_SET, key_index, true, &modes)
    }

    /// Write a key's 4-byte config to keymatrix layer 0–3.
    ///
    /// Layers 0/1 are the key's Base and Layer1 outputs; in DKS mode the firmware
    /// reinterprets all four as the key's four output slots. This is SET_KEYMATRIX
    /// (0x0A) only — the Fn layer is a *separate* store, see
    /// [`set_fn_config`](Self::set_fn_config).
    ///
    /// `commit` is the keymatrix "enabled" byte, which is really the firmware's
    /// flash-dirty/save bit (it does not gate output). Set it on only the last write
    /// of a batch: one commit persists all the preceding RAM writes, mirroring the
    /// vendor webapp and avoiding repeated flash saves. A commit stalls the vendor
    /// pipeline, so it settles before returning.
    pub fn set_keymatrix_config(
        &self,
        profile: Profile,
        key_index: u8,
        layer: KeymatrixLayer,
        config: [u8; 4],
        commit: bool,
    ) -> Result<(), KeyboardError> {
        let pkt = SetKeyMatrixData::new(profile.get(), key_index, layer.get(), commit, config)?;
        if commit {
            self.transport.send_command_with_delay(
                self.commands.set_keymatrix,
                &pkt.to_data(),
                ChecksumType::Bit7,
                MAGNETISM_SETTLE_MS,
            )?;
        } else {
            self.transport.send_command(
                self.commands.set_keymatrix,
                &pkt.to_data(),
                ChecksumType::Bit7,
            )?;
        }
        Ok(())
    }

    /// Positions in the full keymatrix table (126 × 4 bytes).
    pub const KEYMATRIX_TABLE_POSITIONS: usize = 126;
    /// Bytes in the full keymatrix table.
    pub const KEYMATRIX_TABLE_BYTES: usize = Self::KEYMATRIX_TABLE_POSITIONS * 4;

    /// Write a whole keymatrix layer with the vendor's paged form
    /// (`SET_KEYMATRIX 0x0A`: 9 pages of 56 bytes).
    ///
    /// Header: `[profile*4 + layer, 0xF8, 1, page, 0, 0, checksum]`. This is the
    /// bulk path the vendor app uses for a complete layer; it replaces 126
    /// per-key writes with nine reports.
    pub fn set_keymatrix_paged(
        &self,
        profile: Profile,
        layer: KeymatrixLayer,
        data: &[u8],
    ) -> Result<(), KeyboardError> {
        const PAGE: usize = 56;
        const PAGES: usize = 9;
        if data.len() < Self::KEYMATRIX_TABLE_BYTES {
            return Err(KeyboardError::InvalidParameter(format!(
                "keymatrix table needs {} bytes, got {}",
                Self::KEYMATRIX_TABLE_BYTES,
                data.len()
            )));
        }
        for page in 0..PAGES {
            let chunk = &data[page * PAGE..(page + 1) * PAGE];
            let mut payload = Vec::with_capacity(7 + PAGE);
            payload.extend_from_slice(&[
                profile.get() * 4 + layer.get(),
                0xF8,
                1,
                page as u8,
                0,
                0,
                0, // checksum slot
            ]);
            payload.extend_from_slice(chunk);
            self.transport.send_command_with_delay(
                cmd::SET_KEYMATRIX,
                &payload,
                ChecksumType::Bit7,
                if page == PAGES - 1 {
                    MAGNETISM_SETTLE_MS
                } else {
                    5
                },
            )?;
        }
        Ok(())
    }

    /// Apply a full DKS configuration: mode, travel, trigger modes, and four combos.
    ///
    /// Sets the key's base mode to DKS (preserving any existing RT flag unless
    /// `rapid_trigger` is `Some`). Combos are written to keymatrix layers 0–3.
    pub fn set_dks_config(
        &self,
        key_index: u8,
        config: &DksConfig,
        rapid_trigger: Option<bool>,
    ) -> Result<(), KeyboardError> {
        let mut trigger = self.get_key_trigger(key_index)?;
        trigger.mode = KeyMode::DynamicKeystroke;
        if let Some(rt) = rapid_trigger {
            trigger.rapid_trigger = rt;
        }
        self.set_key_trigger(&trigger)?;

        let travel_bytes = config.trigger_point_travel_raw.to_le_bytes();
        self.set_magnetism_simple(mag_cmd::DKS_TRAVEL, key_index, false, &travel_bytes)?;

        let modes = config.trigger_modes();
        self.set_magnetism_simple(mag_cmd::DKS_TRIGGER_MODES_SET, key_index, true, &modes)?;

        // Binding 0 occupies keymatrix layer 0 — the key's *base* output when it
        // returns to Normal mode. Writing it empty stores keycode 0 and silences the
        // key (no ROM fallback for the base layer). If the caller left binding 0
        // empty, preserve the key's current layer-0 output instead of zeroing it.
        let mut configs: [[u8; 4]; 4] = std::array::from_fn(|i| config.bindings[i].config);
        configs[0] = resolve_slot0(
            configs[0],
            self.get_key_config_at_layer(self.active_profile(), KeymatrixLayer::BASE, key_index)?,
        );

        for (binding, config) in configs.into_iter().enumerate() {
            let slot = KeymatrixLayer::dks_slot(binding as u8).expect("4 bindings");
            // Persist once, on the final binding (commit = flash-dirty + settle).
            let commit = binding == 3;
            self.set_keymatrix_config(self.active_profile(), key_index, slot, config, commit)?;
        }
        Ok(())
    }

    // === Mod-Tap ===

    /// Read the Mod-Tap tap-vs-hold decision time (ms) for every key.
    ///
    /// Note: only the timing lives in the magnetism protocol; the tap/hold
    /// keycodes are configured through the normal keymap for that key.
    pub fn get_modtap_times(&self) -> Result<Vec<u16>, KeyboardError> {
        let kc = self.key_count as usize;
        let raw = self.get_magnetism(mag_cmd::MODTAP_TIME, kc.div_ceil(64))?;
        Ok(raw
            .into_iter()
            .take(kc)
            .map(|b| b as u16 * MODTAP_TIME_STEP_MS)
            .collect())
    }

    /// Set the Mod-Tap decision time (ms, rounded to the 10 ms wire step) for a
    /// single key.
    pub fn set_modtap_time(&self, key_index: u8, ms: u16) -> Result<(), KeyboardError> {
        let steps = (ms / MODTAP_TIME_STEP_MS).min(u8::MAX as u16) as u8;
        self.set_magnetism_simple(mag_cmd::MODTAP_TIME, key_index, true, &[steps])
    }

    // === Snap Tap (SOCD) ===

    /// Read each key's Snap-Tap partner index. `SNAPTAP_UNBOUND` means the key
    /// is not part of a pair.
    pub fn get_snaptap_binds(&self) -> Result<Vec<u8>, KeyboardError> {
        let kc = self.key_count as usize;
        let mut raw = self.get_magnetism(mag_cmd::SNAPTAP_ENABLE, kc.div_ceil(64))?;
        raw.truncate(kc);
        Ok(raw)
    }

    /// Bind two keys as a Snap-Tap (SOCD) pair. The binding is bidirectional, so
    /// both directions are written (matching the vendor app).
    pub fn set_snaptap_pair(&self, key_a: u8, key_b: u8) -> Result<(), KeyboardError> {
        // The per-key form writes `page = key index` into a firmware table that
        // is indexed without bounds checks, so validate before sending.
        for key in [key_a, key_b] {
            if key >= self.key_count {
                return Err(KeyboardError::InvalidParameter(format!(
                    "SnapTap key #{key} out of range (max {})",
                    self.key_count.saturating_sub(1)
                )));
            }
        }
        if key_a == key_b {
            return Err(KeyboardError::InvalidParameter(
                "SnapTap needs two different keys".into(),
            ));
        }
        self.set_magnetism_simple(mag_cmd::SNAPTAP_ENABLE, key_a, false, &[key_b])?;
        self.set_magnetism_simple(mag_cmd::SNAPTAP_ENABLE, key_b, true, &[key_a])
    }

    /// Clear a key's Snap-Tap binding, also clearing its partner's
    /// back-reference so the pair is fully dissolved.
    pub fn clear_snaptap(&self, key_index: u8) -> Result<(), KeyboardError> {
        if key_index >= self.key_count {
            return Err(KeyboardError::InvalidParameter(format!(
                "SnapTap key #{key_index} out of range (max {})",
                self.key_count.saturating_sub(1)
            )));
        }
        let binds = self.get_snaptap_binds()?;
        let partner = binds
            .get(key_index as usize)
            .copied()
            .unwrap_or(SNAPTAP_UNBOUND);
        let partner_valid = partner != SNAPTAP_UNBOUND && (partner as usize) < binds.len();
        // If there is a partner, the second write carries the final/commit flag.
        self.set_magnetism_simple(
            mag_cmd::SNAPTAP_ENABLE,
            key_index,
            !partner_valid,
            &[SNAPTAP_UNBOUND],
        )?;
        if partner_valid {
            self.set_magnetism_simple(mag_cmd::SNAPTAP_ENABLE, partner, true, &[SNAPTAP_UNBOUND])?;
        }
        Ok(())
    }

    /// Set the bottom deadzone for a single key via per-key `set_magnetism_simple`.
    pub fn set_bottom_deadzone_key(
        &self,
        key_index: u8,
        travel: TravelDepth,
    ) -> Result<(), KeyboardError> {
        if !self.has_magnetism {
            return Err(KeyboardError::NotSupported(
                "Device does not have Hall Effect switches".into(),
            ));
        }
        self.set_magnetism_simple(
            mag_cmd::BOTTOM_DEADZONE,
            key_index,
            true,
            &travel.raw().to_le_bytes(),
        )
    }

    /// Set the top deadzone for a single key via per-key `set_magnetism_simple`.
    ///
    /// Guarded like the all-keys setter: stock v309 mis-indexes `0xFB`, so only
    /// firmware that is known to handle it (the MONSMOD patch) may be written.
    pub fn set_top_deadzone_key(
        &self,
        key_index: u8,
        travel: TravelDepth,
    ) -> Result<(), KeyboardError> {
        if !self.has_magnetism {
            return Err(KeyboardError::NotSupported(
                "Device does not have Hall Effect switches".into(),
            ));
        }
        let supported = self.get_version().map(|v| v.raw >= 1024).unwrap_or(false)
            || self.get_patch_info().map(|p| p.is_some()).unwrap_or(false);
        if !supported {
            return Err(KeyboardError::NotSupported(
                "top deadzone (0xFB) needs firmware >= 1024 or the MONSMOD patch".into(),
            ));
        }
        self.set_magnetism_simple(
            mag_cmd::TOP_DEADZONE,
            key_index,
            true,
            &travel.raw().to_le_bytes(),
        )
    }

    /// Set the bottom deadzone for all keys — the distance from the bottom of
    /// travel that is ignored.
    pub fn set_bottom_deadzone_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::BOTTOM_DEADZONE, &values)
    }

    /// Set the top deadzone for all keys — the distance from the top of travel
    /// that is ignored.
    pub fn set_top_deadzone_all(&self, travel: TravelDepth) -> Result<(), KeyboardError> {
        // Fail closed: only write 0xFB when the firmware is positively known to
        // support it (version >= 1024 or the patch answers). An unreadable
        // version must never fall through to a write on stock v309, which the
        // docs say corrupts memory.
        let supported = self.get_version().map(|v| v.raw >= 1024).unwrap_or(false)
            || self.get_patch_info().map(|p| p.is_some()).unwrap_or(false);
        if !supported {
            return Err(KeyboardError::NotSupported(
                "top deadzone (0xFB) needs firmware >= 1024 or the MONSMOD patch".into(),
            ));
        }
        let values = vec![travel.raw(); self.key_count as usize];
        self.set_magnetism_u16(mag_cmd::TOP_DEADZONE, &values)
    }

    // === Switch / Axis Type (0xFC) ===

    /// Matrix positions in the switch-type table: two 64-byte pages, matching
    /// the vendor app's `_getMulitMagnetismCMD(252, 2)`.
    pub const AXIS_TYPE_POSITIONS: usize = 128;

    /// Read the per-position switch type indices (`0xFC`, one byte each).
    ///
    /// Values index [`crate::magnetism::SWITCH_TYPES`], not the device's
    /// `supportedSwitchTypes` array.
    pub fn get_axis_types(&self) -> Result<Vec<u8>, KeyboardError> {
        let raw = self.get_magnetism(mag_cmd::SWITCH_TYPE, 2)?;
        if raw.len() < Self::AXIS_TYPE_POSITIONS {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "switch-type table is {} bytes, expected {}",
                raw.len(),
                Self::AXIS_TYPE_POSITIONS
            )));
        }
        Ok(raw[..Self::AXIS_TYPE_POSITIONS].to_vec())
    }

    /// Write the whole switch-type table (`0xFC`), committing on the last page.
    pub fn set_axis_types(&self, values: &[u8]) -> Result<(), KeyboardError> {
        if values.len() < Self::AXIS_TYPE_POSITIONS {
            return Err(KeyboardError::InvalidParameter(format!(
                "switch-type table needs {} values, got {}",
                Self::AXIS_TYPE_POSITIONS,
                values.len()
            )));
        }
        if let Some(&bad) = values[..Self::AXIS_TYPE_POSITIONS]
            .iter()
            .find(|&&v| crate::magnetism::switch_type_name(v).is_none())
        {
            return Err(KeyboardError::InvalidParameter(format!(
                "unknown switch type index {bad} (not in the vendor table)"
            )));
        }
        self.set_magnetism_u8_paged(mag_cmd::SWITCH_TYPE, &values[..Self::AXIS_TYPE_POSITIONS])
    }

    /// Change one position's switch type, preserving every other entry.
    pub fn set_axis_type_key(&self, key_index: u8, switch_type: u8) -> Result<(), KeyboardError> {
        if key_index as usize >= Self::AXIS_TYPE_POSITIONS {
            return Err(KeyboardError::InvalidParameter(format!(
                "switch-type position {key_index} out of range (max {})",
                Self::AXIS_TYPE_POSITIONS - 1
            )));
        }
        if crate::magnetism::switch_type_name(switch_type).is_none() {
            return Err(KeyboardError::InvalidParameter(format!(
                "unknown switch type index {switch_type}"
            )));
        }
        let mut values = self.get_axis_types()?;
        values[key_index as usize] = switch_type;
        self.set_axis_types(&values)
    }

    // === Extended LED Control ===

    /// Set LED mode with full parameters
    ///
    /// # Arguments
    /// * `mode` - LED mode (0-22)
    /// * `brightness` - Brightness level (0-4)
    /// * `speed` - Animation speed (0-4)
    /// * `r`, `g`, `b` - RGB color values
    /// * `dazzle` - Enable rainbow color cycling
    #[allow(clippy::too_many_arguments)]
    pub fn set_led(
        &self,
        mode: u8,
        brightness: u8,
        speed: u8,
        r: u8,
        g: u8,
        b: u8,
        dazzle: bool,
    ) -> Result<(), KeyboardError> {
        self.set_led_with_option(mode, brightness, speed, r, g, b, dazzle, 0)
    }

    /// Set LED mode with layer option (for UserPicture mode)
    ///
    /// For mode 13 (UserPicture):
    /// - `layer`: which custom color layer to display (0-3)
    /// - RGB values are ignored, using (0, 200, 200) per protocol
    #[allow(clippy::too_many_arguments)]
    pub fn set_led_with_option(
        &self,
        mode: u8,
        brightness: u8,
        speed: u8,
        r: u8,
        g: u8,
        b: u8,
        dazzle: bool,
        userpic_slot: u8,
    ) -> Result<(), KeyboardError> {
        let (option, r_val, g_val, b_val) = if mode == 13 {
            // For UserPicture mode: option = slot << 4, RGB = (0, 200, 200)
            (userpic_slot << 4, 0u8, 200u8, 200u8)
        } else {
            let opt = if dazzle {
                led::DAZZLE_ON
            } else {
                led::DAZZLE_OFF
            };
            (opt, r, g, b)
        };

        let data = [
            mode,
            led::SPEED_MAX - speed.min(led::SPEED_MAX), // Speed is inverted in protocol
            brightness.min(led::BRIGHTNESS_MAX),
            option,
            r_val,
            g_val,
            b_val,
        ];

        self.transport
            .send_command(cmd::SET_LEDPARAM, &data, ChecksumType::Bit8)?;

        Ok(())
    }

    /// Send a raw `SET_LEDPARAM` packet with an explicit `option` byte.
    ///
    /// This bypasses the `DAZZLE_OFF (0x08)` / `DAZZLE_ON (0x07)` constants that all
    /// other helpers force into the option field.  Use this when `option = 0x00` is
    /// required — for example, blanking LEDs before entering Turbo mode: sending
    /// `option=0x00` with `brightness=0, RGB=(0,0,0)` reliably cuts all PWM output,
    /// whereas `DAZZLE_OFF=0x08` can trigger a cyan palette fallback on this firmware.
    #[allow(clippy::too_many_arguments)] // one field per LED wire parameter
    pub fn set_led_raw_option(
        &self,
        mode: u8,
        brightness: u8,
        speed: u8,
        r: u8,
        g: u8,
        b: u8,
        option: u8,
    ) -> Result<(), KeyboardError> {
        let data = [
            mode,
            led::SPEED_MAX - speed.min(led::SPEED_MAX),
            brightness.min(led::BRIGHTNESS_MAX),
            option,
            r,
            g,
            b,
        ];
        self.transport
            .send_command(cmd::SET_LEDPARAM, &data, ChecksumType::Bit8)?;
        Ok(())
    }

    /// Select a music-visualizer LED mode (MusicBars / MusicPatterns) with a
    /// style variant and color choice.
    ///
    /// These modes carry the **style** in the upper nibble of the option byte,
    /// which neither [`set_led_with_option`] nor [`set_led_params`] can express.
    /// The option **low nibble** selects the color source: `4` = solid custom
    /// RGB (from the color bytes); otherwise the firmware runs its built-in
    /// rainbow hue cycle. Speed has no effect on this effect, so the speed byte
    /// is fixed. The host then streams band levels via `SET_AUDIO_VIZ` (0x0D).
    ///
    /// [`set_led_with_option`]: Self::set_led_with_option
    /// [`set_led_params`]: Self::set_led_params
    pub fn set_music_viz_mode(
        &self,
        mode: u8,
        style: u8,
        brightness: u8,
        color: Option<(u8, u8, u8)>,
    ) -> Result<(), KeyboardError> {
        let (low, r, g, b) = match color {
            Some((r, g, b)) => (4u8, r, g, b), // solid custom color
            // The vendor uses 4 (not NORMAL/DAZZLE) for the built-in music
            // colour cycle when no solid colour is selected.
            None => (4u8, 0, 0, 0),
        };
        let data = [
            mode,
            0, // speed (inverted) — ignored by this effect
            brightness.min(led::BRIGHTNESS_MAX),
            (style << 4) | low,
            r,
            g,
            b,
        ];
        self.transport
            .send_command(cmd::SET_LEDPARAM, &data, ChecksumType::Bit8)?;
        Ok(())
    }

    /// Stream 16 music-visualizer band levels to the firmware.
    ///
    /// USB reads 16 full bytes at payload offset 7; the dongle/BLE branch
    /// reads nibble-packed pairs starting immediately after the command and
    /// rejects nibbles >= 6, so it uses no checksum.
    pub fn set_audio_viz_levels(&self, levels: &[u8; 16]) -> Result<(), KeyboardError> {
        if self.is_wireless() {
            let mut payload = [0u8; 11];
            for (i, byte) in payload.iter_mut().enumerate() {
                let lo = levels.get(i * 2).copied().unwrap_or(0).min(5);
                let hi = levels.get(i * 2 + 1).copied().unwrap_or(0).min(5);
                *byte = (hi << 4) | lo;
            }
            self.transport.send_command_with_delay(
                cmd::SET_AUDIO_VIZ,
                &payload,
                ChecksumType::None,
                0,
            )?;
        } else {
            // [6 zero params][checksum slot][16 band bytes]; the transport
            // fills the checksum.
            let mut data = [0u8; 23];
            for (i, &level) in levels.iter().enumerate() {
                data[7 + i] = level.min(6);
            }
            self.transport.send_command_with_delay(
                cmd::SET_AUDIO_VIZ,
                &data,
                ChecksumType::Bit7,
                0,
            )?;
        }
        Ok(())
    }

    /// Stream per-key colors for real-time effects
    ///
    /// # Arguments
    /// * `colors` - Tuple of (r, g, b) for each key (126 keys)
    /// * `repeat` - Number of times to send (for reliability)
    /// * `led_layer` - Which LED bank to update (0-3). Not a key layer.
    pub fn set_per_key_colors_fast(
        &self,
        colors: &[(u8, u8, u8)],
        repeat: u8,
        led_layer: u8,
    ) -> Result<(), KeyboardError> {
        const CHUNK_SIZE: usize = 18; // 18 keys per chunk (54 bytes RGB)

        // Pad colors to full matrix size
        let matrix_size = self.matrix_size();
        let mut full_colors = vec![(0u8, 0u8, 0u8); matrix_size];
        let len = colors.len().min(matrix_size);
        full_colors[..len].copy_from_slice(&colors[..len]);

        for _ in 0..repeat.max(1) {
            for (chunk_idx, chunk) in full_colors.chunks(CHUNK_SIZE).enumerate() {
                let mut data = vec![0u8; 56]; // layer + page + 54 RGB bytes
                data[0] = led_layer;
                data[1] = chunk_idx as u8;
                for (i, &(r, g, b)) in chunk.iter().enumerate() {
                    data[2 + i * 3] = r;
                    data[2 + i * 3 + 1] = g;
                    data[2 + i * 3 + 2] = b;
                }

                self.transport.send_command_with_delay(
                    cmd::SET_USERPIC,
                    &data,
                    ChecksumType::Bit8,
                    5,
                )?;
            }
        }

        Ok(())
    }

    /// Store per-key colors to a specific LED bank (not a key layer).
    pub fn set_per_key_colors_to_layer(
        &self,
        colors: &[(u8, u8, u8)],
        led_layer: u8,
    ) -> Result<(), KeyboardError> {
        self.set_per_key_colors_fast(colors, 1, led_layer)
    }

    // === Calibration ===

    /// Start/stop minimum position calibration (keys released)
    pub fn calibrate_min(&self, start: bool) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_MAGNETISM_CAL,
            &[if start { 1 } else { 0 }],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Start/stop maximum position calibration (keys pressed)
    pub fn calibrate_max(&self, start: bool) -> Result<(), KeyboardError> {
        self.transport.send_command(
            cmd::SET_MAGNETISM_MAX_CAL,
            &[if start { 1 } else { 0 }],
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Get calibration progress for a page of keys (32 keys per page)
    ///
    /// During max calibration, polls the keyboard for per-key calibration values.
    /// Values >= 300 indicate the key has been calibrated (pressed to bottom).
    ///
    /// # Arguments
    /// * `page` - Page number (0-3, each page has 32 keys)
    ///
    /// # Returns
    /// Vector of 16-bit calibration values for up to 32 keys
    pub fn get_calibration_progress(&self, page: u8) -> Result<Vec<u16>, KeyboardError> {
        let query = GetMultiMagnetismData::paged(mag_cmd::CALIBRATION, page);
        let response = self.transport.query_raw(
            cmd::GET_MULTI_MAGNETISM,
            query.as_bytes(),
            ChecksumType::Bit7,
        )?;
        // No command echo: a short/foreign frame would decode as plausible
        // calibration and could mark keys calibrated forever.
        if response.len() != INPUT_REPORT_SIZE {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "calibration page {}: got {} bytes, expected {INPUT_REPORT_SIZE}",
                page,
                response.len()
            )));
        }

        // Decode 16-bit LE values from response (64 bytes = 32 values)
        let mut values = Vec::with_capacity(32);
        for chunk in response.chunks(2) {
            if chunk.len() == 2 {
                values.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
        }
        Ok(values)
    }

    /// Read one page of the MONSMOD per-key calibration latch (32 keys/page).
    ///
    /// Values are peak travel in raw firmware units (0.01 mm) captured while
    /// max-travel calibration is active. Unlike [`Self::get_calibration_progress`],
    /// released keys keep their peak, so a UI can track per-key completion.
    pub fn get_cal_latch_progress(&self, page: u8) -> Result<Vec<u16>, KeyboardError> {
        let response = self
            .transport
            .query_raw(cmd::GET_CAL_LATCH, &[page], ChecksumType::Bit7)?;
        if response.len() != INPUT_REPORT_SIZE {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "cal latch page {}: got {} bytes, expected {INPUT_REPORT_SIZE}",
                page,
                response.len()
            )));
        }

        let mut values = Vec::with_capacity(32);
        for chunk in response.chunks(2) {
            if chunk.len() == 2 {
                values.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
        }
        Ok(values)
    }

    /// Read the newest 8 raw ADC samples for one matrix key (diagnostics).
    ///
    /// `col` 0-13, `row` 0-5. The values are the unfiltered ADC ring the
    /// adaptive filter reads, newest first, so a host can inspect noise and
    /// baseline drift without any calibration in between.
    pub fn get_raw_adc(&self, col: u8, row: u8) -> Result<Vec<u16>, KeyboardError> {
        // The reply carries no command echo, so a stale/foreign 64-byte report
        // can be accepted as a page. The ADC is 12-bit, so anything above 4095
        // is proof of a bad read: retry instead of reporting fiction.
        for _ in 0..3 {
            let response =
                self.transport
                    .query_raw(cmd::GET_RAW_ADC, &[col, row], ChecksumType::Bit7)?;
            let values: Vec<u16> = response
                .as_chunks::<2>()
                .0
                .iter()
                .take(8)
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            if values.len() == 8 && values.iter().all(|&v| v <= 4095) {
                return Ok(values);
            }
        }
        Err(KeyboardError::UnexpectedResponse(
            "raw ADC read kept returning out-of-range samples".into(),
        ))
    }

    // === Factory Reset ===

    /// Factory reset the keyboard
    pub fn reset(&self) -> Result<(), KeyboardError> {
        self.transport
            .send_command(self.commands.set_reset, &[], ChecksumType::Bit7)?;
        Ok(())
    }

    // === Raw Commands (for CLI compatibility) ===

    /// Send a raw command and get response
    pub fn query_raw_cmd(&self, cmd_byte: u8) -> Result<Vec<u8>, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd_byte, &[], ChecksumType::Bit7)?;
        Ok(resp)
    }

    /// Send raw command with data
    pub fn query_raw_cmd_data(&self, cmd_byte: u8, data: &[u8]) -> Result<Vec<u8>, KeyboardError> {
        let resp = self
            .transport
            .query_command(cmd_byte, data, ChecksumType::Bit7)?;
        Ok(resp)
    }

    /// On-device macro recording control (`0xEB`, patch-only).
    ///
    /// `action`: 0 start, 1 stop, 2 clear, 4 status. Returns
    /// `(active_or_status, event_count)`.
    pub fn record_control(&self, action: u8) -> Result<(u8, u16), KeyboardError> {
        let resp = self
            .transport
            .query_command(0xEB, &[action], ChecksumType::Bit7)?;
        if resp.len() < 4 || resp[0] != 0xEB {
            return Err(KeyboardError::UnexpectedResponse(
                "Invalid recording control response".into(),
            ));
        }
        Ok((resp[1], u16::from_le_bytes([resp[2], resp[3]])))
    }

    /// Read one 64-byte page of recorded events (`0xEB` sub-command 3).
    pub fn record_read_page(&self, page: u8) -> Result<Vec<u8>, KeyboardError> {
        self.transport
            .query_raw(0xEB, &[3, page], ChecksumType::Bit7)
            .map_err(Into::into)
    }

    /// Send a raw command and accept any non-empty reply (no command echo).
    ///
    /// For paged/no-echo responses such as the calibration-flash dump
    /// (`0xE9`), where the first payload byte is data rather than an echo.
    pub fn query_raw_data(&self, cmd_byte: u8, data: &[u8]) -> Result<Vec<u8>, KeyboardError> {
        let resp = self
            .transport
            .query_raw(cmd_byte, data, ChecksumType::Bit7)?;
        Ok(resp)
    }

    /// Send raw command without expecting response
    pub fn send_raw_cmd(&self, cmd_byte: u8, data: &[u8]) -> Result<(), KeyboardError> {
        self.transport
            .send_command(cmd_byte, data, ChecksumType::Bit7)?;
        Ok(())
    }
    /// Send a raw command with **no** inter-command flow-control delay, for
    /// high-rate streaming (audio visualizer, screen color). Plain
    /// [`send_raw_cmd`] sleeps `DEFAULT_DELAY_MS` (100ms) after every send —
    /// fine for config commands, but it caps streaming at ~10Hz. The device
    /// renders these every main-loop pass (hundreds of Hz), so the only pacing
    /// should be the caller's frame loop.
    ///
    /// [`send_raw_cmd`]: Self::send_raw_cmd
    pub fn send_raw_cmd_fast(&self, cmd_byte: u8, data: &[u8]) -> Result<(), KeyboardError> {
        self.transport
            .send_command_with_delay(cmd_byte, data, ChecksumType::Bit7, 0)?;
        Ok(())
    }

    // === Rapid Trigger flavour (ry5088-flasher firmware EXTENSION) ===

    /// Read the Rapid Trigger flavour. Returns `0` = traditional, `1` =
    /// continuous (CRT). This is a firmware extension (`GET_RTMODE`, opcode
    /// 0x9F) that stock RongYuan firmware does not implement — there the reply
    /// is just the opcode echo and this returns 0.
    pub fn get_rt_flavour(&self) -> Result<u8, KeyboardError> {
        let resp = self
            .transport
            .query_command(RT_FLAVOUR_GET, &[], ChecksumType::Bit7)?;
        // 0 = bounded/standard, 1 = continuous (stock CRT), 2 = relative.
        Ok(resp.get(1).copied().unwrap_or(0) & 3u8)
    }

    /// Set the Rapid Trigger flavour: `0` = bounded, `1` = continuous (CRT),
    /// `2` = relative (Wooting-like peak/valley tracking).
    /// Firmware extension (`SET_RTMODE`, opcode 0x1F). See [`Self::get_rt_flavour`].
    pub fn set_rt_flavour(&self, mode: u8) -> Result<(), KeyboardError> {
        if mode > 2 {
            return Err(KeyboardError::InvalidParameter(format!(
                "RT flavour must be 0, 1 or 2 (got {mode})"
            )));
        }
        let data = [mode];
        self.transport
            .send_command(RT_FLAVOUR_SET, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    /// Read the current Turbo mode: `0` = off (normal scan + RGB), `1` = on (blackout), `2` = dim (static 1/4 RGB).
    ///
    /// Turbo and priority scan are orthogonal: either, both, or neither may be
    /// active.
    pub fn get_turbo_mode(&self) -> Result<u8, KeyboardError> {
        let resp = self
            .transport
            .query_command(TURBO_MODE_GET, &[], ChecksumType::Bit7)?;
        let mode = resp.get(1).copied().unwrap_or(0);
        match mode {
            0..=2 => Ok(mode),
            other => Err(KeyboardError::UnexpectedResponse(format!(
                "turbo mode out of range: {other}"
            ))),
        }
    }

    /// Set Turbo mode: `0` = off, `1` = on (blackout + Caps Lock locked), `2` = dim (static 1/4 RGB + Caps Lock locked).
    pub fn set_turbo_mode(&self, mode: u8) -> Result<(), KeyboardError> {
        if mode > 2 {
            return Err(KeyboardError::InvalidParameter(format!(
                "turbo mode must be 0 (off), 1 (on/blackout), or 2 (dim), got {mode} — use the priority command for scan clusters"
            )));
        }
        let data = [mode];
        self.transport
            .send_command(TURBO_MODE_SET, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    // === Benchmark Telemetry (firmware extension) ===

    /// Enable or disable firmware hardware cycle profiling.
    pub fn set_benchmark_mode(&self, enabled: bool) -> Result<(), KeyboardError> {
        let data = [if enabled { 1u8 } else { 0u8 }];
        self.transport
            .send_command(BENCH_MODE_SET, &data, ChecksumType::Bit7)?;
        Ok(())
    }

    /// Read benchmark telemetry from firmware ARM DWT cycle counter.
    pub fn get_benchmark_telemetry(&self) -> Result<BenchmarkTelemetry, KeyboardError> {
        let resp = self
            .transport
            .query_command(BENCH_MODE_GET, &[], ChecksumType::Bit7)?;
        // resp[1] = enabled flag
        // resp[2..5]   = min cycles (u32 LE)
        // resp[6..9]   = max cycles (u32 LE)
        // resp[10..13] = last cycles (u32 LE)
        // resp[14..17] = avg cycles (u32 LE)
        // resp[18..21] = sample count (u32 LE)
        // resp[22..25] = max matrix-scan body cycles (u32 LE)
        // resp[26..29] = avg matrix-scan body cycles (u32 LE)
        // resp[30..33] = max post-scan gap cycles (u32 LE)
        // resp[34..37] = avg post-scan gap cycles (u32 LE)
        // resp[38..53] = to-post and post-tail max/avg cycles (u32 LE each)
        // resp[54..61] = post-scan routine duration max/avg cycles (u32 LE)
        let parse_u32 = |offset: usize| -> u32 {
            let mut bytes = [0u8; 4];
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = resp.get(offset + i).copied().unwrap_or(0);
            }
            u32::from_le_bytes(bytes)
        };

        Ok(BenchmarkTelemetry {
            enabled: resp.get(1).copied().unwrap_or(0) != 0,
            min_cycles: parse_u32(2),
            max_cycles: parse_u32(6),
            last_cycles: parse_u32(10),
            avg_cycles: parse_u32(14),
            sample_count: parse_u32(18),
            scan_max_cycles: parse_u32(22),
            scan_avg_cycles: parse_u32(26),
            post_max_cycles: parse_u32(30),
            post_avg_cycles: parse_u32(34),
            to_post_max_cycles: parse_u32(38),
            to_post_avg_cycles: parse_u32(42),
            post_tail_max_cycles: parse_u32(46),
            post_tail_avg_cycles: parse_u32(50),
            post_dur_max_cycles: parse_u32(54),
            post_dur_avg_cycles: parse_u32(58),
        })
    }

    /// Number of log2 buckets in the pass-period histogram.
    pub const BENCH_HIST_BUCKETS: usize = 16;

    /// Inclusive upper cycle count of one histogram bucket. Bucket 0 is
    /// 0..=127 cycles and each next bucket doubles; the top bucket is
    /// open-ended, so this is a lower bound there.
    pub fn bench_hist_bucket_upper(bucket: usize) -> u32 {
        if bucket == 0 {
            127
        } else {
            (1u32 << (7 + bucket)).saturating_sub(1)
        }
    }

    /// Read the pass-period log2 histogram (`GET_BENCH` page 1).
    ///
    /// The response is raw data with no command echo, so this uses the
    /// no-echo query path. Counts are per bucket; percentiles are a host
    /// concern. Returns an error on firmware that predates the page.
    pub fn get_benchmark_histogram(&self) -> Result<[u32; Self::BENCH_HIST_BUCKETS], KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[1], ChecksumType::Bit7)?;
        let need = Self::BENCH_HIST_BUCKETS * 4;
        if resp.len() < need {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench histogram: got {} bytes, expected {need}",
                resp.len()
            )));
        }
        let mut out = [0u32; Self::BENCH_HIST_BUCKETS];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]]);
        }
        Ok(out)
    }

    /// Read edge-to-USB-IN latency counters (`GET_BENCH` page 2).
    ///
    /// The edge is a HID key press; the completion is the boot-keyboard IN
    /// endpoint. Values are DWT cycles (divide by HCLK for time).
    pub fn get_benchmark_in_latency(&self) -> Result<InLatency, KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[2], ChecksumType::Bit7)?;
        if resp.len() < 48 {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench IN latency: got {} bytes, expected 48",
                resp.len()
            )));
        }
        let word = |i: usize| {
            u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]])
        };
        let mut ep_max_cycles = [0u32; 8];
        for (i, slot) in ep_max_cycles.iter_mut().enumerate() {
            *slot = word(i);
        }
        Ok(InLatency {
            ep_max_cycles,
            avg_cycles: word(8),
            samples: word(9),
            edges: word(10),
            last_ep: word(11),
        })
    }

    /// Columns in the per-column scan-body table (the RY5088 matrix is 14 wide).
    pub const BENCH_COL_MAX: usize = 14;

    /// Read the per-column scan-body max (`GET_BENCH` page 3), in DWT cycles.
    pub fn get_benchmark_column_max(&self) -> Result<[u32; Self::BENCH_COL_MAX], KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[3], ChecksumType::Bit7)?;
        let need = Self::BENCH_COL_MAX * 4;
        if resp.len() < need {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench column max: got {} bytes, expected {need}",
                resp.len()
            )));
        }
        let mut out = [0u32; Self::BENCH_COL_MAX];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]]);
        }
        Ok(out)
    }

    /// Read the per-column pass counts (`GET_BENCH` page 6).
    ///
    /// This is the visit frequency the per-column max cannot show, so it is
    /// what actually validates Priority Scan's column boost.
    pub fn get_benchmark_column_count(&self) -> Result<[u32; Self::BENCH_COL_MAX], KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[6], ChecksumType::Bit7)?;
        let need = Self::BENCH_COL_MAX * 4;
        if resp.len() < need {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench column count: got {} bytes, expected {need}",
                resp.len()
            )));
        }
        let mut out = [0u32; Self::BENCH_COL_MAX];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]]);
        }
        Ok(out)
    }

    /// Read per-handler cycle attribution (`GET_BENCH` page 4).
    ///
    /// Order matches [`HandlerPerf::NAMES`]; values are DWT cycles.
    pub fn get_benchmark_handler_perf(&self) -> Result<HandlerPerf, KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[4], ChecksumType::Bit7)?;
        if resp.len() < 60 {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench handler perf: got {} bytes, expected 60",
                resp.len()
            )));
        }
        let word = |i: usize| {
            u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]])
        };
        let mut out = HandlerPerf::default();
        for h in 0..HandlerPerf::NAMES.len() {
            out.max_cycles[h] = word(h * 3);
            out.avg_cycles[h] = word(h * 3 + 1);
            out.samples[h] = word(h * 3 + 2);
        }
        Ok(out)
    }

    /// Read HCLK and the USB/TIM4 ISR brackets (`GET_BENCH` page 5).
    ///
    /// Shares the `bench_perf` capability bit: the 16-bit capability field is
    /// full and this page was added in the same build.
    pub fn get_benchmark_isr(&self) -> Result<IsrPerf, KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[5], ChecksumType::Bit7)?;
        if resp.len() < 36 {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench ISR page: got {} bytes, expected 36",
                resp.len()
            )));
        }
        let word = |i: usize| {
            u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]])
        };
        Ok(IsrPerf {
            hclk_hz: word(0),
            usb_max_cycles: word(1),
            usb_avg_cycles: word(2),
            usb_samples: word(3),
            post_wait_max_cycles: word(4),
            post_wait_avg_cycles: word(5),
            post_wait_samples: word(6),
            usb_entries: word(7),
            pending_arms: word(8),
            post_edge_max_cycles: word(9),
            post_edge_avg_cycles: word(10),
            post_edge_samples: word(11),
            direct_edge_max_cycles: word(12),
            direct_edge_avg_cycles: word(13),
            direct_edge_samples: word(14),
        })
    }

    /// Read the full actuation-crossing -> EP1 IN latency (`GET_BENCH` page 7).
    ///
    /// Unlike [`Self::get_benchmark_in_latency`], the start is the depth
    /// crossing in the dispatch hook, so scan wait and filter lag are included.
    pub fn get_benchmark_edge_to_in(&self) -> Result<EdgeToIn, KeyboardError> {
        let resp = self
            .transport
            .query_raw(BENCH_MODE_GET, &[7], ChecksumType::Bit7)?;
        if resp.len() < 12 {
            return Err(KeyboardError::UnexpectedResponse(format!(
                "bench edge->IN: got {} bytes, expected 12",
                resp.len()
            )));
        }
        let word = |i: usize| {
            u32::from_le_bytes([resp[i * 4], resp[i * 4 + 1], resp[i * 4 + 2], resp[i * 4 + 3]])
        };
        Ok(EdgeToIn {
            max_cycles: word(0),
            avg_cycles: word(1),
            samples: word(2),
        })
    }

    // === Priority Scan (firmware extension) ===

    /// Read the current priority scan state.
    ///
    /// Returns `(mode, mask)` where `mode` is:
    /// - `0` = off (full matrix every pass)
    /// - `1` = FPS/WASD preset
    /// - `2` = MOBA preset
    /// - `0xFF` = custom 64-bit mask
    ///
    /// `mask` is the active 64-bit key bitmask (little-endian).
    pub fn get_priority_mask(&self) -> Result<(u8, u64), KeyboardError> {
        let resp = self
            .transport
            .query_command(PRIORITY_MASK_GET, &[], ChecksumType::Bit7)?;
        // resp[0] = echo cmd, resp[1] = mode, resp[2..9] = 8-byte LE mask
        let mode = resp.get(1).copied().unwrap_or(0);
        let mut mask = 0u64;
        for i in 0..8 {
            mask |= (resp.get(2 + i).copied().unwrap_or(0) as u64) << (i * 8);
        }
        Ok((mode, mask))
    }

    /// Set priority scan mode.
    ///
    /// - `mode = 0`: off — restore full stock matrix scan
    /// - `mode = 1`: FPS/WASD preset (Shift, Ctrl, Q,A,W,S,E,D,R,F,Space)
    /// - `mode = 2`: MOBA preset (1-4, Q,W,E,R,D,F,B,Space)
    /// - `mode = 0xFF`: custom — `mask` encodes which of the 64 key positions to prioritise
    pub fn set_priority_mask(&self, mode: u8, mask: u64) -> Result<(), KeyboardError> {
        let mut data = [0u8; 9];
        data[0] = mode;
        for i in 0..8 {
            data[1 + i] = ((mask >> (i * 8)) & 0xFF) as u8;
        }
        // Must use ChecksumType::None: Bit7 overwrites payload byte 6 (report[8]) with
        // a checksum, which would corrupt bits 40..47 of the 64-bit key bitmask.
        self.transport
            .send_command(PRIORITY_MASK_SET, &data, ChecksumType::None)?;
        Ok(())
    }

    // === Key Matrix (Key Remapping) ===

    /// Read a keymatrix layer for a profile.
    ///
    /// Both coordinates are explicit on purpose: an earlier `get_keymatrix(profile,
    /// pages)` wrapper defaulted the layer to 0, and every caller read its surviving
    /// argument as a layer — so `keymatrix 1` and the keymap loader silently worked
    /// on profile 1 instead of layer 1.
    ///
    /// # Arguments
    /// * `profile` - Profile index (0-3)
    /// * `layer` - Keymatrix layer 0-3. Layers 0/1 are the key's Base and Layer1
    ///   outputs; in DKS mode the firmware reinterprets all four as output slots.
    ///   The Fn layer is a separate store — see [`get_fn_keymatrix`](Self::get_fn_keymatrix).
    /// * `num_pages` - Number of pages to read (8 for full 126-key matrix)
    ///
    /// # Returns
    /// Raw key matrix data (4 bytes per key: `[config_type, b1, b2, b3]`)
    pub fn get_keymatrix(
        &self,
        profile: Profile,
        layer: KeymatrixLayer,
        num_pages: usize,
    ) -> Result<Vec<u8>, KeyboardError> {
        let mut all_data = Vec::new();

        for page in 0..num_pages {
            let query = GetKeyMatrixData {
                profile: profile.get(),
                magic: 0xFF,
                page: page as u8,
                layer: layer.get(),
            };

            // `?`, never a skip, and a length-checked page. Callers index this buffer
            // by `key_index * 4`, so dropping — or shortening — 64 bytes mid-stream
            // slides every later key's binding onto the wrong key, and it still looks
            // like a successful read.
            let resp = self.transport.query_page(
                self.commands.get_keymatrix,
                query.as_bytes(),
                ChecksumType::Bit7,
                INPUT_REPORT_SIZE,
            )?;
            all_data.extend_from_slice(&resp);
        }

        if all_data.is_empty() {
            Err(KeyboardError::UnexpectedResponse(
                "No keymatrix data".into(),
            ))
        } else {
            Ok(all_data)
        }
    }

    /// Read the Fn layer key matrix using GET_FN (0x90).
    ///
    /// Unlike [`get_keymatrix`](Self::get_keymatrix) which reads base remaps via GET_KEYMATRIX (0x8A),
    /// this reads the actual Fn layer bindings (media keys, LED controls, etc.)
    /// via the dedicated GET_FN command.
    ///
    /// # Arguments
    /// * `profile` - Profile index (0-3)
    /// * `sys` - OS mode: 0=Windows, 1=Mac
    /// * `num_pages` - Number of pages to read (8 for full matrix)
    pub fn get_fn_keymatrix(
        &self,
        profile: Profile,
        sys: u8,
        num_pages: usize,
    ) -> Result<Vec<u8>, KeyboardError> {
        let mut all_data = Vec::new();

        for page in 0..num_pages {
            let query = GetFnData {
                sys,
                profile: profile.get(),
                magic: 0xFF,
                page: page as u8,
            };
            // Same offset hazard as `get_keymatrix`.
            let resp = self.transport.query_page(
                cmd::GET_FN,
                query.as_bytes(),
                ChecksumType::Bit7,
                INPUT_REPORT_SIZE,
            )?;
            all_data.extend_from_slice(&resp);
        }

        if all_data.is_empty() {
            Err(KeyboardError::UnexpectedResponse(
                "GET_FN returned no data".into(),
            ))
        } else {
            Ok(all_data)
        }
    }

    /// Write a key's 4-byte config to the Fn layer (SET_FN, 0x10) on the Windows (`sys = 0`) table.
    ///
    /// The Fn layer is a separate store from the keymatrix; an all-zero entry there
    /// is transparent fall-through rather than silence. Every `SET_FN` marks the
    /// config dirty for flash persistence, so settle before returning.
    pub fn set_fn_config(
        &self,
        profile: Profile,
        key_index: u8,
        config: [u8; 4],
    ) -> Result<(), KeyboardError> {
        self.set_fn_config_for_sys(0, profile, key_index, config)
    }

    /// Write a key's 4-byte config to the Fn layer (SET_FN, 0x10) for an explicit
    /// `sys`/OS table (`0` = Win, `1` = Mac) and profile/Fn-layer slot (`0..=3`).
    pub fn set_fn_config_for_sys(
        &self,
        sys: u8,
        profile: Profile,
        key_index: u8,
        config: [u8; 4],
    ) -> Result<(), KeyboardError> {
        self.transport.send_with_delay(
            &SetFnData::new(sys, profile.get(), key_index, config)?,
            MAGNETISM_SETTLE_MS,
        )?;
        Ok(())
    }

    /// Positions in the Fn table: 126 slots × 4 bytes = 504 bytes.
    pub const FN_TABLE_POSITIONS: usize = 126;
    /// Bytes in the Fn table.
    pub const FN_TABLE_BYTES: usize = Self::FN_TABLE_POSITIONS * 4;

    /// Write the whole Fn table for one OS/profile in the vendor's paged form
    /// (`SET_FN 0x10`: page at [4], chunk length at [5], last/commit at [6]).
    ///
    /// Ten pages are sent: pages 0-8 carry 56 bytes each and page 9 is empty
    /// with the commit flag, exactly like the vendor app. One settle is paid at
    /// the end instead of one per key.
    pub fn set_fn_matrix_paged(
        &self,
        sys: u8,
        profile: Profile,
        data: &[u8],
    ) -> Result<(), KeyboardError> {
        const PAGE: usize = 56;
        const PAGES: usize = 10;
        if data.len() < Self::FN_TABLE_BYTES {
            return Err(KeyboardError::InvalidParameter(format!(
                "Fn table needs {} bytes, got {}",
                Self::FN_TABLE_BYTES,
                data.len()
            )));
        }
        for page in 0..PAGES {
            let is_last = page == PAGES - 1;
            let chunk = if is_last {
                &[][..]
            } else {
                &data[page * PAGE..(page + 1) * PAGE]
            };
            // [sys, profile, 0xFF, page, chunkLen, last, checksum-slot, payload...]
            let mut payload = Vec::with_capacity(7 + PAGE);
            payload.extend_from_slice(&[
                sys,
                profile.get(),
                0xFF,
                page as u8,
                chunk.len() as u8,
                u8::from(is_last),
                0,
            ]);
            payload.extend_from_slice(chunk);
            payload.resize(7 + PAGE, 0);
            self.transport.send_command_with_delay(
                cmd::SET_FN,
                &payload,
                ChecksumType::Bit7,
                if is_last { MAGNETISM_SETTLE_MS } else { 5 },
            )?;
        }
        Ok(())
    }

    /// Set a single key's mapping (base layer only).
    ///
    /// For layer-aware remapping, use [`set_keymatrix_config`](Self::set_keymatrix_config)
    /// or [`set_fn_config`](Self::set_fn_config).
    pub fn set_keymatrix(
        &self,
        profile: Profile,
        key_index: u8,
        hid_code: u8,
        enabled: bool,
        layer: KeymatrixLayer,
    ) -> Result<(), KeyboardError> {
        let pkt = SetKeyMatrixData::new(
            profile.get(),
            key_index,
            layer.get(),
            enabled,
            [0, 0, hid_code, 0],
        )?;
        self.transport.send_command(
            self.commands.set_keymatrix,
            &pkt.to_data(),
            ChecksumType::Bit7,
        )?;
        Ok(())
    }

    /// Clear a key's entry on an *overlay* layer, where an all-zero config means
    /// transparent fall-through to the base layer.
    ///
    /// Not valid for keymatrix layer 0: the base layer has no ROM fallback, so an
    /// all-zero entry there silences the key. Reset it by writing the position's
    /// factory keycode instead.
    pub fn reset_key(&self, layer: Layer, key_index: u8) -> Result<(), KeyboardError> {
        match layer {
            Layer::Base => Err(KeyboardError::InvalidParameter(
                "base layer has no ROM fallback; write the factory keycode instead".into(),
            )),
            Layer::Fn => self.set_fn_config(self.active_profile(), key_index, [0, 0, 0, 0]),
            Layer::Layer1 => self.set_keymatrix_config(
                self.active_profile(),
                key_index,
                KeymatrixLayer::try_from(1).expect("1 is in range"),
                [0, 0, 0, 0],
                true,
            ),
        }
    }

    /// Swap two keys, exchanging their full 4-byte keymatrix entries.
    ///
    /// Swapping only the usage byte used to turn a chord, modifier or macro
    /// binding into a plain key (`[0,0,usage,0]`). The entries are exchanged
    /// verbatim so every binding type survives.
    pub fn swap_keys(
        &self,
        profile: Profile,
        key_a: u8,
        entry_a: [u8; 4],
        key_b: u8,
        entry_b: [u8; 4],
    ) -> Result<(), KeyboardError> {
        self.set_keymatrix_config(profile, key_a, KeymatrixLayer::BASE, entry_b, true)?;
        self.set_keymatrix_config(profile, key_b, KeymatrixLayer::BASE, entry_a, true)
    }

    // === Macros ===

    /// Get macro data for a macro slot
    ///
    /// # Arguments
    /// * `macro_index` - Macro slot number (0-based)
    ///
    /// # Returns
    /// Raw macro data: [2-byte repeat count (LE), then 2-byte events (keycode, flags)]
    pub fn get_macro(&self, macro_index: MacroSlot) -> Result<Vec<u8>, KeyboardError> {
        let mut all_data = Vec::new();

        for page in 0..4u8 {
            let query = GetMacroData {
                macro_index: macro_index.get(),
                page,
            };

            // A skipped page shifts the rest of the macro, and the shifted bytes then
            // parse as a plausible-but-wrong keystroke sequence — so propagate.
            let resp = self.transport.query_page(
                cmd::GET_MACRO,
                query.as_bytes(),
                ChecksumType::Bit7,
                INPUT_REPORT_SIZE,
            )?;

            // Skip command echo if present (some transports may add it)
            let start = if !resp.is_empty() && resp[0] == cmd::GET_MACRO {
                1
            } else {
                0
            };
            if resp.len() > start {
                all_data.extend_from_slice(&resp[start..]);
            }

            // Check for 4 consecutive zeros (end marker)
            if resp[start..].windows(4).any(|w| w == [0, 0, 0, 0]) {
                break;
            }
        }

        if all_data.is_empty() {
            Err(KeyboardError::UnexpectedResponse("No macro data".into()))
        } else if all_data.iter().all(|&b| b == 0xFF) {
            // Uninitialized slot — treat as empty
            Ok(vec![0, 0]) // repeat_count=0, no events
        } else {
            Ok(all_data)
        }
    }

    /// Bytes in one macro slot (the firmware flash stride is 0x100).
    pub const MACRO_SLOT_BYTES: usize = 256;

    /// Set macro data for a macro slot
    ///
    /// # Arguments
    /// * `macro_index` - Macro slot number (0-based)
    /// * `events` - List of (keycode, is_down, delay_ms) tuples with u16 delay
    /// * `repeat_count` - How many times to repeat the macro
    ///
    /// Events use variable-length encoding:
    /// - Short delay (0-127ms): 2 bytes `[keycode, direction_bit | delay]`
    /// - Long delay (128+ms): 4 bytes `[keycode, direction_bit, delay_lo, delay_hi]`
    pub fn set_macro(
        &self,
        macro_index: MacroSlot,
        events: &[(u8, bool, u16)],
        repeat_count: u16,
    ) -> Result<(), KeyboardError> {
        // Build macro data
        let mut macro_data = Vec::with_capacity(256);

        // 2-byte repeat count (little-endian)
        macro_data.push((repeat_count & 0xFF) as u8);
        macro_data.push((repeat_count >> 8) as u8);

        // Add events with variable-length encoding
        // Short format (1-127ms): 2 bytes [keycode, direction_bit | delay]
        // Long format (0ms or 128+ms): 4 bytes [keycode, direction_bit, delay_lo, delay_hi]
        // Note: 0ms uses long format to avoid ambiguity with the parser
        // (the parser treats low-7-bits==0 as long format indicator)
        for &(keycode, is_down, delay) in events {
            macro_data.push(keycode);
            if (1..=127).contains(&delay) {
                // Short format
                let flags = if is_down {
                    0x80 | (delay as u8)
                } else {
                    delay as u8
                };
                macro_data.push(flags);
            } else {
                // Long format (0ms or 128+ms)
                let flags = if is_down { 0x80 } else { 0x00 };
                macro_data.push(flags);
                macro_data.push((delay & 0xFF) as u8);
                macro_data.push((delay >> 8) as u8);
            }
        }

        // Refuse before sending anything: the page loop would otherwise write
        // several full pages and only then fail at the chunk limit, leaving a
        // truncated macro on the device.
        if macro_data.len() > Self::MACRO_SLOT_BYTES {
            return Err(KeyboardError::InvalidParameter(format!(
                "macro is {} bytes; one slot holds {}",
                macro_data.len(),
                Self::MACRO_SLOT_BYTES
            )));
        }

        // Pad to at least fill first page
        while macro_data.len() < 56 {
            macro_data.push(0);
        }

        // Send in pages of 56 bytes
        const PAGE_SIZE: usize = 56;
        let num_pages = macro_data.len().div_ceil(PAGE_SIZE);

        for page in 0..num_pages {
            let start = page * PAGE_SIZE;
            let end = (start + PAGE_SIZE).min(macro_data.len());
            let chunk = &macro_data[start..end];
            let is_last = page == num_pages - 1;

            let macro_cmd =
                SetMacroCommand::new(macro_index.get(), page as u8, is_last, chunk.to_vec())?;

            self.transport.send_command_with_delay(
                self.commands.set_macro,
                &macro_cmd.to_data(),
                ChecksumType::Bit7,
                30,
            )?;
        }

        Ok(())
    }

    /// Write raw macro bytes to a slot (backup restore).
    ///
    /// The data is the same layout [`get_macro`](Self::get_macro) returns:
    /// a 2-byte repeat count followed by variable-length events. Pages are
    /// 56 bytes, with the final one marked last.
    pub fn set_macro_raw(&self, macro_index: MacroSlot, data: &[u8]) -> Result<(), KeyboardError> {
        if data.len() > Self::MACRO_SLOT_BYTES {
            return Err(KeyboardError::InvalidParameter(format!(
                "macro data is {} bytes; one slot holds {}",
                data.len(),
                Self::MACRO_SLOT_BYTES
            )));
        }
        const PAGE_SIZE: usize = 56;
        let pages = data.len().div_ceil(PAGE_SIZE).max(1);
        for page in 0..pages {
            let start = page * PAGE_SIZE;
            let end = (start + PAGE_SIZE).min(data.len());
            let is_last = page + 1 == pages;
            // Pad to a full page like the vendor writer. A short final page
            // left the previous macro's tail bytes in flash, so a restored
            // empty slot still read back as non-empty.
            let mut chunk = data[start..end].to_vec();
            chunk.resize(PAGE_SIZE, 0);
            let cmd = SetMacroCommand::new(
                macro_index.get(),
                page as u8,
                is_last,
                chunk,
            )?;
            self.transport.send_command_with_delay(
                self.commands.set_macro,
                &cmd.to_data(),
                ChecksumType::Bit7,
                30,
            )?;
        }
        Ok(())
    }

    /// Set a text macro (convenience method)
    ///
    /// # Arguments
    /// * `macro_index` - Macro slot number (0-based)
    /// * `text` - Text to type
    /// * `delay_ms` - Delay between keystrokes in ms
    /// * `repeat` - How many times to repeat
    pub fn set_text_macro(
        &self,
        macro_index: MacroSlot,
        text: &str,
        delay_ms: u16,
        repeat: u16,
    ) -> Result<(), KeyboardError> {
        use crate::hid_codes::char_to_hid;

        const LSHIFT: u8 = 0xE1; // Left Shift HID code
        let mut events = Vec::new();

        for ch in text.chars() {
            if let Some((keycode, needs_shift)) = char_to_hid(ch) {
                if needs_shift {
                    events.push((LSHIFT, true, 0u16)); // Shift down
                    events.push((keycode, true, delay_ms)); // Key down
                    events.push((keycode, false, 0u16)); // Key up
                    events.push((LSHIFT, false, delay_ms)); // Shift up
                } else {
                    events.push((keycode, true, delay_ms)); // Key down
                    events.push((keycode, false, delay_ms)); // Key up
                }
            }
        }

        self.set_macro(macro_index, &events, repeat)
    }

    /// Assign a macro to a key on any layer.
    ///
    /// * `macro_type` - 0=repeat by count, 1=toggle, 2=hold to repeat
    pub fn assign_macro_to_key(
        &self,
        layer: Layer,
        key_index: u8,
        macro_index: MacroSlot,
        macro_type: u8,
    ) -> Result<(), KeyboardError> {
        let config = [9, macro_type, macro_index.get(), 0];
        match layer.keymatrix_layer() {
            Some(km) => {
                self.set_keymatrix_config(self.active_profile(), key_index, km, config, true)
            }
            None => self.set_fn_config(self.active_profile(), key_index, config),
        }
    }

    /// Remove macro assignment from a key, restoring default behavior.
    pub fn unassign_macro_from_key(
        &self,
        layer: Layer,
        key_index: u8,
    ) -> Result<(), KeyboardError> {
        self.reset_key(layer, key_index)
    }

    // === Device Info ===

    /// Get device VID
    pub fn vid(&self) -> u16 {
        self.transport.device_info().vid
    }

    /// Get device PID
    pub fn pid(&self) -> u16 {
        self.transport.device_info().pid
    }

    /// Get device name
    pub fn device_name(&self) -> String {
        self.transport
            .device_info()
            .product_name
            .clone()
            .unwrap_or_else(|| format!("{:04X}:{:04X}", self.vid(), self.pid()))
    }

    // === Connection ===

    /// Check if the keyboard is still connected
    pub fn is_connected(&self) -> bool {
        self.transport.is_connected()
    }

    /// Close the connection
    pub fn close(&self) -> Result<(), KeyboardError> {
        self.transport.close()?;
        Ok(())
    }

    // === Patch Features ===

    /// Stream a page of per-key RGB data to the LED frame buffer (patched firmware)
    ///
    /// Writes 18 keys of RGB data directly to the WS2812 frame buffer without
    /// touching flash. Call `stream_led_commit()` after sending all pages to
    /// update the LEDs.
    ///
    /// Uses zero delay — the firmware handles 0xE8 instantly (memcpy to frame
    /// buffer), so the default 100ms flow-control delay is unnecessary and would
    /// limit throughput to ~1.4 FPS.
    ///
    /// # Arguments
    /// * `page` - Page index (0-6, each page = 18 keys)
    /// * `rgb_data` - RGB data (up to 54 bytes = 18 keys × 3 bytes)
    pub fn stream_led_page(&self, page: u8, rgb_data: &[u8]) -> Result<(), KeyboardError> {
        let mut data = vec![0u8; 55]; // page + 54 RGB bytes
        data[0] = page;
        let len = rgb_data.len().min(54);
        data[1..1 + len].copy_from_slice(&rgb_data[..len]);
        self.transport
            .send_command_with_delay(cmd::LED_STREAM, &data, ChecksumType::None, 0)?;
        Ok(())
    }

    /// Commit streamed LED data — copies frame buffer to DMA buffer for display
    pub fn stream_led_commit(&self) -> Result<(), KeyboardError> {
        self.transport
            .send_command_with_delay(cmd::LED_STREAM, &[0xFF], ChecksumType::None, 0)?;
        Ok(())
    }

    /// Send sparse overlay update: set specific LEDs by matrix index.
    ///
    /// Each entry is `(matrix_idx, r, g, b)` where `matrix_idx = row*16 + col`.
    /// The firmware maps matrix index to strip index via `static_led_pos_tbl`.
    /// Max 13 entries per packet; larger slices are chunked automatically.
    pub fn stream_led_sparse(&self, entries: &[(u8, u8, u8, u8)]) -> Result<(), KeyboardError> {
        for chunk in entries.chunks(13) {
            let mut data = vec![0u8; 2 + chunk.len() * 4]; // page + count + entries
            data[0] = 0xFD;
            data[1] = chunk.len() as u8;
            for (i, &(idx, r, g, b)) in chunk.iter().enumerate() {
                data[2 + i * 4] = idx;
                data[2 + i * 4 + 1] = r;
                data[2 + i * 4 + 2] = g;
                data[2 + i * 4 + 3] = b;
            }
            self.transport.send_command_with_delay(
                cmd::LED_STREAM,
                &data,
                ChecksumType::None,
                0,
            )?;
        }
        Ok(())
    }

    /// Release LED streaming — signals end of streaming session
    pub fn stream_led_release(&self) -> Result<(), KeyboardError> {
        self.transport
            .send_command_with_delay(cmd::LED_STREAM, &[0xFE], ChecksumType::None, 0)?;
        Ok(())
    }

    /// Write one frame of the stored per-key user animation (`SET_USERGIF 0x12`).
    ///
    /// `colors` is one RGB triple per matrix position (126 positions), in
    /// `col * 6 + row` order. Returns the number of pages sent. This writes the
    /// device's animation storage; callers should confirm before invoking it.
    pub fn write_user_gif_frame(
        &self,
        colors: &[(u8, u8, u8)],
        current_frame: u8,
        frame_num: u8,
        frame_delay: u8,
    ) -> Result<usize, KeyboardError> {
        let pages = led::encode_user_gif_pages(colors, current_frame, frame_num, frame_delay);
        let count = pages.len();
        for page in pages {
            self.transport.send_command_with_delay(
                cmd::SET_USERGIF,
                &page,
                ChecksumType::Bit7,
                1,
            )?;
        }
        Ok(count)
    }

    // ── On-device animation engine (0xEA) ────────────────────────────
    // Uses typed HidCommand/HidResponse from monsgeek-transport::command.

    /// Define an animation on the firmware.
    ///
    /// `keyframes` is a slice of `(t_ticks, color_rgb565, easing)` tuples.
    /// If more than 4 keyframes, sends a DEF_EXT packet automatically.
    pub fn anim_define(
        &self,
        def_id: DefId,
        flags: u8,
        priority: i8,
        duration_ticks: u16,
        keyframes: &[(u16, u16, u8)],
    ) -> Result<(), KeyboardError> {
        use monsgeek_transport::command::{AnimDefine, AnimDefineExt};
        let num_kf = keyframes.len().min(8) as u8;
        // Use query_command (not send) — ensures dongle relay completes
        self.transport.query_command(
            cmd::ANIM_CMD,
            &AnimDefine {
                def_id,
                num_kf,
                flags,
                priority,
                duration_ticks,
                keyframes: keyframes.to_vec(),
            }
            .to_data(),
            ChecksumType::None,
        )?;
        if num_kf > 4 {
            self.transport.query_command(
                cmd::ANIM_CMD,
                &AnimDefineExt {
                    def_id,
                    keyframes: keyframes[4..num_kf as usize].to_vec(),
                }
                .to_data(),
                ChecksumType::None,
            )?;
        }
        Ok(())
    }

    /// Assign keys to an animation definition.
    ///
    /// `keys` is a slice of `(LedPos, phase_offset)` pairs — the *grid* space.
    /// [`Self::anim_query_keys`] reads back the *strip* space; the firmware
    /// converts, so the two are deliberately not the same type.
    /// Chunked automatically for packets > 29 entries.
    pub fn anim_assign(&self, def_id: DefId, keys: &[(LedPos, u8)]) -> Result<(), KeyboardError> {
        use monsgeek_transport::command::AnimAssign;
        for chunk in keys.chunks(29) {
            self.transport.query_command(
                cmd::ANIM_CMD,
                &AnimAssign {
                    def_id,
                    keys: chunk.iter().map(|&(p, off)| (p.get(), off)).collect(),
                }
                .to_data(),
                ChecksumType::None,
            )?;
        }
        Ok(())
    }

    /// Cancel a specific animation definition and release its keys.
    pub fn anim_cancel(&self, def_id: DefId) -> Result<(), KeyboardError> {
        self.transport.query_command(
            cmd::ANIM_CMD,
            &monsgeek_transport::command::AnimCancel { def_id }.to_data(),
            ChecksumType::None,
        )?;
        Ok(())
    }

    /// Clear all animations and overlay.
    pub fn anim_clear(&self) -> Result<(), KeyboardError> {
        self.transport.query_command(
            cmd::ANIM_CMD,
            &monsgeek_transport::command::AnimClear.to_data(),
            ChecksumType::None,
        )?;
        Ok(())
    }

    /// Query animation engine status.
    ///
    /// Returns `None` if the firmware doesn't support the animation engine.
    pub fn anim_query(&self) -> Result<Option<AnimStatus>, KeyboardError> {
        use monsgeek_transport::command::{AnimQuery, AnimQueryResponse};
        match self
            .transport
            .query::<AnimQuery, AnimQueryResponse>(&AnimQuery)
        {
            Ok(r) => Ok(Some(AnimStatus {
                active_count: r.active_count,
                frame_count: r.frame_count,
                overlay_active: r.overlay_active,
                // A slot id outside 0-7 is firmware the driver does not
                // understand; drop the entry rather than address a wrong slot.
                defs: r
                    .defs
                    .into_iter()
                    .filter_map(|d| {
                        Some(AnimDefStatus {
                            id: DefId::try_from(d.id).ok()?,
                            num_kf: d.num_kf,
                            flags: d.flags,
                            priority: d.priority,
                            key_count: d.key_count,
                            duration_ticks: d.duration_ticks,
                        })
                    })
                    .collect(),
            })),
            Err(monsgeek_transport::TransportError::InvalidResponse { .. }) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Query key assignments for an animation definition slot.
    ///
    /// Returns `(StripIdx, phase_offset)` pairs for all keys assigned to the def.
    ///
    /// Note the asymmetry with [`Self::anim_assign`], which takes [`LedPos`]:
    /// the firmware stores its key table in strip order. Round-tripping needs a
    /// deliberate conversion through the firmware's `static_led_pos_tbl`.
    pub fn anim_query_keys(&self, def_id: DefId) -> Result<Vec<(StripIdx, u8)>, KeyboardError> {
        use monsgeek_transport::command::{AnimQueryKeys, AnimQueryKeysResponse};
        match self
            .transport
            .query::<AnimQueryKeys, AnimQueryKeysResponse>(&AnimQueryKeys { def_id })
        {
            Ok(r) => Ok(r
                .keys
                .into_iter()
                .map(|(i, off)| (StripIdx::new(i), off))
                .collect()),
            Err(_) => Ok(Vec::new()),
        }
    }

    /// Query patch info from modded firmware
    ///
    /// Returns `Some(PatchInfo)` if the keyboard is running patched firmware,
    /// `None` if it's running stock firmware (response doesn't contain the
    /// expected magic bytes).
    pub fn get_patch_info(&self) -> Result<Option<PatchInfo>, KeyboardError> {
        let resp = self
            .transport
            .query_raw(cmd::GET_PATCH_INFO, &[], ChecksumType::Bit7)?;

        // Support both framings: [magic_hi, magic_lo, ...] (payload only)
        // and [echo, magic_hi, magic_lo, ...] (echo + payload)
        let (ver_off, caps_off, name_off) = if resp.len() >= 6 && resp[0] == 0xCA && resp[1] == 0xFE {
            (2, 3, 5)
        } else if resp.len() >= 7 && resp[1] == 0xCA && resp[2] == 0xFE {
            (3, 4, 6)
        } else {
            return Ok(None);
        };
        let version = resp[ver_off];
        let capabilities = u16::from_le_bytes([resp[caps_off], resp[caps_off + 1]]);
        let name_end = resp.len().min(name_off + 8);
        let name_bytes = &resp[name_off..name_end];
        let name_len = name_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_bytes.len());
        let name = String::from_utf8_lossy(&name_bytes[..name_len]).to_string();
        Ok(Some(PatchInfo {
            version,
            capabilities,
            name,
        }))
    }

    /// Query dongle patch info via HID Feature Report ID 8.
    ///
    /// Returns `Some(PatchInfo)` if the dongle is running patched firmware,
    /// `None` if it's stock or the transport doesn't support it (wired/BLE).
    pub fn get_dongle_patch_info(&self) -> Result<Option<PatchInfo>, KeyboardError> {
        let Some(buf) = self.transport.inner().get_dongle_patch_info()? else {
            return Ok(None);
        };
        // buf[0] = report ID 8, buf[1..2] = magic, buf[3] = ver,
        // buf[4..5] = caps LE16, buf[6..] = name
        if buf.len() < 8 || buf[1] != 0xCA || buf[2] != 0xFE {
            return Ok(None);
        }
        let version = buf[3];
        let capabilities = u16::from_le_bytes([buf[4], buf[5]]);
        let name_end = buf.len().min(14);
        let name_bytes = &buf[6..name_end];
        let name_len = name_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_bytes.len());
        let name = String::from_utf8_lossy(&name_bytes[..name_len]).to_string();
        Ok(Some(PatchInfo {
            version,
            capabilities,
            name,
        }))
    }

    /// Subscribe to timestamped vendor events via broadcast channel
    ///
    /// Returns a receiver for asynchronous vendor event notifications.
    /// Events are pushed from a dedicated reader thread with near-zero latency
    /// when data arrives. Each event includes a timestamp (seconds since transport
    /// was opened) for accurate timing in visualizations.
    ///
    /// Returns None if event subscriptions are not supported (no input endpoint).
    pub fn subscribe_events(&self) -> Option<tokio::sync::broadcast::Receiver<TimestampedEvent>> {
        self.transport.subscribe_events()
    }
}

/// A single parsed macro event
#[derive(Debug, Clone)]
pub struct MacroEvent {
    pub keycode: u8,
    pub is_down: bool,
    pub delay_ms: u16,
}

/// Parse raw macro data into repeat count and structured events.
///
/// Input `data` should be the full macro data (starting with 2-byte LE repeat count).
/// Events use variable-length encoding:
/// - Short delay (0-127ms): 2 bytes `[keycode, direction_bit | delay]`
/// - Long delay (128+ms): 4 bytes `[keycode, direction_bit, delay_lo, delay_hi]`
///
/// Returns `(repeat_count, events)`. Stops on `[0, 0]` end marker or end of data.
pub fn parse_macro_events(data: &[u8]) -> (u16, Vec<MacroEvent>) {
    if data.len() < 2 {
        return (0, Vec::new());
    }

    let repeat_count = u16::from_le_bytes([data[0], data[1]]);
    let mut events = Vec::new();
    let mut pos = 2;

    while pos + 1 < data.len() {
        let keycode = data[pos];
        let flags = data[pos + 1];

        // End marker: [0, 0]
        if keycode == 0 && flags == 0 {
            break;
        }

        let is_down = (flags & 0x80) != 0;
        let delay_low_bits = flags & 0x7F;

        if delay_low_bits == 0 && pos + 3 < data.len() {
            // Long format: direction-only byte followed by 16-bit LE delay
            let delay_ms = u16::from_le_bytes([data[pos + 2], data[pos + 3]]);
            events.push(MacroEvent {
                keycode,
                is_down,
                delay_ms,
            });
            pos += 4;
        } else {
            // Short format: delay encoded in low 7 bits
            events.push(MacroEvent {
                keycode,
                is_down,
                delay_ms: delay_low_bits as u16,
            });
            pos += 2;
        }
    }

    (repeat_count, events)
}

#[cfg(test)]
mod tests {
    use super::{
        BenchmarkTelemetry, KeymatrixLayer, KeyboardInterface, Layer, MacroSlot, MagnetismMode,
        Profile, ProtocolFamily, resolve_slot0,
    };
    use crate::led::{LedMode, LedParams, RgbColor, SideLedMode};
    use crate::screen::ScreenColorMode;
    use monsgeek_transport::{
        ChecksumType, FlowControlTransport, Transport, TransportDeviceInfo, TransportError,
        TransportType, VendorEvent,
    };
    use std::sync::{Arc, Mutex};

    /// Records every feature report the flow-control layer sends, so a paged
    /// write can be checked byte for byte without a device.
    struct RecordingTransport {
        sent: Mutex<Vec<(u8, Vec<u8>)>>,
        info: TransportDeviceInfo,
    }

    impl RecordingTransport {
        fn new() -> Self {
            Self {
                sent: Mutex::new(Vec::new()),
                info: TransportDeviceInfo {
                    vid: 0x3151,
                    pid: 0x502D,
                    is_dongle: false,
                    transport_type: TransportType::HidWired,
                    device_path: String::new(),
                    serial: None,
                    product_name: None,
                },
            }
        }
    }

    impl Transport for RecordingTransport {
        fn send_report(
            &self,
            cmd: u8,
            data: &[u8],
            _checksum: ChecksumType,
        ) -> Result<(), TransportError> {
            self.sent.lock().unwrap().push((cmd, data.to_vec()));
            Ok(())
        }
        fn read_report(&self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Timeout)
        }
        fn read_event(&self, _timeout_ms: u32) -> Result<Option<VendorEvent>, TransportError> {
            Ok(None)
        }
        fn device_info(&self) -> &TransportDeviceInfo {
            &self.info
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn close(&self) -> Result<(), TransportError> {
            Ok(())
        }
        fn get_battery_status(&self) -> Result<(u8, bool, bool), TransportError> {
            Ok((100, true, false))
        }
    }

    fn interface(mock: &Arc<RecordingTransport>) -> KeyboardInterface {
        let flow = Arc::new(FlowControlTransport::new(mock.clone()));
        KeyboardInterface::new(flow, 84, true, ProtocolFamily::Ry5088)
    }

    /// The Axis Type table is written exactly like the vendor app: paged form
    /// (flag 1), 56-byte pages, commit only on the final page, 128 positions.
    #[test]
    fn axis_type_write_is_paged_and_commits_once() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);

        let mut values = vec![0u8; KeyboardInterface::AXIS_TYPE_POSITIONS];
        values[0] = 1;
        values[5] = 3;
        values[127] = 5;
        kb.set_axis_types(&values).expect("axis write");

        let sent = mock.sent.lock().unwrap();
        let pages: Vec<&(u8, Vec<u8>)> = sent.iter().filter(|(cmd, _)| *cmd == 0x65).collect();
        assert_eq!(pages.len(), 3, "128 bytes / 56 per page");
        assert_eq!(
            pages.iter().map(|(_, d)| d[0]).collect::<Vec<_>>(),
            vec![0xFC, 0xFC, 0xFC]
        );
        assert_eq!(
            pages.iter().map(|(_, d)| d[1]).collect::<Vec<_>>(),
            vec![1, 1, 1],
            "paged form"
        );
        assert_eq!(
            pages.iter().map(|(_, d)| d[2]).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(
            pages.iter().map(|(_, d)| d[3]).collect::<Vec<_>>(),
            vec![0, 0, 1],
            "commit only on the last page"
        );
        let mut payload = Vec::new();
        for (_, data) in &pages {
            payload.extend_from_slice(&data[7..]);
        }
        assert_eq!(&payload[..values.len()], &values[..]);
    }

    #[test]
    fn snaptap_rejects_out_of_range_and_self_pairs() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        assert!(kb.set_snaptap_pair(9, 9).is_err(), "self pair");
        assert!(kb.set_snaptap_pair(9, 200).is_err(), "out of range");
        assert!(kb.clear_snaptap(200).is_err(), "out of range clear");

        kb.set_snaptap_pair(9, 21).expect("valid pair");
        let sent = mock.sent.lock().unwrap();
        assert_eq!(sent.len(), 2, "both directions are written");
    }

    #[test]
    fn macro_writes_are_limited_to_one_slot() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let slot = MacroSlot::try_from(0).unwrap();
        assert!(
            kb.set_macro_raw(slot, &[0u8; KeyboardInterface::MACRO_SLOT_BYTES + 1])
                .is_err(),
            "one byte past the slot is refused before any page is sent"
        );
        kb.set_macro_raw(slot, &[0u8; KeyboardInterface::MACRO_SLOT_BYTES])
            .expect("a full slot is accepted");

        // The event encoder must refuse before paging too: 200 four-byte events
        // would be 800 bytes.
        let events = vec![(4u8, true, 0u16); 200];
        assert!(kb.set_macro(slot, &events, 1).is_err(), "oversized event list");
    }

    #[test]
    fn screen_frame_write_sends_vendor_pages() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let sent = kb
            .write_screen_frame(ScreenColorMode::Rgb16, &[0xAB; 60], 1, 2, 20)
            .expect("screen write");
        assert_eq!(sent, 2);

        let reports = mock.sent.lock().unwrap();
        let pages: Vec<&(u8, Vec<u8>)> =
            reports.iter().filter(|(cmd, _)| *cmd == 0x25).collect();
        assert_eq!(pages.len(), 2);
        // [frame, frameNum, frameDelay, pageLo, pageHi, chunkLen, payload...]
        assert_eq!(&pages[0].1[..6], &[1, 2, 20, 0, 0, 56]);
        assert_eq!(&pages[1].1[..6], &[1, 2, 20, 1, 0, 4]);
        assert_eq!(pages[0].1.len(), 6 + 56);
    }

    #[test]
    fn depth_report_refcount_only_disables_on_the_last_stop() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let sent = || -> Vec<u8> {
            mock.sent
                .lock()
                .unwrap()
                .iter()
                .filter(|(cmd, _)| *cmd == 0x1B)
                .map(|(_, data)| data[0])
                .collect()
        };

        kb.start_magnetism_report().unwrap();
        kb.start_magnetism_report().unwrap();
        kb.stop_magnetism_report().unwrap();
        // One consumer is still reading: the stream must stay enabled.
        assert_eq!(sent(), vec![1]);

        kb.stop_magnetism_report().unwrap();
        assert_eq!(sent(), vec![1, 0]);
        // An extra stop is a no-op, not an underflow.
        kb.stop_magnetism_report().unwrap();
        assert_eq!(sent(), vec![1, 0]);
    }

    #[test]
    fn music_viz_without_a_color_uses_the_vendor_low_nibble_four() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_music_viz_mode(22, 1, 4, None).unwrap();
        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x07).unwrap();
        assert_eq!(req.1[3] & 0x0F, 4);
        assert_eq!(req.1[3] >> 4, 1); // style 1 in the high nibble
    }

    #[test]
    fn side_led_write_uses_the_vendor_layout_without_inverting_speed() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let params = LedParams {
            mode: LedMode::Wave,
            brightness: 3,
            speed: 4,
            color: RgbColor::new(1, 2, 3),
            direction: 0x12,
        };
        kb.set_side_led_params(&params).unwrap();
        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x08).unwrap();
        // [mode, speed, brightness, option, r, g, b] - speed is NOT inverted.
        assert_eq!(req.1, vec![4, 4, 3, 0x12, 1, 2, 3]);
    }

    #[test]
    fn benchmark_conversion_uses_the_assumed_clock() {
        let t = BenchmarkTelemetry {
            enabled: true,
            min_cycles: 21_600,
            max_cycles: 43_200,
            last_cycles: 21_600,
            avg_cycles: 21_600,
            sample_count: 2,
            scan_max_cycles: 10_800,
            scan_avg_cycles: 5_400,
            post_max_cycles: 4_320,
            post_avg_cycles: 2_160,
            to_post_max_cycles: 2_160,
            to_post_avg_cycles: 1_080,
            post_tail_max_cycles: 2_160,
            post_tail_avg_cycles: 1_080,
            post_dur_max_cycles: 1_080,
            post_dur_avg_cycles: 540,
        };
        assert_eq!(t.scan_max_us_at(216_000_000.0), 50.0);
        assert_eq!(t.scan_avg_us_at(216_000_000.0), 25.0);
        assert_eq!(t.post_max_us_at(216_000_000.0), 20.0);
        assert_eq!(t.post_avg_us_at(216_000_000.0), 10.0);
        // 21,600 cycles at 216 MHz = 100 µs = 10 kHz.
        assert_eq!(t.avg_us(), 100.0);
        assert_eq!(t.min_us(), 100.0);
        assert_eq!(t.max_us(), 200.0);
        assert_eq!(t.jitter_us(), 100.0);
        assert_eq!(t.freq_hz(), 10_000.0);
        // The same raw cycles at the other documented clock: 21,600/144 = 150 µs.
        assert_eq!(t.avg_us_at(144_000_000.0), 150.0);
        assert!((t.freq_hz_at(144_000_000.0) - 6_666.666_666_666_667).abs() < 1e-6);
    }

    #[test]
    fn macro_assignment_carries_the_playback_kind() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let slot = MacroSlot::try_from(3).unwrap();
        kb.assign_macro_to_key(Layer::Base, 9, slot, 2).unwrap();

        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x0A).unwrap();
        // [profile, key, pad, pad, enabled, layer, checksum, type, kind, slot, b3]
        assert_eq!(&req.1[7..], &[9, 2, 3, 0]);
    }

    #[test]
    fn auto_os_write_encodes_the_boolean() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_auto_os(true).unwrap();
        kb.set_auto_os(false).unwrap();
        let reports = mock.sent.lock().unwrap();
        let values: Vec<u8> = reports
            .iter()
            .filter(|(cmd, _)| *cmd == 0x17)
            .map(|(_, data)| data[0])
            .collect();
        assert_eq!(values, vec![1, 0]);
    }

    #[test]
    fn audio_viz_usb_payload_places_bands_after_the_checksum_slot() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let mut levels = [0u8; 16];
        levels[0] = 1;
        levels[5] = 9; // clamped to 6
        levels[15] = 6;
        kb.set_audio_viz_levels(&levels).unwrap();
        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x0D).unwrap();
        assert_eq!(req.1.len(), 23);
        assert_eq!(&req.1[..6], &[0; 6]);
        assert_eq!(req.1[6], 0); // checksum slot, filled by the transport
        assert_eq!(req.1[7], 1);
        assert_eq!(req.1[12], 6);
        assert_eq!(req.1[22], 6);
    }

    #[test]
    fn side_led_raw_uses_the_compact_mode_enum_and_option() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_side_led_raw(SideLedMode::Snake, 3, 4, 0x28, RgbColor::new(1, 2, 3))
            .unwrap();
        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x08).unwrap();
        // Snake is 5 in the side enum (not the main strip's 7).
        assert_eq!(req.1, vec![5, 4, 3, 0x28, 1, 2, 3]);
    }

    #[test]
    fn led_master_switch_uses_the_inverted_wire_value() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_led_on(true).unwrap();
        kb.set_led_on(false).unwrap();
        let reports = mock.sent.lock().unwrap();
        let values: Vec<u8> = reports
            .iter()
            .filter(|(cmd, _)| *cmd == 0x05)
            .map(|(_, data)| data[0])
            .collect();
        assert_eq!(values, vec![0, 1], "0 = on, 1 = off");
    }

    #[test]
    fn macro_mouse_button_roundtrips_through_the_event_codec() {
        // Mouse buttons reuse the mouse keymatrix byte as the macro keycode.
        let raw = [1u8, 0, 0xF0, 0x85, 0xF0, 0x05, 0, 0];
        let (repeat, events) = super::parse_macro_events(&raw);
        assert_eq!(repeat, 1);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].keycode, 0xF0);
        assert!(events[0].is_down);
        assert_eq!(events[0].delay_ms, 5);
        assert_eq!(events[1].keycode, 0xF0);
        assert!(!events[1].is_down);

        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_macro(MacroSlot::try_from(0).unwrap(), &[(0xF0, true, 5)], 1)
            .unwrap();
        let reports = mock.sent.lock().unwrap();
        let page = reports.iter().find(|(cmd, _)| *cmd == 0x0B).unwrap();
        // [macro, page, len, last, 0, 0, checksum, repeatLo, repeatHi, key, flags]
        assert_eq!(&page.1[7..11], &[1, 0, 0xF0, 0x85]);
    }

    #[test]
    fn raw_macro_write_pages_and_marks_only_the_last_page() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let data: Vec<u8> = (0..120u8).collect();
        kb.set_macro_raw(MacroSlot::try_from(3).unwrap(), &data)
            .expect("macro write");

        let reports = mock.sent.lock().unwrap();
        let pages: Vec<&(u8, Vec<u8>)> =
            reports.iter().filter(|(cmd, _)| *cmd == 0x0B).collect();
        assert_eq!(pages.len(), 3);
        // [macroIndex, page, chunkLen, isLast, 0, 0, checksum, payload...]
        assert_eq!(&pages[0].1[..4], &[3, 0, 56, 0]);
        assert_eq!(&pages[1].1[..4], &[3, 1, 56, 0]);
        assert_eq!(&pages[2].1[..4], &[3, 2, 56, 1]);
        assert_eq!(&pages[0].1[7..], &data[..56]);
        assert_eq!(&pages[2].1[7..15], &data[112..120]);
        // The rest of the final page is zero-filled, clearing stale bytes.
        assert!(pages[2].1[15..].iter().all(|&b| b == 0));
    }

    #[test]
    fn magnetism_mode_write_uses_the_vendor_command() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_magnetism_mode(MagnetismMode::Gaming).unwrap();
        let reports = mock.sent.lock().unwrap();
        let req = reports.iter().find(|(cmd, _)| *cmd == 0x1D).unwrap();
        assert_eq!(req.1, vec![2]);
    }

    #[test]
    fn fn_table_write_is_paged_with_an_empty_commit_page() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_fn_matrix_paged(1, Profile::try_from(2).unwrap(), &[0xAB; 504])
            .expect("Fn write");

        let reports = mock.sent.lock().unwrap();
        let pages: Vec<&(u8, Vec<u8>)> =
            reports.iter().filter(|(cmd, _)| *cmd == 0x10).collect();
        assert_eq!(pages.len(), 10);
        // [sys, profile, 0xFF, page, chunkLen, last, checksum, payload...]
        assert_eq!(&pages[0].1[..6], &[1, 2, 0xFF, 0, 56, 0]);
        assert_eq!(pages[0].1[7], 0xAB);
        assert_eq!(pages[0].1.len(), 63);
        assert_eq!(&pages[9].1[..6], &[1, 2, 0xFF, 9, 0, 1]);
    }

    #[test]
    fn keymatrix_paged_write_sends_nine_vendor_pages() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let data: Vec<u8> = (0..504u16).map(|i| i as u8).collect();
        kb.set_keymatrix_paged(
            Profile::try_from(1).unwrap(),
            KeymatrixLayer::try_from(2).unwrap(),
            &data,
        )
        .expect("paged keymatrix write");

        let reports = mock.sent.lock().unwrap();
        let pages: Vec<&(u8, Vec<u8>)> =
            reports.iter().filter(|(cmd, _)| *cmd == 0x0A).collect();
        assert_eq!(pages.len(), 9);
        // [profile*4 + layer, 0xF8, 1, page, 0, 0, checksum, payload...]
        assert_eq!(&pages[0].1[..6], &[6, 0xF8, 1, 0, 0, 0]);
        assert_eq!(&pages[0].1[7..], &data[..56]);
        assert_eq!(&pages[8].1[..6], &[6, 0xF8, 1, 8, 0, 0]);
        assert_eq!(&pages[8].1[7..], &data[448..504]);
    }

    #[test]
    fn user_gif_frame_sends_seven_pages_on_the_vendor_command() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let pages = kb
            .write_user_gif_frame(&[(1, 2, 3)], 0, 1, 10)
            .expect("user gif write");
        assert_eq!(pages, 7);
        let reports = mock.sent.lock().unwrap();
        let gif: Vec<&(u8, Vec<u8>)> = reports
            .iter()
            .filter(|(cmd, _)| *cmd == 0x12)
            .collect();
        assert_eq!(gif.len(), 7);
        assert_eq!(&gif[0].1[..7], &[0, 0, 1, 10, 0, 0, 0]);
        assert_eq!(&gif[0].1[7..10], &[1, 2, 3]);
        assert_eq!(gif[6].1.len(), 7 + 42);
    }

    #[test]
    fn oled_clock_and_language_use_the_vendor_layout() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        kb.set_oled_clock(2026, 12, 31, 23, 59, 58).unwrap();
        kb.set_oled_language(true).unwrap();

        let reports = mock.sent.lock().unwrap();
        let clock = reports.iter().find(|(cmd, _)| *cmd == 0x28).unwrap();
        assert_eq!(clock.1.len(), 14);
        assert_eq!(&clock.1[..7], &[0; 7]);
        assert_eq!(&clock.1[7..], &[0x07, 0xEA, 12, 31, 23, 59, 58]);
        let lang = reports.iter().find(|(cmd, _)| *cmd == 0x27).unwrap();
        assert_eq!(lang.1, vec![1]);
    }

    #[test]
    fn axis_type_rejects_unknown_switch_index_before_sending() {
        let mock = Arc::new(RecordingTransport::new());
        let kb = interface(&mock);
        let mut values = vec![0u8; KeyboardInterface::AXIS_TYPE_POSITIONS];
        values[0] = 200; // not in the vendor switch table
        assert!(kb.set_axis_types(&values).is_err());
        assert!(mock.sent.lock().unwrap().is_empty());
    }

    /// DKS slot 0 doubles as keymatrix layer 0, which has no ROM fallback. Leaving it
    /// empty must preserve whatever the key emits today rather than silencing it —
    /// including non-key actions such as a bound macro, which the old
    /// `DksCombo::from_config_bytes(..).unwrap_or_default()` read silently discarded.
    #[test]
    fn dks_slot0_preserves_current_output_when_left_empty() {
        assert_eq!(resolve_slot0([0; 4], [9, 0, 3, 0]), [9, 0, 3, 0]);
        assert_eq!(resolve_slot0([0; 4], [0, 0, 0x06, 0]), [0, 0, 0x06, 0]);
        // An explicit request always wins.
        assert_eq!(
            resolve_slot0([0, 0xE0, 0x06, 0], [0, 0, 0x04, 0]),
            [0, 0xE0, 0x06, 0]
        );
        // Nothing to preserve.
        assert_eq!(resolve_slot0([0; 4], [0; 4]), [0; 4]);
    }
}
