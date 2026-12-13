//! Main UI layout assembly — top bar + keyboard area + sidebar.

use gtk4::prelude::*;
use gtk4::{
    ApplicationWindow, Box, Button, Label, Orientation, Widget, Align,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;

use crate::model::{AppState, TransportType};
use crate::service::{Request, Response};
use crate::ui::keyboard::KeyboardWidget;
use crate::ui::key_settings::KeySettings;

pub struct MonsGeekApp {
    window: ApplicationWindow,
    state: Rc<RefCell<AppState>>,
    req_tx: mpsc::Sender<Request>,
    root_widget: Widget,
    keyboard: KeyboardWidget,
    key_settings: KeySettings,
    device_label: Label,
    battery_label: Label,
    status_label: Label,
    connect_btn: Button,
    disconnect_btn: Button,
}

impl MonsGeekApp {
    pub fn new(state: AppState, req_tx: mpsc::Sender<Request>) -> Self {
        let state_rc = Rc::new(RefCell::new(state));

        let window = ApplicationWindow::builder()
            .title("MonsGeek/Akko GUI")
            .default_width(1400)
            .default_height(900)
            .build();

        let vbox = Box::new(Orientation::Vertical, 0);

        let top_bar = Box::new(Orientation::Horizontal, 8);
        top_bar.set_margin_start(8);
        top_bar.set_margin_end(8);
        top_bar.set_margin_top(4);
        top_bar.set_margin_bottom(4);
        top_bar.set_hexpand(true);
        top_bar.set_vexpand(false);

        let device_label = Label::new(Some("Device: —"));
        device_label.set_hexpand(true);
        device_label.set_halign(Align::Start);
        device_label.set_xalign(0.0);

        let battery_label = Label::new(Some("Battery: —"));
        battery_label.set_halign(Align::Center);

        let status_label = Label::new(Some("Scanning for devices..."));
        status_label.set_halign(Align::Center);
        status_label.set_xalign(0.5);

        let connect_btn = Button::with_label("Connect");
        connect_btn.set_hexpand(false);
        connect_btn.set_sensitive(false);

        let disconnect_btn = Button::with_label("Disconnect");
        disconnect_btn.set_hexpand(false);
        disconnect_btn.set_sensitive(false);

        top_bar.append(&device_label);
        top_bar.append(&battery_label);
        top_bar.append(&status_label);
        top_bar.append(&connect_btn);
        top_bar.append(&disconnect_btn);

        let content = Box::new(Orientation::Horizontal, 0);
        content.set_hexpand(true);
        content.set_vexpand(true);

        let keyboard = KeyboardWidget::new(state_rc.clone());
        keyboard.connect_click();

        let key_settings = KeySettings::new(&state_rc, req_tx.clone());

        let req_tx_for_select = req_tx.clone();
        let state_for_select = state_rc.clone();
        keyboard.set_on_key_click(move |key_index| {
            state_for_select.borrow_mut().selected_key = Some(key_index);
            let _ = req_tx_for_select.send(Request::QueryKeyTrigger { key_index: key_index as u8 });
        });

        content.append(keyboard.upcast_widget());
        content.append(key_settings.upcast_widget());

        vbox.append(&top_bar);
        vbox.append(&content);

        window.set_child(Some(&vbox));

        let root_widget = vbox.upcast::<Widget>();

        let req_tx_conn = req_tx.clone();
        connect_btn.connect_clicked(move |_| {
            let _ = req_tx_conn.send(Request::Rescan);
        });

        let req_tx_dis = req_tx.clone();
        disconnect_btn.connect_clicked(move |_| {
            let _ = req_tx_dis.send(Request::Disconnect);
        });

        let req_tx_apply = req_tx.clone();
        let state_for_apply = state_rc.clone();
        key_settings.connect_apply(move || {
            let state = state_for_apply.borrow();
            let key_index = match state.selected_key {
                Some(k) => k,
                None => return,
            };
            let (actuation, deactuation, rt_press) = key_settings.get_values();
            drop(state);
            let _ = req_tx_apply.send(Request::SetKeyTrigger {
                key_index: key_index as u8,
                actuation,
                deactuation,
                rt_press,
            });
        });

        Self {
            window,
            state: state_rc,
            req_tx,
            root_widget,
            keyboard,
            key_settings,
            device_label,
            battery_label,
            status_label,
            connect_btn,
            disconnect_btn,
        }
    }

    pub fn root_widget(&self) -> &Widget {
        &self.root_widget
    }

    pub fn state(&self) -> Rc<RefCell<AppState>> {
        self.state.clone()
    }

    pub fn req_tx(&self) -> &mpsc::Sender<Request> {
        &self.req_tx
    }

    pub fn apply_response(&mut self, resp: Response) {
        let mut state = self.state.borrow_mut();
        match resp {
            Response::Devices(infos) => {
                state.devices = infos.clone();
                if !infos.is_empty() {
                    state.status = format!("Found {} device(s)", infos.len());
                    let _ = self.req_tx.send(Request::Connect { index: 0 });
                } else {
                    state.status = "No devices found. Scanning...".to_string();
                }
            }
            Response::Connected { info } => {
                state.device = Some(info.clone());
                state.connected = true;
                state.status = format!("Connected: {}", info.name);
                self.device_label.set_text(&format!("Device: {} ({})", info.name, info.transport));
                self.connect_btn.set_sensitive(false);
                self.disconnect_btn.set_sensitive(true);
                let _ = self.req_tx.send(Request::QueryInfo);
                let _ = self.req_tx.send(Request::QueryLed);
                let _ = self.req_tx.send(Request::QueryTriggers);
                state.ensure_key_colors(82);
                for i in 0..82u8 {
                    let _ = self.req_tx.send(Request::QueryKeyColor { key_index: i });
                }
            }
            Response::Disconnected => {
                state.connected = false;
                state.device = None;
                state.status = "Disconnected".to_string();
                self.device_label.set_text("Device: —");
                self.battery_label.set_text("Battery: —");
                self.status_label.set_text("Disconnected. Scanning...");
                self.connect_btn.set_sensitive(true);
                self.disconnect_btn.set_sensitive(false);
            }
            Response::Info { name, firmware, profile, options, led, polling_rate, battery } => {
                state.profile = profile;
                state.options = options;
                state.led.mode = monsgeek_keyboard::LedMode::from_u8(led.mode).unwrap_or(monsgeek_keyboard::LedMode::Off);
                state.led.brightness = led.brightness;
                state.led.speed = led.speed;
                state.led.color = monsgeek_keyboard::RgbColor { r: led.color.0, g: led.color.1, b: led.color.2 };
                state.polling_rate = polling_rate;
                state.battery = battery;
                state.status = format!("Connected: {} (v{})", name, firmware);
                self.battery_label.set_text(&format!("Battery: {}%", battery.level));
                self.keyboard.queue_draw();
            }
            Response::Led(led) => {
                state.led.mode = monsgeek_keyboard::LedMode::from_u8(led.mode).unwrap_or(monsgeek_keyboard::LedMode::Off);
                state.led.brightness = led.brightness;
                state.led.speed = led.speed;
                state.led.color = monsgeek_keyboard::RgbColor { r: led.color.0, g: led.color.1, b: led.color.2 };
                state.led.direction = led.direction;
                self.keyboard.queue_draw();
            }
            Response::Battery { level, online, idle } => {
                state.battery.level = level;
                state.battery.online = online;
                state.battery.idle = idle;
                self.battery_label.set_text(&format!("Battery: {}%", level));
            }
            Response::Options { os_mode, fn_layer, anti_mistouch, rt_stability, wasd_swap } => {
                state.options = monsgeek_keyboard::KeyboardOptions {
                    os_mode, fn_layer, anti_mistouch, rt_stability, wasd_swap,
                };
            }
            Response::Profile { profile } => {
                state.profile = profile;
            }
            Response::PollingRate { hz } => {
                state.polling_rate = hz;
            }
            Response::Triggers { key_count, press_travel, lift_travel, key_modes, rt_press, rt_lift } => {
                state.triggers.key_count = key_count;
                state.triggers.press_travel = press_travel;
                state.triggers.lift_travel = lift_travel;
                state.triggers.key_modes = key_modes;
                state.triggers.rt_press = rt_press;
                state.triggers.rt_lift = rt_lift;
                self.keyboard.queue_draw();
                if let Some(ki) = state.selected_key {
                    self.key_settings.select_key(ki, &state);
                }
            }
            Response::KeyTrigger { key_index, actuation, deactuation, rt_press, rt_lift } => {
                if let Some(t) = state.triggers.press_travel.get_mut(key_index as usize) {
                    *t = actuation;
                }
                if let Some(t) = state.triggers.lift_travel.get_mut(key_index as usize) {
                    *t = deactuation;
                }
                if let Some(p) = state.triggers.rt_press.get_mut(key_index as usize) {
                    *p = rt_press;
                }
                if let Some(l) = state.triggers.rt_lift.get_mut(key_index as usize) {
                    *l = rt_lift;
                }
                self.keyboard.queue_draw();
                if state.selected_key == Some(key_index as usize) {
                    self.key_settings.select_key(key_index as usize, &state);
                }
            }
            Response::KeyColor { key_index, color } => {
                state.ensure_key_colors(key_index as usize + 1);
                if let Some(kc) = state.key_colors.get_mut(key_index as usize) {
                    kc.r = color.0;
                    kc.g = color.1;
                    kc.b = color.2;
                }
                self.keyboard.queue_draw();
            }
            Response::Error(e) => {
                state.status = format!("Error: {}", e);
            }
            _ => {}
        }
        drop(state);
        self.status_label.set_text(&self.state.borrow().status);
    }

    pub fn refresh_keyboard(&self) {
        self.keyboard.queue_draw();
    }
}