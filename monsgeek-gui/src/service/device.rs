//! Device service — runs device discovery and communication in a background thread.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc as futures_mpsc;

use monsgeek_keyboard::KeyboardInterface;
use monsgeek_transport::protocol::ProtocolFamily;
use monsgeek_transport::{
    list_devices_sync, open_device_sync,
    DiscoveredDevice, FlowControlTransport,
};

use crate::model::{DeviceInfo, TransportType};
use super::{Request, Response, LedParamsResponse};

const DEFAULT_KEY_COUNT: u8 = 82;

fn map_transport(ty: monsgeek_transport::TransportType) -> TransportType {
    match ty {
        monsgeek_transport::TransportType::HidWired => TransportType::Wired,
        monsgeek_transport::TransportType::HidDongle => TransportType::Dongle,
        monsgeek_transport::TransportType::Bluetooth => TransportType::Bluetooth,
        _ => TransportType::Wired,
    }
}

fn to_device_info(dev: &DiscoveredDevice) -> DeviceInfo {
    let name = dev
        .info
        .product_name
        .clone()
        .unwrap_or_else(|| format!("{:04x}:{:04x}", dev.info.vid, dev.info.pid));
    DeviceInfo {
        name,
        vid: dev.info.vid,
        pid: dev.info.pid,
        transport: map_transport(dev.info.transport_type),
    }
}

fn open_keyboard(dev: &DiscoveredDevice) -> Result<KeyboardInterface, String> {
    let flow: std::sync::Arc<FlowControlTransport> =
        open_device_sync(dev).map_err(|e| e.to_string())?;
    let info = flow.device_info();
    let protocol = ProtocolFamily::detect(info.product_name.as_deref(), info.pid);
    Ok(KeyboardInterface::new(flow, DEFAULT_KEY_COUNT, true, protocol))
}

pub struct DeviceService {
    _thread: thread::JoinHandle<()>,
}

impl DeviceService {
    pub fn spawn(
        req_rx: mpsc::Receiver<Request>,
        mut resp_tx: futures_mpsc::Sender<Response>,
    ) -> Self {
        let thread = thread::spawn(move || {
            let mut keyboard: Option<KeyboardInterface> = None;
            let mut last_scan = Instant::now() - Duration::from_secs(10);
            let mut last_battery = Instant::now();
            let mut last_devices: Vec<DiscoveredDevice> = Vec::new();
            let mut auto_connect_tried = Instant::now() - Duration::from_secs(60);

            loop {
                // Drain all pending UI requests.
                loop {
                    match req_rx.try_recv() {
                        Ok(req) => {
                            Self::handle_request(req, &mut keyboard, &mut resp_tx, &mut last_devices);
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => return,
                    }
                }

                match &mut keyboard {
                    None => {
                        // Auto-scan while disconnected.
                        if last_scan.elapsed() >= Duration::from_secs(2) {
                            last_scan = Instant::now();
                            match list_devices_sync() {
                                Ok(devs) => {
                                    let infos: Vec<DeviceInfo> =
                                        devs.iter().map(to_device_info).collect();
                                    let _ = resp_tx.try_send(Response::Devices(infos.clone()));
                                    last_devices = devs;

                                    // Auto-connect when exactly one device is present.
                                    if devs.len() == 1
                                        && auto_connect_tried.elapsed() >= Duration::from_secs(60)
                                    {
                                        auto_connect_tried = Instant::now();
                                        match open_keyboard(&devs[0]) {
                                            Ok(kb) => {
                                                let info = to_device_info(&devs[0]);
                                                keyboard = Some(kb);
                                                let _ = resp_tx.try_send(Response::Connected { info });
                                            }
                                            Err(e) => {
                                                let _ = resp_tx.try_send(Response::Error(
                                                    format!("Failed to open device: {}", e),
                                                ));
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = resp_tx.try_send(Response::Error(e.to_string()));
                                }
                            }
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    Some(kb) => {
                        // Poll battery while connected.
                        if last_battery.elapsed() >= Duration::from_secs(5) {
                            last_battery = Instant::now();
                            if let Ok(batt) = kb.get_battery() {
                                let _ = resp_tx.try_send(Response::Battery {
                                    level: batt.level,
                                    online: batt.online,
                                    idle: batt.idle,
                                });
                            }
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                }
            }
        });

        Self { _thread: thread }
    }
