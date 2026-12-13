//! Windows virtual joystick using ViGEmBus (Xbox 360 controller).
//!
//! Requires the ViGEmBus driver: <https://github.com/ViGEm/ViGEmBus>.

use super::{AXIS_MAX, AXIS_MIN, GamepadButton, JoystickError};
use crate::config::AxisId;
use std::collections::HashMap;
use std::io;
use vigem_client::{Client, TargetId, XButtons, XGamepad, XTarget, Xbox360Wired};

/// Virtual Xbox 360 controller.
pub struct VirtualJoystick {
    target: XTarget,
    axis_values: HashMap<AxisId, i32>,
    button_values: [bool; GamepadButton::COUNT],
}

fn vigem_err(e: vigem_client::Error) -> JoystickError {
    JoystickError::CreateDevice(io::Error::other(e.to_string()))
}

impl VirtualJoystick {
    /// Connect to ViGEmBus and plug in a virtual Xbox 360 pad.
    pub fn new(_name: &str, axes: &[AxisId]) -> Result<Self, JoystickError> {
        let client = Client::connect().map_err(vigem_err)?;
        let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        target.plugin().map_err(vigem_err)?;
        target.wait_ready().map_err(vigem_err)?;

        let mut axis_values = HashMap::new();
        for &axis in axes {
            axis_values.insert(axis, 0);
        }
        let mut joystick = Self {
            target,
            axis_values,
            button_values: [false; GamepadButton::COUNT],
        };
        // `wait_ready` can return just before the target accepts its first
        // report (observed as win error 259). Retry briefly instead of failing
        // the whole enable.
        let mut last = None;
        for attempt in 0..20 {
            match joystick.flush() {
                Ok(()) => return Ok(joystick),
                Err(e) => {
                    last = Some(e);
                    if attempt < 19 {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
            }
        }
        Err(last.unwrap_or(JoystickError::NotInitialized))
    }

    /// Set an axis value; only the controller state is re-sent when it changed.
    pub fn set_axis(&mut self, axis: AxisId, value: i32) -> Result<(), JoystickError> {
        let clamped = value.clamp(AXIS_MIN, AXIS_MAX);
        if self.axis_values.get(&axis) == Some(&clamped) {
            return Ok(());
        }
        self.axis_values.insert(axis, clamped);
        self.flush()
    }

    /// Set several axes and submit one controller update.
    pub fn set_axes(&mut self, values: &[(AxisId, i32)]) -> Result<(), JoystickError> {
        let mut changed = false;
        for &(axis, value) in values {
            let clamped = value.clamp(AXIS_MIN, AXIS_MAX);
            if self.axis_values.get(&axis) != Some(&clamped) {
                self.axis_values.insert(axis, clamped);
                changed = true;
            }
        }
        if changed { self.flush() } else { Ok(()) }
    }

    /// ViGEm pads have no filesystem device node.
    pub fn device_path(&mut self) -> Option<std::path::PathBuf> {
        None
    }

    /// Get current axis value.
    pub fn get_axis(&self, axis: AxisId) -> i32 {
        self.axis_values.get(&axis).copied().unwrap_or(0)
    }

    /// Apply axes and buttons as one controller update.
    pub fn update(
        &mut self,
        axes: &[(AxisId, i32)],
        buttons: &[(GamepadButton, bool)],
    ) -> Result<(), JoystickError> {
        let mut changed = false;
        for &(axis, value) in axes {
            let clamped = value.clamp(AXIS_MIN, AXIS_MAX);
            if self.axis_values.get(&axis) != Some(&clamped) {
                self.axis_values.insert(axis, clamped);
                changed = true;
            }
        }
        for &(button, pressed) in buttons {
            if self.button_values[button.index()] != pressed {
                self.button_values[button.index()] = pressed;
                changed = true;
            }
        }
        if changed { self.flush() } else { Ok(()) }
    }

    /// Push the current values to the virtual pad.
    fn flush(&mut self) -> Result<(), JoystickError> {
        // XButtons is a transparent u16 wrapper; its constants are u16 flags.
        let mut mask = 0u16;
        for button in GamepadButton::ALL {
            if !self.button_values[button.index()] {
                continue;
            }
            mask |= match button {
                GamepadButton::A => XButtons::A,
                GamepadButton::B => XButtons::B,
                GamepadButton::X => XButtons::X,
                GamepadButton::Y => XButtons::Y,
                GamepadButton::Lb => XButtons::LB,
                GamepadButton::Rb => XButtons::RB,
                GamepadButton::Back => XButtons::BACK,
                GamepadButton::Start => XButtons::START,
                GamepadButton::Guide => XButtons::GUIDE,
                GamepadButton::L3 => XButtons::LTHUMB,
                GamepadButton::R3 => XButtons::RTHUMB,
                GamepadButton::DpadUp => XButtons::UP,
                GamepadButton::DpadDown => XButtons::DOWN,
                GamepadButton::DpadLeft => XButtons::LEFT,
                GamepadButton::DpadRight => XButtons::RIGHT,
            };
        }
        let buttons = XButtons::from(mask);
        let gamepad = XGamepad {
            buttons,
            thumb_lx: self.stick(AxisId::X),
            thumb_ly: self.stick(AxisId::Y),
            thumb_rx: self.stick(AxisId::RX),
            thumb_ry: self.stick(AxisId::RY),
            left_trigger: self.trigger(AxisId::Z),
            right_trigger: self.trigger(AxisId::RZ),
        };
        self.target
            .update(&gamepad)
            .map_err(|e| JoystickError::EmitEvent(io::Error::other(e.to_string())))
    }

    fn stick(&self, axis: AxisId) -> i16 {
        self.axis_values
            .get(&axis)
            .copied()
            .unwrap_or(0)
            .clamp(AXIS_MIN, AXIS_MAX) as i16
    }

    fn trigger(&self, axis: AxisId) -> u8 {
        let v = self
            .axis_values
            .get(&axis)
            .copied()
            .unwrap_or(AXIS_MIN)
            .clamp(AXIS_MIN, AXIS_MAX) as i64;
        (((v - AXIS_MIN as i64) * 255) / (AXIS_MAX as i64 - AXIS_MIN as i64)) as u8
    }
}
