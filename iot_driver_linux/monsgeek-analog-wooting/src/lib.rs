//! Wooting Analog SDK plugin (ABI v2) exposing MonsGeek/Akko keyboards.
//!
//! The Wooting SDK loads this shared library, calls [`initialise`], then polls
//! [`read_analog`] / [`read_full_buffer`] for 0.0-1.0 key values. All the HID
//! work happens in `monsgeek-analog`'s background reader; this crate is only
//! the ABI surface.
//!
//! Install the built library in the SDK's plugin directory, e.g.
//! `C:\Program Files\WootingAnalogPlugins\monsgeek\monsgeek_analog_wooting.dll`
//! on Windows or `/usr/local/share/WootingAnalogPlugins/monsgeek/...so` on Linux.

use core::ffi::{c_char, c_int, c_void};
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, Ordering};

use monsgeek_analog as sdk;

/// Plugin ABI this library implements (Wooting `ANALOG_SDK_PLUGIN_ABI_VERSION`).
#[unsafe(no_mangle)]
pub static ANALOG_SDK_PLUGIN_ABI_VERSION: u32 = 2;

// WootingAnalogResult values from the current wooting-analog-sdk.h.
const RESULT_UNINITIALIZED: f32 = -2000.0;
const RESULT_NO_DEVICES: i32 = -1999;
const RESULT_INVALID_ARGUMENT: i32 = -1996;

/// Stable id for this keyboard. The SDK only requires it to be unique and
/// non-zero; deriving it from VID/PID keeps it stable across runs.
const DEVICE_ID: u64 = 0x3151_502D_4D47_0001;
const DEVICE_TYPE_KEYBOARD: i32 = 1;
// Limited: we provide plain keycodes + values, no per-key metadata. Claiming
// Basic would promise metadata the plugin ABI cannot supply here.
const SUPPORT_LEVEL_LIMITED: i32 = 0;

/// `WootingAnalog_DeviceInfo_FFI` (see wooting-analog-sdk.h).
#[repr(C)]
pub struct DeviceInfoFfi {
    pub vendor_id: u16,
    pub product_id: u16,
    pub manufacturer_name: *mut c_char,
    pub device_name: *mut c_char,
    pub device_id: u64,
    pub device_type: i32,
    pub support_level: i32,
}

/// `device_event` callback type from plugin.h.
pub type DeviceEvent = Option<unsafe extern "C" fn(*const c_void, i32, *const DeviceInfoFfi)>;

static PLUGIN_NAME: &[u8] = b"MonsGeek Analog\0";
static MANUFACTURER_NAME: &[u8] = b"MonsGeek\0";
static DEVICE_NAME: &[u8] = b"FUN60 PRO\0";

static INFO: AtomicPtr<DeviceInfoFfi> = AtomicPtr::new(ptr::null_mut());
static CALLBACK: Mutex<DeviceEvent> = Mutex::new(None);

/// Usages that were pressed on the previous `read_full_buffer` call (256-bit
/// set). Wooting's contract is that a released key is reported once with 0.0,
/// not simply omitted, so buffer consumers can observe the release.
static PREVIOUS_PRESSED: Mutex<[u64; 4]> = Mutex::new([0; 4]);

fn bit_set(bits: &[u64; 4], usage: u16) -> bool {
    let i = usage as usize;
    i < 256 && bits[i / 64] & (1u64 << (i % 64)) != 0
}

fn bit_set_mut(bits: &mut [u64; 4], usage: u16) {
    let i = usage as usize;
    if i < 256 {
        bits[i / 64] |= 1u64 << (i % 64);
    }
}

fn lock_callback() -> std::sync::MutexGuard<'static, DeviceEvent> {
    CALLBACK.lock().unwrap_or_else(|e| e.into_inner())
}

fn device_info_ptr() -> *mut DeviceInfoFfi {
    INFO.load(Ordering::Acquire)
}

/// Build the DeviceInfo once. The SDK may hold this pointer until unload, so it
/// is leaked deliberately and reclaimed in [`unload`].
fn ensure_info() -> *mut DeviceInfoFfi {
    let existing = device_info_ptr();
    if !existing.is_null() {
        return existing;
    }
    let info = Box::new(DeviceInfoFfi {
        vendor_id: 0x3151,
        product_id: 0x502D,
        manufacturer_name: MANUFACTURER_NAME.as_ptr() as *mut c_char,
        device_name: DEVICE_NAME.as_ptr() as *mut c_char,
        device_id: DEVICE_ID,
        device_type: DEVICE_TYPE_KEYBOARD,
        support_level: SUPPORT_LEVEL_LIMITED,
    });
    let raw = Box::into_raw(info);
    match INFO.compare_exchange(ptr::null_mut(), raw, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => raw,
        Err(current) => {
            // Lost the race; drop our copy.
            unsafe { drop(Box::from_raw(raw)) };
            current
        }
    }
}

