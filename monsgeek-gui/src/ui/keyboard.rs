//! Keyboard layout widget — DrawingArea with custom Cairo rendering.

use cairo::Context as CairoContext;
use gtk4::prelude::*;
use gtk4::{DrawingArea, GestureClick};
use std::cell::RefCell;
use std::rc::Rc;

use crate::model::AppState;

const KEY_W: f64 = 48.0;
const KEY_H: f64 = 48.0;
const GAP: f64 = 6.0;
const START_X: f64 = 20.0;
const START_Y: f64 = 20.0;

/// A key definition for visual layout.
#[derive(Debug, Clone, Copy)]
pub struct KeyDef {
    pub index: usize,
    pub label: &'static str,
    pub row: u32,
    pub col: u32,
    pub col_span: u32,
    pub row_span: u32,
}

const KEY_DEFS: &[KeyDef] = &[
    KeyDef { index:  6, label: "F1",  row: 0, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index: 12, label: "F2",  row: 0, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 18, label: "F3",  row: 0, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 24, label: "F4",  row: 0, col: 4,  col_span: 1, row_span: 1 },
    KeyDef { index: 30, label: "F5",  row: 0, col: 5,  col_span: 1, row_span: 1 },
    KeyDef { index: 36, label: "F6",  row: 0, col: 6,  col_span: 1, row_span: 1 },
    KeyDef { index: 42, label: "F7",  row: 0, col: 7,  col_span: 1, row_span: 1 },
    KeyDef { index: 48, label: "F8",  row: 0, col: 8,  col_span: 1, row_span: 1 },
    KeyDef { index: 54, label: "F9",  row: 0, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 60, label: "F10", row: 0, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index: 66, label: "F11", row: 0, col: 11, col_span: 1, row_span: 1 },
    KeyDef { index: 72, label: "F12", row: 0, col: 12, col_span: 1, row_span: 1 },
    KeyDef { index: 78, label: "Del", row: 0, col: 13, col_span: 1, row_span: 1 },
    KeyDef { index:  0, label: "Esc", row: 0, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index:  1, label: "`",  row: 1, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index: 13, label: "1",  row: 1, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index: 14, label: "2",  row: 1, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 19, label: "3",  row: 1, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 25, label: "4",  row: 1, col: 4,  col_span: 1, row_span: 1 },
    KeyDef { index: 31, label: "5",  row: 1, col: 5,  col_span: 1, row_span: 1 },
    KeyDef { index: 37, label: "6",  row: 1, col: 6,  col_span: 1, row_span: 1 },
    KeyDef { index: 43, label: "7",  row: 1, col: 7,  col_span: 1, row_span: 1 },
    KeyDef { index: 49, label: "8",  row: 1, col: 8,  col_span: 1, row_span: 1 },
    KeyDef { index: 55, label: "9",  row: 1, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 61, label: "0",  row: 1, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index: 73, label: "-",  row: 1, col: 11, col_span: 1, row_span: 1 },
    KeyDef { index: 79, label: "=",  row: 1, col: 12, col_span: 1, row_span: 1 },
    KeyDef { index: 80, label: "BS",  row: 1, col: 13, col_span: 1, row_span: 1 },
    KeyDef { index:  2, label: "Tab", row: 2, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index:  8, label: "Q",   row: 2, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index:  9, label: "W",   row: 2, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 20, label: "E",   row: 2, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 26, label: "R",   row: 2, col: 4,  col_span: 1, row_span: 1 },
    KeyDef { index: 32, label: "T",   row: 2, col: 5,  col_span: 1, row_span: 1 },
    KeyDef { index: 38, label: "Y",   row: 2, col: 6,  col_span: 1, row_span: 1 },
    KeyDef { index: 44, label: "U",   row: 2, col: 7,  col_span: 1, row_span: 1 },
    KeyDef { index: 50, label: "I",   row: 2, col: 8,  col_span: 1, row_span: 1 },
    KeyDef { index: 56, label: "O",   row: 2, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 62, label: "P",   row: 2, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index: 67, label: "[",   row: 2, col: 11, col_span: 1, row_span: 1 },
    KeyDef { index: 81, label: "]",   row: 2, col: 12, col_span: 1, row_span: 1 },
    KeyDef { index: 82, label: "\\",  row: 2, col: 13, col_span: 1, row_span: 1 },
    KeyDef { index:  3, label: "Caps", row: 3, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index: 10, label: "A",   row: 3, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index: 11, label: "S",   row: 3, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 21, label: "D",   row: 3, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 27, label: "F",   row: 3, col: 4,  col_span: 1, row_span: 1 },
    KeyDef { index: 33, label: "G",   row: 3, col: 5,  col_span: 1, row_span: 1 },
    KeyDef { index: 39, label: "H",   row: 3, col: 6,  col_span: 1, row_span: 1 },
    KeyDef { index: 45, label: "J",   row: 3, col: 7,  col_span: 1, row_span: 1 },
    KeyDef { index: 51, label: "K",   row: 3, col: 8,  col_span: 1, row_span: 1 },
    KeyDef { index: 57, label: "L",   row: 3, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 63, label: ";",   row: 3, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index: 71, label: "'",   row: 3, col: 11, col_span: 1, row_span: 1 },
    KeyDef { index: 70, label: "Ent", row: 3, col: 12, col_span: 1, row_span: 1 },
    KeyDef { index:  4, label: "Shft", row: 4, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index: 16, label: "Z",   row: 4, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index: 17, label: "X",   row: 4, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 28, label: "C",   row: 4, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 34, label: "V",   row: 4, col: 4,  col_span: 1, row_span: 1 },
    KeyDef { index: 40, label: "B",   row: 4, col: 5,  col_span: 1, row_span: 1 },
    KeyDef { index: 46, label: "N",   row: 4, col: 6,  col_span: 1, row_span: 1 },
    KeyDef { index: 52, label: "M",   row: 4, col: 7,  col_span: 1, row_span: 1 },
    KeyDef { index: 59, label: ",",   row: 4, col: 8,  col_span: 1, row_span: 1 },
    KeyDef { index: 67, label: ".",   row: 4, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 75, label: "/",   row: 4, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index: 83, label: "Shft", row: 4, col: 11, col_span: 2, row_span: 1 },
    KeyDef { index:  5, label: "Ctrl", row: 5, col: 0,  col_span: 1, row_span: 1 },
    KeyDef { index: 11, label: "Fn",   row: 5, col: 1,  col_span: 1, row_span: 1 },
    KeyDef { index: 11, label: "Win",  row: 5, col: 2,  col_span: 1, row_span: 1 },
    KeyDef { index: 17, label: "Alt",  row: 5, col: 3,  col_span: 1, row_span: 1 },
    KeyDef { index: 29, label: "Space",row: 5, col: 4,  col_span: 5, row_span: 1 },
    KeyDef { index: 35, label: "Alt",  row: 5, col: 9,  col_span: 1, row_span: 1 },
    KeyDef { index: 36, label: "Fn",   row: 5, col: 10, col_span: 1, row_span: 1 },
    KeyDef { index:  5, label: "Ctrl", row: 5, col: 11, col_span: 1, row_span: 1 },
    KeyDef { index: 84, label: "←",    row: 5, col: 12, col_span: 1, row_span: 1 },
    KeyDef { index: 84, label: "↑",    row: 5, col: 13, col_span: 1, row_span: 1 },
    KeyDef { index: 84, label: "↓",    row: 5, col: 14, col_span: 1, row_span: 1 },
    KeyDef { index: 84, label: "→",    row: 5, col: 15, col_span: 1, row_span: 1 },
];

