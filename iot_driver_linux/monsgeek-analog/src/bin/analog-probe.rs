//! Hardware probe: open the first MonsGeek/Akko vendor device, enable depth
//! reporting and print analog values for a few seconds.
//!
//! Run with the keyboard connected and (ideally) no other process holding it:
//!   cargo run -p monsgeek-analog --bin analog-probe -- [seconds]
//!
//! Press keys while it runs. Silence means the depth stream is gated (see
//! docs/bugs/depth_report_speed_gate_bug.txt) or no key moved.

use std::sync::Arc;
use std::time::{Duration, Instant};

use monsgeek_analog::{AnalogReader, ReaderConfig, read_global};
use monsgeek_keyboard::{KeyboardInterface, ProtocolFamily};
use monsgeek_transport::{DeviceDiscovery, HidDiscovery};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);

    let discovery = HidDiscovery::new();
    let devices = discovery.list_devices()?;
    let dev = devices
        .into_iter()
        .find(|d| d.info.vid == 0x3151)
        .ok_or("No MonsGeek/Akko HID device found")?;

    println!(
        "Using {:04x}:{:04x} {} ({:?})",
        dev.info.vid, dev.info.pid, dev.info.device_path, dev.info.transport_type
    );

    // 84 = scan extent of the FUN60 Pro matrix; the depth stream only needs the
    // key index, so this is a safe default for this family.
    let kb = KeyboardInterface::open_device(&dev, 84, true, ProtocolFamily::Ry5088)?;
    let reader = AnalogReader::start(Arc::new(kb), ReaderConfig::default())?;

    println!("Reading depth for {seconds}s - press keys now...");
    let start = Instant::now();
    let mut last = [0f32; 128];
    while start.elapsed() < Duration::from_secs(seconds) {
        for usage in 0..128u16 {
            let v = read_global(usage);
            if (v - last[usage as usize]).abs() > 0.001 {
                println!("  usage 0x{usage:02X} = {v:.3}");
                last[usage as usize] = v;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(reader);
    println!("done");
    Ok(())
}
