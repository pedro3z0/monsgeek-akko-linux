//! Virtual joystick device.
//!
//! Platform backends share one small API (`VirtualJoystick::new`, `set_axis`,
//! `set_axes`, `get_axis`, `device_path`):
//!
//! * Linux  -> evdev/uinput gamepad
//! * Windows -> ViGEmBus virtual Xbox 360 controller (the driver must be
//!   installed: <https://github.com/ViGEm/ViGEmBus>)

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::VirtualJoystick;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::VirtualJoystick;

/// Joystick axis value range (standard for most games)
pub const AXIS_MIN: i32 = -32767;
pub const AXIS_MAX: i32 = 32767;

/// Face buttons exposed by the virtual pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    A,
    B,
    X,
    Y,
}

/// Errors from virtual joystick operations
#[derive(Debug, thiserror::Error)]
pub enum JoystickError {
    #[error("Failed to create virtual device: {0}")]
    CreateDevice(#[source] std::io::Error),
    #[error("Failed to emit event: {0}")]
    EmitEvent(#[source] std::io::Error),
    #[error("Device not initialized")]
    NotInitialized,
}