fn key_rect(kd: &KeyDef) -> (f64, f64, f64, f64) {
    let x = START_X + kd.col as f64 * (KEY_W + GAP);
    let y = START_Y + kd.row as f64 * (KEY_H + GAP);
    let w = kd.col_span as f64 * KEY_W + (kd.col_span as f64 - 1.0) * GAP;
    let h = kd.row_span as f64 * KEY_H + (kd.row_span as f64 - 1.0) * GAP;
    (x, y, w, h)
}

fn find_key_at(x: f64, y: f64) -> Option<usize> {
    for kd in KEY_DEFS.iter() {
        let (kx, ky, kw, kh) = key_rect(kd);
        if x >= kx && x < kx + kw && y >= ky && y < ky + kh {
            return Some(kd.index);
        }
    }
    None
}

fn draw_key(cr: &CairoContext, kd: &KeyDef, state: &AppState, is_selected: bool) {
    let (x, y, w, h) = key_rect(kd);

    let color = state.key_colors.get(kd.index).copied().unwrap_or_default();
    let r = color.r as f64 / 255.0;
    let g = color.g as f64 / 255.0;
    let b = color.b as f64 / 255.0;

    if r == 0.0 && g == 0.0 && b == 0.0 {
        cr.set_source_rgb(0.22, 0.22, 0.26);
    } else {
        cr.set_source_rgb(r, g, b);
    }

    let radius = 7.0;
    cr.new_sub_path();
    cr.arc(x + w - radius, y + radius, radius, 0.0, std::f64::consts::PI / 2.0);
    cr.arc(x + w - radius, y + h - radius, radius, std::f64::consts::PI / 2.0, std::f64::consts::PI);
    cr.arc(x + radius, y + h - radius, radius, std::f64::consts::PI, 3.0 * std::f64::consts::PI / 2.0);
    cr.arc(x + radius, y + radius, radius, 3.0 * std::f64::consts::PI / 2.0, 2.0 * std::f64::consts::PI);
    cr.close_path();
    cr.fill();

    if is_selected {
        cr.set_source_rgb(0.0, 1.0, 0.6);
        cr.set_line_width(3.0);
    } else {
        cr.set_source_rgb(0.45, 0.45, 0.55);
        cr.set_line_width(1.5);
    }
    cr.stroke();

    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(13.0);

    let (tx, ty) = if kd.label == "Space" {
        (x + w / 2.0 - 14.0, y + h / 2.0 + 5.0)
    } else if kd.label.len() > 2 {
        (x + w / 2.0 - 16.0, y + h / 2.0 + 5.0)
    } else {
        (x + w / 2.0 - 7.0, y + h / 2.0 + 5.0)
    };
    cr.move_to(tx, ty);
    cr.show_text(kd.label).ok();

    if let Some(press) = state.triggers.press_travel.get(kd.index) {
        if *press > 0 {
            cr.set_source_rgb(0.6, 0.85, 1.0);
            cr.set_font_size(8.0);
            let txt = format!("{}", press);
            let te = cr.text_extents(&txt).unwrap_or_else(|_| cairo::TextExtents {
                x_bearing: 0.0, y_bearing: 0.0, width: 0.0, height: 0.0,
                x_advance: 0.0, y_advance: 0.0,
            });
            cr.move_to(x + w / 2.0 - te.width / 2.0, y + h - 9.0);
            cr.show_text(&txt).ok();
        }
    }
}

