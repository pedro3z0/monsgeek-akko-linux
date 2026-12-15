//! LED and RGB lighting types and utilities

pub use monsgeek_transport::command::{
    BRIGHTNESS_MAX, DAZZLE_OFF, DAZZLE_ON, LedMode, Rgb as RgbColor, SPEED_MAX, speed_from_wire,
    speed_to_wire,
};
use monsgeek_transport::command::{
    LedParamsResponse as TransportLedParamsResponse, SetLedParams as TransportSetLedParams,
};

/// Side-light effect ids.
///
/// The side strip uses a compact 0-6 enum, **not** the main strip's `LedMode`
/// ids: the vendor's `setSideLightSetting` maps LightOff/AlwaysOn/Breath/Neon/
/// Wave/Snake/MusicFollow2 to 0-6. Sending a main-strip id (e.g. Snake = 7)
/// selects the wrong effect or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SideLedMode {
    #[default]
    Off = 0,
    AlwaysOn = 1,
    Breath = 2,
    Neon = 3,
    Wave = 4,
    Snake = 5,
    MusicFollow2 = 6,
}

impl SideLedMode {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::AlwaysOn,
        Self::Breath,
        Self::Neon,
        Self::Wave,
        Self::Snake,
        Self::MusicFollow2,
    ];

    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.get(value as usize).copied()
    }

    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::AlwaysOn => "Always On",
            Self::Breath => "Breathing",
            Self::Neon => "Neon",
            Self::Wave => "Wave",
            Self::Snake => "Snake",
            Self::MusicFollow2 => "Music Sync",
        }
    }
}

/// Matrix positions in the stored user-GIF animation (126 × RGB).
pub const USERGIF_POSITIONS: usize = 126;
/// Bytes per user-GIF page.
pub const USERGIF_PAGE_BYTES: usize = 56;

/// Encode one user-GIF frame into the vendor's `SET_USERGIF 0x12` pages.
///
/// Wire: `[page] [currentFrame] [frameNum] [frameDelay] [0] [0] [checksum] [payload]`.
/// The payload is packed RGB per matrix position and the last page is short
/// (42 bytes), exactly like the vendor app.
pub fn encode_user_gif_pages(
    colors: &[(u8, u8, u8)],
    current_frame: u8,
    frame_num: u8,
    frame_delay: u8,
) -> Vec<Vec<u8>> {
    let mut raw = vec![0u8; USERGIF_POSITIONS * 3];
    for (i, &(r, g, b)) in colors.iter().take(USERGIF_POSITIONS).enumerate() {
        raw[i * 3] = r;
        raw[i * 3 + 1] = g;
        raw[i * 3 + 2] = b;
    }
    raw.chunks(USERGIF_PAGE_BYTES)
        .enumerate()
        .map(|(page, chunk)| {
            let mut data = Vec::with_capacity(7 + chunk.len());
            // Index 6 is the transport's checksum slot.
            data.extend_from_slice(&[page as u8, current_frame, frame_num, frame_delay, 0, 0, 0]);
            data.extend_from_slice(chunk);
            data
        })
        .collect()
}

/// LED parameters
#[derive(Debug, Clone)]
pub struct LedParams {
    /// Current mode
    pub mode: LedMode,
    /// Brightness (0-100)
    pub brightness: u8,
    /// Speed (mode-specific)
    pub speed: u8,
    /// Color (for modes that use it)
    pub color: RgbColor,
    /// Direction (for wave modes)
    pub direction: u8,
}

impl Default for LedParams {
    fn default() -> Self {
        Self {
            mode: LedMode::Constant,
            brightness: 100,
            speed: 50,
            color: RgbColor::WHITE,
            direction: 0,
        }
    }
}

impl LedParams {
    /// Convert to transport SetLedParams command
    pub fn to_transport_cmd(&self) -> TransportSetLedParams {
        let dazzle = (self.direction & 0x0F) == DAZZLE_ON;
        let layer = self.direction >> 4;

        TransportSetLedParams {
            mode: self.mode,
            speed: self.speed,
            brightness: self.brightness,
            color: self.color,
            dazzle,
            layer,
            // Same high nibble: UserPicture reads it as a layer, other modes
            // read it as the effect option (wave direction, music style, ...).
            effect_option: layer,
        }
    }

    /// Create from transport LedParamsResponse
    pub fn from_transport_response(resp: &TransportLedParamsResponse) -> Self {
        Self {
            mode: resp.mode,
            speed: resp.speed,
            brightness: resp.brightness,
            color: resp.color,
            direction: resp.option_raw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_gif_pages_carry_header_and_short_last_page() {
        let mut colors = vec![(0u8, 0u8, 0u8); USERGIF_POSITIONS];
        colors[0] = (1, 2, 3);
        colors[125] = (4, 5, 6);
        let pages = encode_user_gif_pages(&colors, 2, 5, 10);
        assert_eq!(pages.len(), 7);
        assert_eq!(&pages[0][..7], &[0, 2, 5, 10, 0, 0, 0]);
        assert_eq!(&pages[0][7..10], &[1, 2, 3]);
        assert_eq!(pages[0].len(), 7 + USERGIF_PAGE_BYTES);
        // 126 * 3 = 378 = 6 * 56 + 42.
        assert_eq!(pages[6][0], 6);
        assert_eq!(pages[6].len(), 7 + 42);
        assert_eq!(&pages[6][7 + 39..], &[4, 5, 6]);
    }

    #[test]
    fn user_gif_missing_positions_are_black() {
        let pages = encode_user_gif_pages(&[(9, 8, 7)], 0, 1, 0);
        assert_eq!(&pages[0][7..10], &[9, 8, 7]);
        assert!(pages[0][10..].iter().all(|&b| b == 0));
    }
}
