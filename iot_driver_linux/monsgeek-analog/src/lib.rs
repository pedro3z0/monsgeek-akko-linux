//! Analog key-value SDK core for MonsGeek/Akko magnetic keyboards.
//!
//! The keyboard already reports per-key travel as vendor events. This crate
//! turns that stream into the 0.0-1.0 analog values applications expect, and
//! exposes them through a small C ABI (see `include/monsgeek_analog.h`).
//!
//! The value table is a seqlock: one writer (the device reader) publishes a
//! whole frame, any number of readers copy a consistent frame without locking
//! and without ever blocking the writer. That matters because a game may read
//! the table thousands of times per second.

use core::sync::atomic::{AtomicU32, Ordering, fence};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use monsgeek_keyboard::{KeyboardInterface, ProtocolFamily};
use monsgeek_transport::protocol::{KeymatrixLayer, Profile};
use monsgeek_transport::{DeviceDiscovery, HidDiscovery, VendorEvent};

/// Number of HID usage slots tracked. Keyboard usages are 0x00-0xE7, so one
/// byte is enough; the table is intentionally a fixed array so a read is O(1).
pub const USAGE_COUNT: usize = 256;

/// Convert a raw travel reading to an analog 0.0-1.0 value.
///
/// `rest` is the calibrated released position, `max` the calibrated full
/// travel. Values are clamped, so over-travel (housing flex) cannot exceed 1.0
/// and a reading below rest reports 0.0.
pub fn depth_to_analog(raw: u16, rest: u16, max: u16) -> f32 {
    if max <= rest {
        return 0.0;
    }
    let span = (max - rest) as f32;
    ((raw.saturating_sub(rest)) as f32 / span).clamp(0.0, 1.0)
}

/// Decode a keymatrix page into one HID usage per matrix position.
///
/// Entries are `[type, modifier, usage, extra]`. Only keyboard-type entries
/// (`type == 0`) with a non-zero usage are emitted; everything else (mouse,
/// macro, function, disabled) maps to 0, since it has no analog key identity.
pub fn keymatrix_to_usages(data: &[u8], positions: usize) -> Vec<u16> {
    (0..positions)
        .map(|i| {
            let off = i * 4;
            match data.get(off..off + 4) {
                Some([0, _, usage, _]) if *usage != 0 => u16::from(*usage),
                _ => 0u16,
            }
        })
        .collect()
}

/// Seqlock-protected table of analog values indexed by HID usage.
pub struct AnalogState {
    seq: AtomicU32,
    /// Serialises writers. The seqlock protocol only works with one writer at a
    /// time, and both the device reader and the C ABI can publish.
    writer: AtomicBool,
    values: [AtomicU32; USAGE_COUNT],
}

/// Releases the writer lock, repairing an odd sequence if the writer unwound
/// mid-frame (otherwise every reader would spin forever).
struct WriteGuard<'a> {
    state: &'a AnalogState,
}

impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        let seq = self.state.seq.load(Ordering::Relaxed);
        if seq & 1 != 0 {
            self.state.seq.store(seq.wrapping_add(1), Ordering::Release);
        }
        self.state.writer.store(false, Ordering::Release);
    }
}

impl Default for AnalogState {
    fn default() -> Self {
        Self::new()
    }
}

