//! Linux virtual joystick using evdev/uinput.

use super::{AXIS_MAX, AXIS_MIN, GamepadButton, JoystickError};
use crate::config::AxisId;
use evdev::{
    AbsInfo, AbsoluteAxisType, AttributeSet, InputEvent, Key, UinputAbsSetup,
    uinput::{VirtualDevice, VirtualDeviceBuilder},
};
use std::collections::HashMap;

/// Virtual joystick device
pub struct VirtualJoystick {
    device: VirtualDevice,
    /// Current axis values (for change detection)
    axis_values: HashMap<AxisId, i32>,
    button_values: [bool; GamepadButton::COUNT],
}

impl VirtualJoystick {
    /// Create a new virtual joystick device
    pub fn new(name: &str, axes: &[AxisId]) -> Result<Self, JoystickError> {
        let mut builder = VirtualDeviceBuilder::new()
            .map_err(JoystickError::CreateDevice)?
            .name(name);

        // Add gamepad buttons for Steam Input compatibility
        let mut keys = AttributeSet::<Key>::new();
        for b in GamepadButton::ALL {
            keys.insert(button_to_key(b));
        }
        builder = builder
            .with_keys(&keys)
            .map_err(JoystickError::CreateDevice)?;

        // Add requested absolute axes
        for &axis_id in axes {
            let code = axis_id_to_code(axis_id);
            let abs_setup = UinputAbsSetup::new(code, AbsInfo::new(0, AXIS_MIN, AXIS_MAX, 0, 0, 1));
            builder = builder
                .with_absolute_axis(&abs_setup)
                .map_err(JoystickError::CreateDevice)?;
        }

        let device = builder.build().map_err(JoystickError::CreateDevice)?;

        let mut axis_values = HashMap::new();
        for &axis_id in axes {
            axis_values.insert(axis_id, 0);
        }
        Ok(Self {
            device,
            axis_values,
            button_values: [false; GamepadButton::COUNT],
        })
    }

    /// Apply axes and buttons as one event batch.
    pub fn update(
        &mut self,
        axes: &[(AxisId, i32)],
        buttons: &[(GamepadButton, bool)],
    ) -> Result<(), JoystickError> {
        let mut events = Vec::new();
        for &(axis, value) in axes {
            let clamped = value.clamp(AXIS_MIN, AXIS_MAX);
            if self.axis_values.get(&axis) != Some(&clamped) {
                self.axis_values.insert(axis, clamped);
                let code = axis_id_to_code(axis);
                events.push(InputEvent::new_now(
                    evdev::EventType::ABSOLUTE,
                    code.0,
                    clamped,
                ));
            }
        }
        for &(button, pressed) in buttons {
            if self.button_values[button.index()] != pressed {
                self.button_values[button.index()] = pressed;
                events.push(InputEvent::new_now(
                    evdev::EventType::KEY,
                    button_to_key(button).0,
                    if pressed { 1 } else { 0 },
                ));
            }
        }
        if !events.is_empty() {
            self.device
                .emit(&events)
                .map_err(JoystickError::EmitEvent)?;
        }
        Ok(())
    }

    /// Set an axis value. Only emits events if the value changed.
    pub fn set_axis(&mut self, axis: AxisId, value: i32) -> Result<(), JoystickError> {
        let clamped = value.clamp(AXIS_MIN, AXIS_MAX);

        if self.axis_values.get(&axis) == Some(&clamped) {
            return Ok(());
        }
        self.axis_values.insert(axis, clamped);

        let code = axis_id_to_code(axis);
        let event = InputEvent::new_now(evdev::EventType::ABSOLUTE, code.0, clamped);
        self.device
            .emit(&[event])
            .map_err(JoystickError::EmitEvent)?;
        Ok(())
    }

    /// Set multiple axis values at once (more efficient).
    pub fn set_axes(&mut self, values: &[(AxisId, i32)]) -> Result<(), JoystickError> {
        let mut events = Vec::new();
        for &(axis, value) in values {
            let clamped = value.clamp(AXIS_MIN, AXIS_MAX);
            if self.axis_values.get(&axis) != Some(&clamped) {
                self.axis_values.insert(axis, clamped);
                let code = axis_id_to_code(axis);
                events.push(InputEvent::new_now(
                    evdev::EventType::ABSOLUTE,
                    code.0,
                    clamped,
                ));
            }
        }
        if !events.is_empty() {
            self.device
                .emit(&events)
                .map_err(JoystickError::EmitEvent)?;
        }
        Ok(())
    }

    /// Get the device path (e.g., /dev/input/eventX).
    pub fn device_path(&mut self) -> Option<std::path::PathBuf> {
        self.device
            .enumerate_dev_nodes_blocking()
            .ok()?
            .next()?
            .ok()
    }

    /// Get current axis value.
    pub fn get_axis(&self, axis: AxisId) -> i32 {
        self.axis_values.get(&axis).copied().unwrap_or(0)
    }
}

/// Convert our button to an evdev gamepad key.
fn button_to_key(button: GamepadButton) -> Key {
    match button {
        GamepadButton::A => Key::BTN_SOUTH,
        GamepadButton::B => Key::BTN_EAST,
        GamepadButton::X => Key::BTN_NORTH,
        GamepadButton::Y => Key::BTN_WEST,
        GamepadButton::Lb => Key::BTN_TL,
        GamepadButton::Rb => Key::BTN_TR,
        GamepadButton::Back => Key::BTN_SELECT,
        GamepadButton::Start => Key::BTN_START,
        GamepadButton::Guide => Key::BTN_MODE,
        GamepadButton::L3 => Key::BTN_THUMBL,
        GamepadButton::R3 => Key::BTN_THUMBR,
        GamepadButton::DpadUp => Key::BTN_DPAD_UP,
        GamepadButton::DpadDown => Key::BTN_DPAD_DOWN,
        GamepadButton::DpadLeft => Key::BTN_DPAD_LEFT,
        GamepadButton::DpadRight => Key::BTN_DPAD_RIGHT,
    }
}

/// Convert our AxisId to evdev AbsoluteAxisType.
fn axis_id_to_code(axis: AxisId) -> AbsoluteAxisType {
    match axis {
        AxisId::X => AbsoluteAxisType::ABS_X,
        AxisId::Y => AbsoluteAxisType::ABS_Y,
        AxisId::RX => AbsoluteAxisType::ABS_RX,
        AxisId::RY => AbsoluteAxisType::ABS_RY,
        AxisId::Z => AbsoluteAxisType::ABS_Z,
        AxisId::RZ => AbsoluteAxisType::ABS_RZ,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // Requires uinput access (run with: cargo test -- --ignored)
    fn test_create_joystick() {
        let axes = vec![AxisId::X, AxisId::Y];
        assert!(VirtualJoystick::new("Test Joystick", &axes).is_ok());
    }
}
