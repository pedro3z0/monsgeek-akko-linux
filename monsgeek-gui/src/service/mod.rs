//! Background device service — request and response types.

pub mod device;

use crate::model::DeviceInfo;

/// Requests the UI sends to the device service.
#[derive(Debug, Clone)]
pub enum Request {
    Rescan,
    Connect { index: usize },
    Disconnect,
    QueryInfo,
    QueryBattery,
    QueryLed,
    SetLed {
        mode: u8,
        brightness: u8,
        speed: u8,
        color: (u8, u8, u8),
        direction: u8,
    },
    QueryOptions,
    SetOptions {
        os_mode: u8,
        fn_layer: u8,
        anti_mistouch: bool,
        rt_stability: u8,
        wasd_swap: bool,
    },
    QueryProfile,
    SetProfile { profile: u8 },
    QueryPollingRate,
    SetPollingRate { hz: u16 },
    QueryTriggers,
    QueryKeyTrigger { key_index: u8 },
    QueryKeyColor { key_index: u8 },
    SetKeyTrigger {
        key_index: u8,
        actuation: u16,
        deactuation: u16,
        rt_press: u16,
    },
}

/// Responses the service sends back to the UI.
#[derive(Debug)]
pub enum Response {
    /// Periodic device-list update (also the auto-scan result).
    Devices(Vec<DeviceInfo>),
    Connected { info: DeviceInfo },
    Disconnected,
    Info {
        name: String,
        firmware: String,
        profile: u8,
        options: monsgeek_keyboard::KeyboardOptions,
        led: LedParamsResponse,
        polling_rate: u16,
        battery: monsgeek_keyboard::BatteryInfo,
    },
    Battery { level: u8, online: bool, idle: bool },
    Led(LedParamsResponse),
    Options {
        os_mode: u8,
        fn_layer: u8,
        anti_mistouch: bool,
        rt_stability: u8,
        wasd_swap: bool,
    },
    Profile { profile: u8 },
    PollingRate { hz: u16 },
    Triggers {
        key_count: usize,
        press_travel: Vec<u16>,
        lift_travel: Vec<u16>,
        key_modes: Vec<u8>,
        rt_press: Vec<u16>,
        rt_lift: Vec<u16>,
    },
    KeyTrigger {
        key_index: u8,
        actuation: u16,
        deactuation: u16,
        rt_press: u16,
        rt_lift: u16,
    },
    KeyColor {
        key_index: u8,
        color: (u8, u8, u8),
    },
    Error(String),
}

/// LED parameters as stored in the UI model.
#[derive(Debug, Clone)]
pub struct LedParamsResponse {
    pub mode: u8,
    pub brightness: u8,
    pub speed: u8,
    pub color: (u8, u8, u8),
    pub direction: u8,
}

impl LedParamsResponse {
    pub fn from_led_params(p: &monsgeek_keyboard::LedParams) -> Self {
        Self {
            mode: p.mode as u8,
            brightness: p.brightness,
            speed: p.speed,
            color: (p.color.r, p.color.g, p.color.b),
            direction: p.direction,
        }
    }
}