impl AnalogState {
    pub const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            writer: AtomicBool::new(false),
            values: [const { AtomicU32::new(0) }; USAGE_COUNT],
        }
    }

    /// Take the writer lock, serialising concurrent publishers.
    fn begin_write(&self) -> WriteGuard<'_> {
        while self
            .writer
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        WriteGuard { state: self }
    }

    /// Publish one frame. Entries not present in `samples` are cleared, so a
    /// released key reads 0.0 on the very next frame.
    pub fn publish(&self, samples: &[(u16, f32)]) {
        let _writer = self.begin_write();
        let start = self.seq.load(Ordering::Relaxed);
        // Odd sequence = writer active. A release fence keeps the data stores
        // below from being reordered before this marker.
        self.seq.store(start.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);

        for slot in self.values.iter() {
            slot.store(0, Ordering::Relaxed);
        }
        for &(usage, value) in samples {
            if (usage as usize) < USAGE_COUNT {
                self.values[usage as usize].store(value.to_bits(), Ordering::Relaxed);
            }
        }

        // Even sequence = frame complete. Release orders every store above.
        self.seq.store(start.wrapping_add(2), Ordering::Release);
    }

    /// Update only the given usages, leaving every other key untouched.
    ///
    /// Used by the device reader, which receives one key per event: a full
    /// `publish` would momentarily clear all the other held keys. A released
    /// key arrives with value 0.0, so it is cleared explicitly.
    pub fn update(&self, samples: &[(u16, f32)]) {
        let _writer = self.begin_write();
        let start = self.seq.load(Ordering::Relaxed);
        self.seq.store(start.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for &(usage, value) in samples {
            if (usage as usize) < USAGE_COUNT {
                self.values[usage as usize].store(value.to_bits(), Ordering::Relaxed);
            }
        }
        self.seq.store(start.wrapping_add(2), Ordering::Release);
    }

    /// Read one key's value. Retries if a writer was mid-frame.
    pub fn read(&self, usage: u16) -> f32 {
        if usage as usize >= USAGE_COUNT {
            return 0.0;
        }
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 != 0 {
                continue;
            }
            let bits = self.values[usage as usize].load(Ordering::Relaxed);
            let after = self.seq.load(Ordering::Acquire);
            if before == after {
                return f32::from_bits(bits);
            }
        }
    }

    /// Copy every pressed key into `codes`/`values`, returning how many were
    /// written (bounded by both buffers and by `codes.len()`).
    pub fn snapshot_pressed(&self, codes: &mut [u16], values: &mut [f32]) -> usize {
        let limit = codes.len().min(values.len());
        loop {
            let before = self.seq.load(Ordering::Acquire);
            if before & 1 != 0 {
                continue;
            }
            let mut n = 0usize;
            for (usage, slot) in self.values.iter().enumerate() {
                if n >= limit {
                    break;
                }
                let v = f32::from_bits(slot.load(Ordering::Relaxed));
                if v > 0.0 {
                    codes[n] = usage as u16;
                    values[n] = v;
                    n += 1;
                }
            }
            let after = self.seq.load(Ordering::Acquire);
            if before == after {
                return n;
            }
        }
    }
}

/// Process-wide table used by the C ABI. The device reader publishes here.
static GLOBAL: AnalogState = AnalogState::new();

/// Publish a frame into the process-wide table (called by the device reader).
pub fn publish_global(samples: &[(u16, f32)]) {
    GLOBAL.publish(samples);
}

/// Update individual keys in the process-wide table.
pub fn update_global(samples: &[(u16, f32)]) {
    GLOBAL.update(samples);
}

/// Read one key from the process-wide table.
pub fn read_global(usage: u16) -> f32 {
    GLOBAL.read(usage)
}

/// Copy every pressed key from the process-wide table.
pub fn snapshot_global(codes: &mut [u16], values: &mut [f32]) -> usize {
    GLOBAL.snapshot_pressed(codes, values)
}

// ── Device reader ───────────────────────────────────────────────────────────

/// How raw travel is interpreted when publishing analog values.
#[derive(Debug, Clone, Copy)]
pub struct ReaderConfig {
    /// Calibrated released position, in 0.01 mm units.
    pub rest_raw: u16,
    /// Calibrated full travel, in 0.01 mm units (340 for the FUN60 Pro's Glare switches).
    pub max_raw: u16,
    /// Profile whose keymatrix provides the HID usage for each position.
    pub profile: Profile,
}

impl Default for ReaderConfig {
    fn default() -> Self {
        Self {
            rest_raw: 0,
            max_raw: 340,
            profile: Profile::default(),
        }
    }
}

