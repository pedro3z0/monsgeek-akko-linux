//! Screen / TFT image framing for the vendor `0x25` / `0x29` commands.
//!
//! The vendor app sends one image as a sequence of 56-byte pages. Each page
//! carries a 6-byte parameter block (frame index, frame count, frame delay,
//! page number, chunk length) plus the padded payload:
//!
//! ```text
//! [cmd] [frame] [frameNum] [frameDelay] [pageLo] [pageHi] [chunkLen] [checksum] [payload 56]
//! ```
//!
//! `chunkLen` is the real byte count before padding; the firmware uses it to
//! ignore the zero fill of the final page.

use monsgeek_transport::protocol::cmd;

/// Payload bytes per screen page.
pub const SCREEN_PAGE_BYTES: usize = 56;

/// Pixel format used by the screen command pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenColorMode {
    /// 16-bit color, command `0x25`.
    Rgb16,
    /// 24-bit color, command `0x29`.
    Rgb24,
}

impl ScreenColorMode {
    /// The vendor `screen.mode` string is `"16"` for 16-bit, anything else 24-bit.
    pub fn from_vendor_mode(mode: &str) -> Self {
        if mode == "16" { Self::Rgb16 } else { Self::Rgb24 }
    }

    pub fn command(self) -> u8 {
        match self {
            Self::Rgb16 => cmd::SET_TFT_LCD_DATA,
            Self::Rgb24 => cmd::SET_SCREEN_24BIT_DATA,
        }
    }

    /// Matching read/handshake command.
    pub fn read_command(self) -> u8 {
        match self {
            Self::Rgb16 => cmd::GET_TFT_LCD_DATA,
            Self::Rgb24 => cmd::GET_SCREEN_24BIT_DATA,
        }
    }

    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb16 => 2,
            Self::Rgb24 => 3,
        }
    }

    /// Raw image bytes for a screen of this size.
    pub fn frame_bytes(self, width: u16, height: u16) -> usize {
        width as usize * height as usize * self.bytes_per_pixel()
    }
}

/// Pages needed for `len` image bytes (zero for an empty frame).
pub fn pages_for_len(len: usize) -> usize {
    len.div_ceil(SCREEN_PAGE_BYTES)
}

/// Sizing for a multi-frame screen animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenAnimationPlan {
    pub frame_bytes: usize,
    pub pages_per_frame: usize,
    pub frame_count: usize,
    pub total_pages: usize,
}

/// Compute the payload/page budget for `frame_count` frames of a screen.
pub fn animation_plan(
    mode: ScreenColorMode,
    width: u16,
    height: u16,
    frame_count: usize,
) -> ScreenAnimationPlan {
    let frame_bytes = mode.frame_bytes(width, height);
    let pages_per_frame = pages_for_len(frame_bytes);
    ScreenAnimationPlan {
        frame_bytes,
        pages_per_frame,
        frame_count,
        total_pages: pages_per_frame * frame_count,
    }
}

/// One page of a screen frame, ready to turn into a vendor command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenPage {
    pub command: u8,
    pub current_frame: u8,
    pub frame_num: u8,
    pub frame_delay: u8,
    pub page: u16,
    /// Real payload length before zero padding.
    pub chunk_len: u8,
    /// Padded to [`SCREEN_PAGE_BYTES`].
    pub payload: Vec<u8>,
}

impl ScreenPage {
    /// Parameter block passed to the transport's `send_command`.
    ///
    /// The transport inserts the command byte first and the checksum after
    /// these six bytes, reproducing the vendor frame exactly.
    pub fn to_command_data(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(6 + SCREEN_PAGE_BYTES);
        data.push(self.current_frame);
        data.push(self.frame_num);
        data.push(self.frame_delay);
        data.push((self.page & 0xFF) as u8);
        data.push((self.page >> 8) as u8);
        data.push(self.chunk_len);
        data.extend_from_slice(&self.payload);
        data
    }
}

