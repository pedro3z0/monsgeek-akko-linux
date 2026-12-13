//! Right sidebar panel for configuring a selected key's trigger settings.

use gtk4::prelude::*;
use gtk4::{Box, Button, Entry, Frame, Label, Orientation, Widget};

use crate::model::AppState;
use crate::service::Request;
use std::cell::RefCell;
use std::rc::Rc;

pub struct KeySettings {
    box_: Box,
    key_label: Label,
    actuation_entry: Entry,
    release_entry: Entry,
    rt_press_entry: Entry,
    rt_lift_entry: Entry,
    apply_btn: Button,
    state: Rc<RefCell<AppState>>,
    req_tx: std::sync::mpsc::Sender<Request>,
}

impl KeySettings {
    pub fn new(state: &Rc<RefCell<AppState>>, req_tx: std::sync::mpsc::Sender<Request>) -> Self {
        let box_ = Box::new(Orientation::Vertical, 6);
        box_.set_width_request(320);
        box_.set_hexpand(false);
        box_.set_vexpand(true);
        box_.set_margin_start(6);
        box_.set_margin_end(6);
        box_.set_margin_top(6);
        box_.set_margin_bottom(6);

        let title = Label::new(Some("Key Settings"));
        title.set_halign(gtk4::Align::Start);
        title.set_xalign(0.0);
        title.set_margin_bottom(8);
        box_.append(&title);

        let no_key = Label::new(Some("Click a key on the keyboard to configure it."));
        no_key.set_halign(gtk4::Align::Start);
        no_key.set_xalign(0.0);
        no_key.set_wrap(true);
        no_key.set_margin_bottom(16);
        box_.append(&no_key);

        let key_label = Label::new(Some("Key: —"));
        key_label.set_halign(gtk4::Align::Start);
        key_label.set_xalign(0.0);
        key_label.set_margin_bottom(12);
        box_.append(&key_label);

        let act_frame = Frame::new(Some("Actuation (press travel)"));
        act_frame.set_hexpand(true);
        let act_box = Box::new(Orientation::Vertical, 4);
        act_box.set_margin_start(8);
        act_box.set_margin_end(8);
        act_box.set_margin_top(8);
        act_box.set_margin_bottom(8);
        let act_entry = Entry::new();
        act_entry.set_placeholder_text(Some("raw units"));
        act_entry.set_hexpand(true);
        act_box.append(&act_entry);
        act_frame.set_child(Some(&act_box));
        box_.append(&act_frame);

        let rel_frame = Frame::new(Some("Release (lift travel)"));
        rel_frame.set_hexpand(true);
        let rel_box = Box::new(Orientation::Vertical, 4);
        rel_box.set_margin_start(8);
        rel_box.set_margin_end(8);
        rel_box.set_margin_top(8);
        rel_box.set_margin_bottom(8);
        let rel_entry = Entry::new();
        rel_entry.set_placeholder_text(Some("raw units"));
        rel_entry.set_hexpand(true);
        rel_box.append(&rel_entry);
        rel_frame.set_child(Some(&rel_box));
        box_.append(&rel_frame);

        let rt_frame = Frame::new(Some("RT Press Sensitivity"));
        rt_frame.set_hexpand(true);
        let rt_box = Box::new(Orientation::Vertical, 4);
        rt_box.set_margin_start(8);
        rt_box.set_margin_end(8);
        rt_box.set_margin_top(8);
        rt_box.set_margin_bottom(8);
        let rt_entry = Entry::new();
        rt_entry.set_placeholder_text(Some("raw units"));
        rt_entry.set_hexpand(true);
        rt_box.append(&rt_entry);
        rt_frame.set_child(Some(&rt_box));
        box_.append(&rt_frame);

        let rt_lift_frame = Frame::new(Some("RT Lift Sensitivity"));
        rt_lift_frame.set_hexpand(true);
        let rt_lift_box = Box::new(Orientation::Vertical, 4);
        rt_lift_box.set_margin_start(8);
        rt_lift_box.set_margin_end(8);
        rt_lift_box.set_margin_top(8);
        rt_lift_box.set_margin_bottom(8);
        let rt_lift_entry = Entry::new();
        rt_lift_entry.set_placeholder_text(Some("raw units"));
        rt_lift_entry.set_hexpand(true);
        rt_lift_box.append(&rt_lift_entry);
        rt_lift_frame.set_child(Some(&rt_lift_box));
        box_.append(&rt_lift_frame);

        let apply_btn = Button::with_label("Apply to Key");
        apply_btn.set_hexpand(true);
        apply_btn.set_margin_top(8);
        box_.append(&apply_btn);

        Self {
            box_,
            key_label,
            actuation_entry: act_entry,
            release_entry: rel_entry,
            rt_press_entry: rt_entry,
            rt_lift_entry: rt_lift_entry,
            apply_btn,
            state: state.clone(),
            req_tx,
        }
    }

    pub fn widget(&self) -> &Box {
        &self.box_
    }

    pub fn upcast_widget(&self) -> &gtk4::Widget {
        self.box_.upcast_ref::<gtk4::Widget>()
    }

    pub fn select_key(&self, key_index: usize, state: &AppState) {
        self.key_label.set_text(&format!("Key: {}", key_index));
        if let Some(t) = state.triggers.press_travel.get(key_index) {
            self.actuation_entry.set_text(&t.to_string());
        } else { self.actuation_entry.set_text(""); }
        if let Some(t) = state.triggers.lift_travel.get(key_index) {
            self.release_entry.set_text(&t.to_string());
        } else { self.release_entry.set_text(""); }
        if let Some(p) = state.triggers.rt_press.get(key_index) {
            self.rt_press_entry.set_text(&p.to_string());
        } else { self.rt_press_entry.set_text(""); }
        if let Some(l) = state.triggers.rt_lift.get(key_index) {
            self.rt_lift_entry.set_text(&l.to_string());
        } else { self.rt_lift_entry.set_text(""); }
    }

    pub fn connect_apply<F: Fn() + 'static>(&self, f: F) {
        self.apply_btn.connect_clicked(move |_| f());
    }

    pub fn get_values(&self) -> (u16, u16, u16) {
        let actuation: u16 = self.actuation_entry.text().parse().unwrap_or(0);
        let deactuation: u16 = self.release_entry.text().parse().unwrap_or(0);
        let rt_press: u16 = self.rt_press_entry.text().parse().unwrap_or(0);
        (actuation, deactuation, rt_press)
    }
}