pub struct KeyboardWidget {
    area: DrawingArea,
    rects: RefCell<Vec<(f64, f64, f64, f64, usize)>>,
    state: Rc<RefCell<AppState>>,
    on_key_click: Option<Rc<dyn Fn(usize)>>,
}

impl KeyboardWidget {
    pub fn new(state: Rc<RefCell<AppState>>) -> Self {
        let area = DrawingArea::new();
        area.set_width_request(1000);
        area.set_height_request(520);
        area.set_hexpand(true);
        area.set_vexpand(true);

        let rects = RefCell::new(Vec::new());
        let rects_clone = rects.clone();
        let state_clone = state.clone();
        area.set_draw_func(move |_, cr, width, height| {
            draw_keyboard(cr, width, height, &rects_clone, &state_clone.borrow())
        });

        Self {
            area,
            rects,
            state,
            on_key_click: None,
        }
    }

    pub fn set_on_key_click<F: Fn(usize) + 'static>(&mut self, f: F) {
        self.on_key_click = Some(Rc::new(f));
    }

    pub fn connect_click(&self) {
        let gesture = GestureClick::new();
        let rects = self.rects.clone();
        let state = self.state.clone();
        let on_click = self.on_key_click.clone();

        gesture.connect_pressed(move |_, _, x, y| {
            let rects = rects.borrow();
            let state = state.borrow();
            if let Some(key_index) = find_key_at(x, y) {
                for (rx, ry, rw, rh, ki) in rects.iter() {
                    if *ki == key_index && x >= *rx && x < rx + rw && y >= *ry && y < ry + rh {
                        drop(state);
                        drop(rects);
                        if let Some(f) = &on_click {
                            f(key_index);
                        }
                        return;
                    }
                }
            }
        });
        self.area.add_controller(gesture);
    }

    pub fn queue_draw(&self) {
        self.area.queue_draw();
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.area
    }

    pub fn upcast_widget(&self) -> &gtk4::Widget {
        self.area.upcast_ref::<gtk4::Widget>()
    }
}

fn draw_keyboard(
    cr: &CairoContext,
    width: f64,
    height: f64,
    rects: &RefCell<Vec<(f64, f64, f64, f64, usize)>>,
    state: &AppState,
) {
    cr.set_source_rgb(0.09, 0.09, 0.11);
    cr.paint();

    let mut new_rects: Vec<(f64, f64, f64, f64, usize)> = Vec::new();

    for kd in KEY_DEFS.iter() {
        let is_selected = state.selected_key == Some(kd.index);
        draw_key(cr, kd, state, is_selected);
        let (x, y, w, h) = key_rect(kd);
        new_rects.push((x, y, w, h, kd.index));
    }

    *rects.borrow_mut() = new_rects;
}
