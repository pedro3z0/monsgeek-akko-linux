//! Shared UI model — state that drives the entire GUI.

use monsgeek_keyboard::{LedParams, BatteryInfo, KeyboardOptions};

/// Per-key trigger settings (raw firmware units).
#[derive(Debug, Clone, Default)]
pub struct TriggerTableView {
    pub key_count: usize,
    pub press_travel: Vec<u16>,
    pub lift_travel: Vec<u16>,
    pub rt_press: Vec<u16>,
    pub rt_lift: Vec<u16>,
    pub key_modes: Vec<u8>,
    pub bottom_deadzone: Vec<u16>,
    pub top_deadzone: Vec<u16>,
}

impl TriggerTableView {
    pub fn new(key_count: usize) -> Self {
        Self {
            key_count,
            press_travel: vec![0; key_count],
            lift_travel: vec![0; key_count],
            rt_press: vec![0; key_count],
            rt_lift: vec![0; key_count],
            key_modes: vec![0; key_count],
            bottom_deadzone: vec![0; key_count],
            top_deadzone: vec![0; key_count],
        }
    }
}

/// Per-key color (RGB) for the keyboard layout.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Anything the UI can display or edit.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub device: Option<DeviceInfo>,
    pub devices: Vec<DeviceInfo>,
    pub led: LedParams,
    pub triggers: TriggerTableView,
    pub options: KeyboardOptions,
    pub battery: BatteryInfo,
    pub profile: u8,
    pub polling_rate: u16,
    pub firmware_version: u16,
    pub connected_since: u64,
    pub status: String,
    pub connected: bool,
    pub has_magnetism: bool,
    /// Per-key RGB colors (indexed by matrix position).
    pub key_colors: Vec<KeyColor>,
    /// Currently selected key index (for sidebar settings).
    pub selected_key: Option<usize>,
}

/// Information about a discovered device.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub vid: u16,
    pub pid: u16,
    pub transport: TransportType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportType {
    Wired,
    Dongle,
    Bluetooth,
}

impl std::fmt::Display for TransportType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Wired => write!(f, "Wired"),
            Self::Dongle => write!(f, "2.4GHz Dongle"),
            Self::Bluetooth => write!(f, "Bluetooth"),
        }
    }
}

impl AppState {
    /// Ensure key_colors has at least `n` entries.
    pub fn ensure_key_colors(&mut self, n: usize) {
        self.key_colors.resize(n, KeyColor::default());
    }
}