/// Background reader translating vendor depth reports into analog values.
///
/// Owns a subscription to the keyboard's vendor event stream and keeps the
/// process-wide table updated. Dropping it stops reporting and joins the thread.
pub struct AnalogReader {
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AnalogReader {
    /// Start reading depth events from an opened keyboard.
    ///
    /// Reads the base keymatrix once to map matrix positions to HID usages,
    /// then enables magnetism reporting. The caller keeps ownership of `kb`
    /// through an `Arc` shared with the reader.
    pub fn start(
        kb: Arc<KeyboardInterface>,
        config: ReaderConfig,
    ) -> Result<Self, monsgeek_keyboard::KeyboardError> {
        use monsgeek_keyboard::KeyboardError;

        let positions = kb.matrix_positions() as usize;
        let pages = (positions * 4).div_ceil(64);
        let keymatrix = kb.get_keymatrix(config.profile, KeymatrixLayer::BASE, pages)?;
        let usage_by_pos = keymatrix_to_usages(&keymatrix, positions);

        let mut events = kb
            .subscribe_events()
            .ok_or_else(|| KeyboardError::NotSupported("no vendor event channel".into()))?;

        kb.start_magnetism_report()?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&shutdown);
        let reader_kb = Arc::clone(&kb);

        // Must not panic here: the keyboard would be left with depth reporting
        // enabled. Any failure just ends the loop and disables it below.
        let handle = thread::Builder::new()
            .name("monsgeek-analog-reader".into())
            .spawn(move || {
                // Reduce scheduling jitter; fails harmlessly without privileges.
                let _ = thread_priority::set_current_thread_priority(
                    thread_priority::ThreadPriority::Max,
                );
                while !stop.load(Ordering::Relaxed) {
                    match events.try_recv() {
                        Ok(ts) => {
                            if let VendorEvent::KeyDepth {
                                key_index,
                                depth_raw,
                            } = ts.event
                            {
                                let usage = usage_by_pos
                                    .get(key_index as usize)
                                    .copied()
                                    .unwrap_or(0);
                                if usage != 0 {
                                    let value =
                                        depth_to_analog(depth_raw, config.rest_raw, config.max_raw);
                                    update_global(&[(usage, value)]);
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                            // Polling sleep is added input latency; 250us is
                            // cheap on this dedicated thread.
                            thread::sleep(Duration::from_micros(250));
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                            let _ = n; // dropped events are superseded by the next frame
                        }
                        Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                    }
                }
                let _ = reader_kb.stop_magnetism_report();
            })
            .map_err(|e| monsgeek_keyboard::KeyboardError::UnexpectedResponse(e.to_string()))?;

        Ok(Self {
            shutdown,
            handle: Some(handle),
        })
    }

    /// Stop reading and wait for the thread to disable depth reporting.
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AnalogReader {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ── C ABI ────────────────────────────────────────────────────────────────────
//
// Mirrors the shape of the Wooting Analog SDK: a float per keycode where a
// negative value is an error. Returned pointers are caller-owned.

/// No devices found (`-1999`, Wooting `NoDevices`).
pub const RESULT_NO_DEVICES: i32 = -1999;
/// Generic failure (`-1997`, Wooting `Failure`).
pub const RESULT_FAILURE: i32 = -1997;
/// Bad argument (`-1996`, Wooting `InvalidArgument`).
pub const RESULT_INVALID_ARGUMENT: i32 = -1996;
/// No keycode mapping (`-1993`, Wooting `NoMapping`).
pub const RESULT_NO_MAPPING: f32 = -1993.0;
/// Success marker for functions that return an integer.
pub const RESULT_OK: i32 = 1;

/// The running reader owned by the C ABI, if any.
static SERVICE: std::sync::Mutex<Option<AnalogReader>> = std::sync::Mutex::new(None);

/// Open the first MonsGeek/Akko vendor device and start analog reading.
///
/// Returns the number of devices initialized (1) or a negative
/// `RESULT_*` error. Idempotent: an already-running reader counts as success.
/// Uninitialise before unloading the library.
#[unsafe(no_mangle)]
pub extern "C" fn monsgeek_analog_initialise() -> i32 {
    let mut guard = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        return 1;
    }
    let opened = (|| {
        let discovery = HidDiscovery::new();
        let devices = discovery
            .list_devices()
            .map_err(|_| RESULT_NO_DEVICES)?;
        let dev = devices
            .into_iter()
            .find(|d| d.info.vid == 0x3151)
            .ok_or(RESULT_NO_DEVICES)?;
        // 84 is the FUN60 Pro scan extent; depth events only carry a position.
        let kb = KeyboardInterface::open_device(&dev, 84, true, ProtocolFamily::Ry5088)
            .map_err(|_| RESULT_FAILURE)?;
        AnalogReader::start(Arc::new(kb), ReaderConfig::default()).map_err(|_| RESULT_FAILURE)
    })();
    match opened {
        Ok(reader) => {
            *guard = Some(reader);
            1
        }
        Err(code) => code,
    }
}

/// Stop reading and release the device. Safe to call when not initialised.
#[unsafe(no_mangle)]
pub extern "C" fn monsgeek_analog_uninitialise() -> i32 {
    let mut guard = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None; // Drop stops the reader and disables depth reporting.
    RESULT_OK
}

/// Whether a reader is currently active.
#[unsafe(no_mangle)]
pub extern "C" fn monsgeek_analog_is_initialised() -> i32 {
    let guard = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() { 1 } else { 0 }
}

/// Read one key's analog value (0.0-1.0), or a negative error value.
#[unsafe(no_mangle)]
pub extern "C" fn monsgeek_analog_read_analog(code: u16) -> f32 {
    if code as usize >= USAGE_COUNT {
        return RESULT_NO_MAPPING;
    }
    GLOBAL.read(code)
}

/// Fill `code_buffer`/`analog_buffer` with all pressed keys. Returns the number
/// written, or a negative error value.
///
/// # Safety
/// Both pointers must be valid for `len` elements when `len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn monsgeek_analog_read_full_buffer(
    code_buffer: *mut u16,
    analog_buffer: *mut f32,
    len: u32,
) -> i32 {
    if len == 0 {
        return 0;
    }
    if code_buffer.is_null() || analog_buffer.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    let len = len as usize;
    // SAFETY: the caller guarantees both buffers hold `len` elements.
    let codes = unsafe { core::slice::from_raw_parts_mut(code_buffer, len) };
    let values = unsafe { core::slice::from_raw_parts_mut(analog_buffer, len) };
    GLOBAL.snapshot_pressed(codes, values) as i32
}

/// Publish one key/value from a reader running in another thread or language.
#[unsafe(no_mangle)]
pub extern "C" fn monsgeek_analog_publish(code: u16, value: f32) {
    // One key, not a whole frame: `publish_global` would clear every other key
    // that is currently held.
    update_global(&[(code, value)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_maps_rest_to_zero_and_max_to_one() {
        assert_eq!(depth_to_analog(0, 0, 340), 0.0);
        assert_eq!(depth_to_analog(170, 0, 340), 0.5);
        assert_eq!(depth_to_analog(340, 0, 340), 1.0);
        // Over-travel and under-rest clamp.
        assert_eq!(depth_to_analog(500, 0, 340), 1.0);
        assert_eq!(depth_to_analog(10, 30, 340), 0.0);
        // Degenerate calibration is not a divide-by-zero.
        assert_eq!(depth_to_analog(100, 50, 50), 0.0);
        assert_eq!(depth_to_analog(100, 60, 50), 0.0);
    }

    #[test]
    fn publish_and_read_round_trip() {
        let s = AnalogState::new();
        s.publish(&[(0x04, 0.25), (0x14, 1.0)]);
        assert_eq!(s.read(0x04), 0.25);
        assert_eq!(s.read(0x14), 1.0);
        assert_eq!(s.read(0x07), 0.0);
        // A later frame clears keys it does not mention.
        s.publish(&[(0x04, 0.5)]);
        assert_eq!(s.read(0x04), 0.5);
        assert_eq!(s.read(0x14), 0.0);
    }

    #[test]
    fn update_changes_only_the_named_keys() {
        let s = AnalogState::new();
        s.publish(&[(0x04, 0.5), (0x05, 0.7)]);
        s.update(&[(0x04, 0.9)]);
        assert_eq!(s.read(0x04), 0.9);
        // The reader sees one key per event; the other held key must survive.
        assert_eq!(s.read(0x05), 0.7);
        // A release event carries 0.0 and clears just that key.
        s.update(&[(0x05, 0.0)]);
        assert_eq!(s.read(0x05), 0.0);
        assert_eq!(s.read(0x04), 0.9);
    }

    #[test]
    fn reader_config_defaults_to_the_glare_travel() {
        let c = ReaderConfig::default();
        assert_eq!(c.max_raw, 340); // 3.4 mm in 0.01 mm units
        assert_eq!(c.rest_raw, 0);
    }

    #[test]
    fn out_of_range_usage_is_zero_not_a_panic() {
        let s = AnalogState::new();
        s.publish(&[(0x04, 1.0)]);
        assert_eq!(s.read(u16::MAX), 0.0);
    }

    #[test]
    fn snapshot_reports_only_pressed_keys() {
        let s = AnalogState::new();
        s.publish(&[(0x04, 0.5), (0x07, 0.0), (0x14, 0.9)]);
        let mut codes = [0u16; 8];
        let mut values = [0f32; 8];
        let n = s.snapshot_pressed(&mut codes, &mut values);
        assert_eq!(n, 2);
        assert_eq!(&codes[..n], &[0x04, 0x14]);
        assert_eq!(&values[..n], &[0.5, 0.9]);
    }

    #[test]
    fn snapshot_respects_the_shorter_buffer() {
        let s = AnalogState::new();
        s.publish(&[(0x04, 0.5), (0x05, 0.6), (0x06, 0.7)]);
        let mut codes = [0u16; 1];
        let mut values = [0f32; 4];
        assert_eq!(s.snapshot_pressed(&mut codes, &mut values), 1);
    }

    #[test]
    fn keymatrix_decodes_keyboard_entries_only() {
        let data = [
            0, 0, 0x04, 0, // A
            0, 0xE0, 0x05, 0, // modifier held with B: still keyboard
            1, 0, 0x10, 0, // mouse entry -> no analog identity
            0, 0, 0x00, 0, // disabled
        ];
        let usages = keymatrix_to_usages(&data, 4);
        assert_eq!(usages, vec![0x04, 0x05, 0, 0]);
    }

    /// The C ABI publishes one key at a time. A full-frame publish would clear
    /// every other held key on each call, so two calls must leave both set.
    /// Only this test touches the process-wide table, so it cannot race the
    /// others (which all use a local `AnalogState`).
    #[test]
    fn c_abi_publish_keeps_other_held_keys() {
        publish_global(&[]);
        monsgeek_analog_publish(0x04, 0.5);
        monsgeek_analog_publish(0x05, 0.75);
        assert_eq!(read_global(0x04), 0.5);
        assert_eq!(read_global(0x05), 0.75);
        publish_global(&[]);
    }

    /// Two writers must never let a reader accept a half-written frame. Each
    /// writer publishes a complete, disjoint frame; any snapshot that is not
    /// one of them (or empty) came from interleaved writers.
    #[test]
    fn concurrent_writers_never_expose_a_torn_frame() {
        use std::sync::Arc;
        use std::thread;

        let state = Arc::new(AnalogState::new());
        let a = [(0x01u16, 1.0f32), (0x02, 1.0)];
        let b = [(0x03u16, 1.0f32), (0x04, 1.0)];

        let wa = {
            let state = Arc::clone(&state);
            thread::spawn(move || {
                for _ in 0..20_000 {
                    state.publish(&a);
                }
            })
        };
        let wb = {
            let state = Arc::clone(&state);
            thread::spawn(move || {
                for _ in 0..20_000 {
                    state.publish(&b);
                }
            })
        };

        let mut torn: Vec<Vec<u16>> = Vec::new();
        while !wa.is_finished() || !wb.is_finished() {
            let mut codes = [0u16; 8];
            let mut values = [0f32; 8];
            let n = state.snapshot_pressed(&mut codes, &mut values);
            let got = &codes[..n];
            if !(got.is_empty() || got == [0x01, 0x02] || got == [0x03, 0x04]) {
                torn.push(got.to_vec());
            }
        }
        wa.join().unwrap();
        wb.join().unwrap();
        assert!(
            torn.is_empty(),
            "reader accepted interleaved frames: {torn:?}"
        );
    }
}
