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

/// Buttons exposed by the virtual pad (Xbox 360 set).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    A = 0,
    B,
    X,
    Y,
    Lb,
    Rb,
    Back,
    Start,
    Guide,
    L3,
    R3,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl GamepadButton {
    pub const COUNT: usize = 15;
    pub const ALL: [Self; Self::COUNT] = [
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::Lb,
        Self::Rb,
        Self::Back,
        Self::Start,
        Self::Guide,
        Self::L3,
        Self::R3,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
    ];

    /// Stable index into a fixed array.
    pub const fn index(self) -> usize {
        self as usize
    }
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