/// Split one frame's image bytes into the vendor's 56-byte pages.
pub fn encode_screen_pages(
    mode: ScreenColorMode,
    data: &[u8],
    current_frame: u8,
    frame_num: u8,
    frame_delay: u8,
) -> Vec<ScreenPage> {
    data.chunks(SCREEN_PAGE_BYTES)
        .enumerate()
        .map(|(i, chunk)| {
            let mut payload = chunk.to_vec();
            payload.resize(SCREEN_PAGE_BYTES, 0);
            ScreenPage {
                command: mode.command(),
                current_frame,
                frame_num,
                frame_delay,
                page: i as u16,
                chunk_len: chunk.len() as u8,
                payload,
            }
        })
        .collect()
}

/// Handshake request sent before a frame write: `(command, data)` for
/// `query_command`. The vendor layout is
/// `[frame, frameNum, frameDelay, len0, len1, 0, left, top, right, bottom,
///   leftHi, topHi, rightHi, bottomHi, len2, len3]`
/// (the checksum slot sits between the two groups and is added by the
/// transport). `right`/`bottom` are exclusive: width and height.
pub fn encode_prepare_request(
    mode: ScreenColorMode,
    current_frame: u8,
    frame_num: u8,
    frame_delay: u8,
    data_len: usize,
    rect: (u16, u16, u16, u16),
) -> (u8, [u8; 16]) {
    let (left, top, right, bottom) = rect;
    let len = data_len as u32;
    (
        mode.read_command(),
        [
            current_frame,
            frame_num,
            frame_delay,
            (len & 0xFF) as u8,
            ((len >> 8) & 0xFF) as u8,
            0,
            (left & 0xFF) as u8,
            (top & 0xFF) as u8,
            (right & 0xFF) as u8,
            (bottom & 0xFF) as u8,
            (left >> 8) as u8,
            (top >> 8) as u8,
            (right >> 8) as u8,
            (bottom >> 8) as u8,
            ((len >> 16) & 0xFF) as u8,
            ((len >> 24) & 0xFF) as u8,
        ],
    )
}

/// Payload length for `SET_OLEDCLOCK` (0x28).
///
/// The vendor frame puts the date/time after the checksum slot:
/// `[0,0,0,0,0,0,chk, yearHi, yearLo, month, day, hour, minute, second]`.
pub const OLED_CLOCK_DATA_LEN: usize = 14;

/// Encode the OLED clock fields at their vendor offsets.
pub fn encode_oled_clock(
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
) -> Result<[u8; OLED_CLOCK_DATA_LEN], String> {
    if !(2000..=2099).contains(&year) {
        return Err(format!("year {year} out of range (2000-2099)"));
    }
    if !(1..=12).contains(&month) {
        return Err(format!("month {month} out of range (1-12)"));
    }
    if !(1..=31).contains(&day) {
        return Err(format!("day {day} out of range (1-31)"));
    }
    if hour > 23 || minute > 59 || second > 59 {
        return Err(format!("time {hour:02}:{minute:02}:{second:02} out of range"));
    }
    let mut data = [0u8; OLED_CLOCK_DATA_LEN];
    // Index 6 is the transport's checksum slot and stays zero here.
    data[7] = (year >> 8) as u8;
    data[8] = (year & 0xFF) as u8;
    data[9] = month;
    data[10] = day;
    data[11] = hour;
    data[12] = minute;
    data[13] = second;
    Ok(data)
}

/// Host system info shown on an OLED screen (vendor `SET_OLEDOPTION 0x22`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OledSysInfo {
    pub disk_available_gb: u16,
    pub disk_total_gb: u16,
    pub mem_used_gb: u16,
    pub mem_total_gb: u16,
    pub cpu_usage: u8,
    pub cpu_temp: u8,
    pub net_up_gb: u16,
    pub net_down_gb: u16,
}

/// Payload length for `SET_OLEDOPTION` system info.
pub const OLED_SYSINFO_DATA_LEN: usize = 21;