fn fire(event: i32) {
    let cb = *lock_callback();
    if let Some(cb) = cb {
        let info = device_info_ptr();
        if !info.is_null() {
            unsafe { cb(ptr::null(), event, info) };
        }
    }
}

fn device_ok(device: u64) -> bool {
    device == 0 || device == DEVICE_ID
}

/// Get a name describing the plugin.
#[unsafe(no_mangle)]
pub extern "C" fn name() -> *const c_char {
    PLUGIN_NAME.as_ptr() as *const c_char
}

/// Called immediately after the plugin is loaded.
///
/// # Safety
/// `callback` is a function pointer supplied by the SDK; it is only called
/// while the plugin is loaded.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initialise(
    _callback_data: *const c_void,
    callback: DeviceEvent,
) -> c_int {
    *lock_callback() = callback;
    let ret = sdk::monsgeek_analog_initialise();
    if ret > 0 {
        ensure_info();
        fire(1); // WootingAnalog_DeviceEventType_Connected
        1
    } else {
        ret
    }
}

/// Whether the plugin currently has a device open.
#[unsafe(no_mangle)]
pub extern "C" fn is_initialised() -> bool {
    sdk::monsgeek_analog_is_initialised() != 0
}

/// Called immediately before the plugin is unloaded.
///
/// # Safety
/// The SDK guarantees no other plugin call runs concurrently with this one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unload() {
    fire(2); // WootingAnalog_DeviceEventType_Disconnected
    sdk::monsgeek_analog_uninitialise();
    *lock_callback() = None;
    let info = INFO.swap(ptr::null_mut(), Ordering::AcqRel);
    if !info.is_null() {
        unsafe { drop(Box::from_raw(info)) };
    }
}

/// Read one key's analog value for `device` (0 = any device).
#[unsafe(no_mangle)]
pub extern "C" fn read_analog(code: u16, device: u64) -> f32 {
    if !device_ok(device) {
        return RESULT_NO_DEVICES as f32;
    }
    if sdk::monsgeek_analog_is_initialised() == 0 {
        return RESULT_UNINITIALIZED;
    }
    sdk::monsgeek_analog_read_analog(code)
}

/// Read all pressed keys for `device` into the caller's buffers.
///
/// # Safety
/// Both pointers must be valid for `len` elements when `len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn read_full_buffer(
    code_buffer: *mut u16,
    analog_buffer: *mut f32,
    len: c_int,
    device: u64,
) -> c_int {
    if !device_ok(device) {
        return RESULT_NO_DEVICES;
    }
    if len <= 0 {
        return 0;
    }
    if code_buffer.is_null() || analog_buffer.is_null() {
        return RESULT_INVALID_ARGUMENT;
    }
    if sdk::monsgeek_analog_is_initialised() == 0 {
        return RESULT_UNINITIALIZED as c_int;
    }
    let len = len as usize;
    // SAFETY: the caller guarantees both buffers hold `len` elements.
    let codes = unsafe { core::slice::from_raw_parts_mut(code_buffer, len) };
    let values = unsafe { core::slice::from_raw_parts_mut(analog_buffer, len) };

    let mut written = sdk::snapshot_global(codes, values);

    let mut previous = PREVIOUS_PRESSED.lock().unwrap_or_else(|e| e.into_inner());
    let mut current = [0u64; 4];
    for &code in codes.iter().take(written) {
        bit_set_mut(&mut current, code);
    }

    // Report keys that were down last call but are not any more, once each.
    // Releases that don't fit stay pending for the next call.
    let mut pending = [0u64; 4];
    for usage in 0u16..256 {
        if bit_set(&previous, usage) && !bit_set(&current, usage) {
            if written < len {
                codes[written] = usage;
                values[written] = 0.0;
                written += 1;
            } else {
                bit_set_mut(&mut pending, usage);
            }
        }
    }

    for i in 0..4 {
        current[i] |= pending[i];
    }
    *previous = current;
    written as c_int
}

/// Fill `buffer` with pointers to our connected devices.
///
/// # Safety
/// `buffer` must be valid for `len` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn device_info(
    buffer: *mut *const DeviceInfoFfi,
    len: c_int,
) -> c_int {
    if len < 1 || buffer.is_null() {
        return 0;
    }
    let info = device_info_ptr();
    if info.is_null() {
        return 0;
    }
    unsafe { *buffer = info };
    1
}