/// Encode system info at the vendor offsets: six zero parameter bytes, the
/// checksum slot, then the 14 payload bytes.
pub fn encode_oled_sysinfo(info: &OledSysInfo) -> [u8; OLED_SYSINFO_DATA_LEN] {
    let mut data = [0u8; OLED_SYSINFO_DATA_LEN];
    let put = |data: &mut [u8; 21], at: usize, v: u16| {
        data[at] = (v & 0xFF) as u8;
        data[at + 1] = (v >> 8) as u8;
    };
    put(&mut data, 7, info.disk_available_gb);
    put(&mut data, 9, info.disk_total_gb);
    put(&mut data, 11, info.mem_used_gb);
    put(&mut data, 13, info.mem_total_gb);
    data[15] = info.cpu_usage;
    data[16] = info.cpu_temp;
    put(&mut data, 17, info.net_up_gb);
    put(&mut data, 19, info.net_down_gb);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_selects_the_vendor_command_and_pixel_size() {
        assert_eq!(ScreenColorMode::from_vendor_mode("16"), ScreenColorMode::Rgb16);
        assert_eq!(ScreenColorMode::from_vendor_mode("24"), ScreenColorMode::Rgb24);
        assert_eq!(ScreenColorMode::Rgb16.command(), 0x25);
        assert_eq!(ScreenColorMode::Rgb24.command(), 0x29);
        assert_eq!(ScreenColorMode::Rgb16.frame_bytes(240, 135), 240 * 135 * 2);
        assert_eq!(ScreenColorMode::Rgb24.frame_bytes(240, 135), 240 * 135 * 3);
    }

    #[test]
    fn pages_carry_header_page_number_and_real_chunk_length() {
        let data: Vec<u8> = (0..120u16).map(|i| i as u8).collect();
        let pages = encode_screen_pages(ScreenColorMode::Rgb16, &data, 2, 5, 30);
        assert_eq!(pages.len(), 3);
        assert_eq!(
            pages.iter().map(|p| p.chunk_len).collect::<Vec<_>>(),
            vec![56, 56, 8]
        );
        assert_eq!(
            pages.iter().map(|p| p.page).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(pages.iter().all(|p| p.command == 0x25));
        assert!(pages.iter().all(|p| p.current_frame == 2 && p.frame_num == 5 && p.frame_delay == 30));
        // Every page is padded to the full wire payload.
        assert!(pages.iter().all(|p| p.payload.len() == SCREEN_PAGE_BYTES));
        // The final page's padding is zero.
        assert!(pages[2].payload[8..].iter().all(|&b| b == 0));

        let rebuilt: Vec<u8> = pages
            .iter()
            .flat_map(|p| p.payload[..p.chunk_len as usize].to_vec())
            .collect();
        assert_eq!(rebuilt, data);
    }

    #[test]
    fn page_number_is_little_endian_across_the_byte_boundary() {
        // 257 pages needs page 256 = 0x0100.
        let data = vec![0u8; 257 * SCREEN_PAGE_BYTES];
        let pages = encode_screen_pages(ScreenColorMode::Rgb24, &data, 0, 1, 0);
        assert_eq!(pages.len(), 257);
        let last = pages.last().unwrap();
        assert_eq!(last.page, 256);
        assert_eq!((last.page & 0xFF) as u8, 0);
        assert_eq!((last.page >> 8) as u8, 1);
        let wire = last.to_command_data();
        assert_eq!(wire[3], 0);
        assert_eq!(wire[4], 1);
        assert_eq!(wire.len(), 6 + SCREEN_PAGE_BYTES);
    }

    #[test]
    fn prepare_request_carries_len_and_rectangle_split_across_the_checksum_slot() {
        let len = 0x0102_3040usize; // exercises all four length bytes
        let (cmd, data) = encode_prepare_request(
            ScreenColorMode::Rgb16,
            3,
            7,
            25,
            len,
            (0x0102, 0x0304, 0x0506, 0x0708),
        );
        assert_eq!(cmd, 0xA5);
        assert_eq!(&data[..6], &[3, 7, 25, 0x40, 0x30, 0]);
        assert_eq!(&data[6..14], &[0x02, 0x04, 0x06, 0x08, 0x01, 0x03, 0x05, 0x07]);
        assert_eq!(&data[14..], &[0x02, 0x01]);
        // 24-bit selects the other read command.
        assert_eq!(
            encode_prepare_request(ScreenColorMode::Rgb24, 0, 1, 0, 1, (0, 0, 1, 1)).0,
            0xA9
        );
    }

    #[test]
    fn empty_frame_produces_no_pages() {
        assert!(encode_screen_pages(ScreenColorMode::Rgb16, &[], 0, 1, 0).is_empty());
    }

    #[test]
    fn clock_fields_land_after_the_checksum_slot() {
        let data = encode_oled_clock(2026, 12, 31, 23, 59, 58).unwrap();
        assert_eq!(&data[..7], &[0; 7]);
        // 2026 = 0x07EA
        assert_eq!(data[7], 0x07);
        assert_eq!(data[8], 0xEA);
        assert_eq!(&data[9..], &[12, 31, 23, 59, 58]);
        assert!(encode_oled_clock(1999, 1, 1, 0, 0, 0).is_err());
        assert!(encode_oled_clock(2026, 13, 1, 0, 0, 0).is_err());
        assert!(encode_oled_clock(2026, 1, 1, 24, 0, 0).is_err());
    }

    #[test]
    fn oled_sysinfo_fields_land_at_vendor_offsets() {
        let data = encode_oled_sysinfo(&OledSysInfo {
            disk_available_gb: 0x0102,
            disk_total_gb: 0x0304,
            mem_used_gb: 0x0506,
            mem_total_gb: 0x0708,
            cpu_usage: 42,
            cpu_temp: 65,
            net_up_gb: 0x090A,
            net_down_gb: 0x0B0C,
        });
        // Six parameter bytes, then the checksum slot at 6.
        assert_eq!(&data[..7], &[0; 7]);
        assert_eq!(&data[7..9], &[0x02, 0x01]);
        assert_eq!(&data[9..11], &[0x04, 0x03]);
        assert_eq!(&data[11..13], &[0x06, 0x05]);
        assert_eq!(&data[13..15], &[0x08, 0x07]);
        assert_eq!(&data[15..17], &[42, 65]);
        assert_eq!(&data[17..19], &[0x0A, 0x09]);
        assert_eq!(&data[19..21], &[0x0C, 0x0B]);
    }

    #[test]
    fn page_count_is_the_ceiling_of_len_over_56() {
        assert_eq!(pages_for_len(0), 0);
        assert_eq!(pages_for_len(1), 1);
        assert_eq!(pages_for_len(56), 1);
        assert_eq!(pages_for_len(57), 2);
        assert_eq!(pages_for_len(112), 2);
    }

    #[test]
    fn animation_plan_sizes_frames_and_sequences_the_payload() {
        // 240x135 RGB565 = 64,800 bytes = 1158 pages (the last page holds 8).
        let plan = animation_plan(ScreenColorMode::Rgb16, 240, 135, 3);
        assert_eq!(plan.frame_bytes, 64_800);
        assert_eq!(plan.pages_per_frame, 1_158);
        assert_eq!(plan.total_pages, 3 * 1_158);

        let frame = vec![0u8; plan.frame_bytes];
        let pages = encode_screen_pages(ScreenColorMode::Rgb16, &frame, 0, 3, 10);
        assert_eq!(pages.len(), plan.pages_per_frame);
        assert_eq!(pages.last().unwrap().chunk_len, 8);
        // Every page is the fixed wire size, so padded bytes never undershoot.
        assert_eq!(pages.len() * SCREEN_PAGE_BYTES, 1_158 * 56);
        assert!(pages.len() * SCREEN_PAGE_BYTES >= plan.frame_bytes);

        // 128x64 RGB24 = 24,576 bytes = 439 pages (last page holds 48).
        let plan24 = animation_plan(ScreenColorMode::Rgb24, 128, 64, 2);
        assert_eq!(plan24.frame_bytes, 24_576);
        assert_eq!(plan24.pages_per_frame, 439);
        assert_eq!(plan24.total_pages, 878);
        let pages24 = encode_screen_pages(ScreenColorMode::Rgb24, &vec![0u8; plan24.frame_bytes], 1, 2, 5);
        assert_eq!(pages24.last().unwrap().chunk_len, 48);
    }
}
