//! Depth-to-axis value mapping logic
//!
//! Converts raw key depth readings (in mm) to joystick axis values.

use crate::config::{AxisCalibration, AxisConfig, AxisId, AxisMappingMode, JoystickConfig};
use crate::joystick::{AXIS_MAX, AXIS_MIN};
use std::collections::HashMap;
use std::time::Instant;

/// 1€ filter (Casiez et al.): a low-pass whose cutoff rises with speed, so slow
/// input is smoothed heavily and fast flicks stay responsive.
#[derive(Clone, Copy)]
pub struct OneEuro {
    min_cutoff: f32,
    beta: f32,
    d_cutoff: f32,
    x_prev: Option<f32>,
    dx_prev: f32,
}

impl OneEuro {
    pub fn new(min_cutoff: f32, beta: f32, d_cutoff: f32) -> Self {
        Self {
            min_cutoff,
            beta,
            d_cutoff,
            x_prev: None,
            dx_prev: 0.0,
        }
    }

    fn alpha(cutoff: f32, dt: f32) -> f32 {
        let tau = 1.0 / (2.0 * std::f32::consts::PI * cutoff.max(0.001));
        1.0 / (1.0 + tau / dt.max(1e-6))
    }

    pub fn filter(&mut self, x: f32, dt: f32) -> f32 {
        let Some(xp) = self.x_prev else {
            self.x_prev = Some(x);
            return x;
        };
        let dx = (x - xp) / dt.max(1e-6);
        let ad = Self::alpha(self.d_cutoff, dt);
        let dx_hat = ad * dx + (1.0 - ad) * self.dx_prev;
        let cutoff = self.min_cutoff + self.beta * dx_hat.abs();
        let a = Self::alpha(cutoff, dt);
        let y = a * x + (1.0 - a) * xp;
        self.x_prev = Some(y);
        self.dx_prev = dx_hat;
        y
    }
}

/// Stores current key depth values and computes axis outputs
pub struct AxisMapper {
    /// Current depth (in mm) for each key index
    key_depths: HashMap<u8, f32>,
    /// Per-key rest baseline: the lowest depth ever seen. Subtracted from the
    /// raw depth so the ~0.06 mm rest and any finger-weight offset do not leak
    /// into the axis as a permanent drift.
    key_rest: HashMap<u8, f32>,
    /// Computed axis values (cached for display)
    axis_values: HashMap<AxisId, i32>,
    /// Opt-in 1€ smoothing per axis.
    filters: HashMap<AxisId, OneEuro>,
    last_tick: Option<Instant>,
    /// Radial deadzone hysteresis: once the stick is out, a slightly smaller
    /// magnitude keeps it out instead of flickering around the edge.
    radial_active: bool,
}

impl AxisMapper {
    /// Create a new mapper
    pub fn new() -> Self {
        Self {
            key_depths: HashMap::new(),
            key_rest: HashMap::new(),
            axis_values: HashMap::new(),
            filters: HashMap::new(),
            last_tick: None,
            radial_active: false,
        }
    }

    /// Update a key's depth value and its rest baseline.
    pub fn update_key_depth(&mut self, key_index: u8, depth_mm: f32) {
        let rest = self.key_rest.entry(key_index).or_insert(0.0);
        if depth_mm < *rest {
            // Snap down immediately: a lower reading is definitely rest.
            *rest = depth_mm;
        } else if depth_mm < 0.12 {
            // Learn the small resting offset slowly. The 0.12mm band is above
            // the measured rest (~0.06) but below any deliberate press, so a
            // real press is never absorbed.
            *rest += (depth_mm - *rest) * 0.005;
        }
        self.key_depths.insert(key_index, depth_mm);
    }

    /// Get current depth for a key, relative to its rest baseline.
    pub fn get_key_depth(&self, key_index: u8) -> f32 {
        let depth = self.key_depths.get(&key_index).copied().unwrap_or(0.0);
        let rest = self.key_rest.get(&key_index).copied().unwrap_or(0.0);
        (depth - rest).max(0.0)
    }

    /// The learned rest baseline for a key (0.0 if never seen).
    pub fn get_key_rest(&self, key_index: u8) -> f32 {
        self.key_rest.get(&key_index).copied().unwrap_or(0.0)
    }

    /// Clear depth for a key (key released / no data)
    pub fn clear_key_depth(&mut self, key_index: u8) {
        self.key_depths.remove(&key_index);
    }

    /// Compute axis values based on current key depths
    ///
    /// Returns a list of (AxisId, value) pairs for all enabled axes.
    pub fn compute_axes(&mut self, config: &JoystickConfig) -> Vec<(AxisId, i32)> {
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.001)
            .clamp(0.0002, 0.05);
        self.last_tick = Some(now);

        // First pass: per-axis values, plus the raw (pre-deadzone) magnitude of
        // every bipolar axis so the pair can share one circular deadzone.
        let mut values: Vec<(AxisId, i32)> = Vec::new();
        let mut cals: HashMap<AxisId, AxisCalibration> = HashMap::new();
        let mut bipolar: Vec<(AxisId, f32)> = Vec::new();
        for axis_config in &config.axes {
            if !axis_config.enabled {
                continue;
            }
            cals.insert(axis_config.id, axis_config.calibration.clone());
            values.push((axis_config.id, self.compute_axis(axis_config)));
            if let AxisMappingMode::TwoKey {
                positive_key,
                negative_key,
            } = &axis_config.mapping
            {
                let raw = normalized_combined(
                    self.get_key_depth(positive_key.index.get()),
                    self.get_key_depth(negative_key.index.get()),
                    &axis_config.calibration,
                );
                bipolar.push((axis_config.id, raw));
            }
        }

        // A per-axis deadzone leaves a square hole; a radial one is circular.
        // Apply it to the first two bipolar axes (normally X and Y).
        if bipolar.len() >= 2 {
            let dz = cals
                .get(&bipolar[0].0)
                .map(|c| (c.deadzone_percent / 100.0).clamp(0.0, 0.99))
                .unwrap_or(0.0);
            let (x, y) = (bipolar[0].1, bipolar[1].1);
            let mag = (x * x + y * y).sqrt();
            // Schmitt: while out, the effective deadzone shrinks.
            let eff = if self.radial_active { dz * 0.8 } else { dz };
            let (nx, ny) = if mag <= eff {
                self.radial_active = false;
                (0.0, 0.0)
            } else {
                self.radial_active = true;
                let scale = ((mag - eff) / (1.0 - eff).max(1e-6)) / mag;
                (x * scale, y * scale)
            };
            for (id, raw) in [(bipolar[0].0, nx), (bipolar[1].0, ny)] {
                if let Some(cal) = cals.get(&id) {
                    let curved = apply_curve(raw, cal.curve_exponent, cal.curve_mix);
                    let iv = (curved * AXIS_MAX as f32).round() as i32;
                    if let Some(slot) = values.iter_mut().find(|(a, _)| *a == id) {
                        slot.1 = iv;
                    }
                }
            }
        }

        let mut results = Vec::new();
        for (id, raw_value) in values {
            let mut value = raw_value as f32;
            if let Some(cal) = cals.get(&id) {
                if cal.smoothing_hz > 0.0 {
                    value = self
                        .filters
                        .entry(id)
                        .or_insert_with(|| OneEuro::new(cal.smoothing_hz, cal.smoothing_beta, 1.0))
                        .filter(value, dt);
                }
            }
            let value = value.round() as i32;
            self.axis_values.insert(id, value);
            results.push((id, value));
        }

        results
    }

    /// Compute a single axis value
    fn compute_axis(&self, config: &AxisConfig) -> i32 {
        match &config.mapping {
            AxisMappingMode::TwoKey {
                positive_key,
                negative_key,
            } => {
                let pos_depth = self.get_key_depth(positive_key.index.get());
                let neg_depth = self.get_key_depth(negative_key.index.get());
                map_two_key(pos_depth, neg_depth, &config.calibration)
            }
            AxisMappingMode::SingleKey { key, invert } => {
                let depth = self.get_key_depth(key.index.get());
                map_single_key(depth, *invert, &config.calibration)
            }
        }
    }

    /// Get cached axis value
    pub fn get_axis_value(&self, axis: AxisId) -> i32 {
        self.axis_values.get(&axis).copied().unwrap_or(0)
    }

    /// Get all current key depths (for display)
    pub fn all_key_depths(&self) -> &HashMap<u8, f32> {
        &self.key_depths
    }
}

impl Default for AxisMapper {
    fn default() -> Self {
        Self::new()
    }
}

/// Map two keys to a bipolar axis value (-32767 to +32767)
///
/// Positive key increases value, negative key decreases it.
/// If both are pressed, they can cancel out.
/// Combined -1.0..1.0 value for a two-key axis, before deadzone or curve.
fn normalized_combined(pos_depth_mm: f32, neg_depth_mm: f32, cal: &AxisCalibration) -> f32 {
    let pos_norm = normalize_depth(pos_depth_mm, cal);
    let neg_norm = normalize_depth(neg_depth_mm, cal);
    (pos_norm - neg_norm).clamp(-1.0, 1.0)
}

fn map_two_key(pos_depth_mm: f32, neg_depth_mm: f32, cal: &AxisCalibration) -> i32 {
    // Combine: positive pushes up, negative pushes down
    let combined = normalized_combined(pos_depth_mm, neg_depth_mm, cal); // -1.0..1.0

    // Apply deadzone (as a fraction of the combined range). Clamp below 1.0:
    // a hand-edited config of 100 used to divide by zero (NaN axis value).
    let deadzone = (cal.deadzone_percent / 100.0).clamp(0.0, 0.99);
    let with_deadzone = if combined.abs() < deadzone {
        0.0
    } else {
        // Scale remaining range to full -1.0 to +1.0
        let sign = combined.signum();
        let magnitude = (combined.abs() - deadzone) / (1.0 - deadzone);
        sign * magnitude
    };

    // Apply response curve
    let curved = apply_curve(with_deadzone, cal.curve_exponent, cal.curve_mix);

    // Scale to axis range
    (curved * AXIS_MAX as f32) as i32
}

/// Map a single key to a unipolar axis value (-32767 to +32767)
///
/// 0mm = -32767 (or +32767 if inverted)
/// max_travel = +32767 (or -32767 if inverted)
fn map_single_key(depth_mm: f32, invert: bool, cal: &AxisCalibration) -> i32 {
    // Normalize to 0.0-1.0
    let norm = normalize_depth(depth_mm, cal);

    // Apply deadzone (clamped: see map_two_key)
    let deadzone = (cal.deadzone_percent / 100.0).clamp(0.0, 0.99);
    let with_deadzone = if norm < deadzone {
        0.0
    } else {
        (norm - deadzone) / (1.0 - deadzone)
    };

    // Apply response curve
    let curved = apply_curve(with_deadzone, cal.curve_exponent, cal.curve_mix);

    // Convert to full axis range (-32767 to +32767)
    // 0.0 -> -32767, 1.0 -> +32767
    let scaled = AXIS_MIN as f32 + curved * (AXIS_MAX - AXIS_MIN) as f32;

    if invert {
        -scaled as i32
    } else {
        scaled as i32
    }
}

/// Normalize depth to 0.0-1.0 based on calibration
fn normalize_depth(depth_mm: f32, cal: &AxisCalibration) -> f32 {
    let range = cal.max_travel_mm - cal.min_travel_mm;
    if range <= 0.0 {
        return 0.0;
    }
    ((depth_mm - cal.min_travel_mm) / range).clamp(0.0, 1.0)
}

/// Apply response curve.
///
/// `mix = 0` is the pure exponent curve (exponent > 1 makes the center less
/// sensitive). `mix = 1` is a smoothstep S-curve, which softens both ends and
/// avoids the abrupt slope change an exponent has near 0 and 1.
fn apply_curve(value: f32, exponent: f32, mix: f32) -> f32 {
    let sign = value.signum();
    let x = value.abs().clamp(0.0, 1.0);
    let exp = x.powf(exponent);
    if mix <= 0.0 {
        return sign * exp;
    }
    let s = x * x * (3.0 - 2.0 * x);
    let m = (exp * (1.0 - mix) + s * mix).clamp(0.0, 1.0);
    sign * m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_cal() -> AxisCalibration {
        AxisCalibration {
            min_travel_mm: 0.0,
            max_travel_mm: 4.0,
            deadzone_percent: 0.0,
            curve_exponent: 1.0,
            curve_mix: 0.0,
            smoothing_hz: 0.0,
            smoothing_beta: 0.0,
        }
    }

    #[test]
    fn radial_deadzone_is_circular_and_hysteretic() {
        use monsgeek_transport::protocol::{KeyRef, Layer, MatrixPos};

        let cal = AxisCalibration {
            deadzone_percent: 10.0,
            max_travel_mm: 3.4,
            ..default_cal()
        };
        let axis = |id, pos, neg| AxisConfig {
            id,
            enabled: true,
            mapping: AxisMappingMode::TwoKey {
                positive_key: KeyRef::new(MatrixPos::new(pos), Layer::Base),
                negative_key: KeyRef::new(MatrixPos::new(neg), Layer::Base),
            },
            calibration: cal.clone(),
        };
        let cfg = JoystickConfig {
            device_name: "test".into(),
            axes: vec![axis(AxisId::X, 21, 9), axis(AxisId::Y, 14, 15)],
        };
        let depth = |pct: f32| pct * 3.4; // default max travel
        let read = |m: &mut AxisMapper| {
            let out = m.compute_axes(&cfg);
            let x = out.iter().find(|(a, _)| *a == AxisId::X).unwrap().1;
            let y = out.iter().find(|(a, _)| *a == AxisId::Y).unwrap().1;
            (x, y)
        };

        // 8% on each axis is 11.3% radially: a per-axis 10% deadzone would zero
        // both, a circular one keeps both.
        let mut m = AxisMapper::new();
        m.update_key_depth(21, depth(0.08));
        m.update_key_depth(14, depth(0.08));
        let (x, y) = read(&mut m);
        assert!(x != 0 && y != 0, "radial deadzone should accept the diagonal");

        // 6% each = 8.5% radial, inside the deadzone but inside the hysteresis
        // band (80% of it), so the stick must stay active.
        m.update_key_depth(21, depth(0.06));
        m.update_key_depth(14, depth(0.06));
        let (x, y) = read(&mut m);
        assert!(x != 0 && y != 0, "hysteresis should keep the stick active");

        // 5% each = 7.1% radial: below the hysteresis band, so it recenters.
        m.update_key_depth(21, depth(0.05));
        m.update_key_depth(14, depth(0.05));
        let (x, y) = read(&mut m);
        assert_eq!((x, y), (0, 0), "below the band the stick must center");

        // A fresh mapper has no hysteresis: 6% each is zero from the start.
        let mut fresh = AxisMapper::new();
        fresh.update_key_depth(21, depth(0.06));
        fresh.update_key_depth(14, depth(0.06));
        assert_eq!(read(&mut fresh), (0, 0));
    }

    #[test]
    fn one_euro_converges_and_stays_monotonic() {
        let mut f = OneEuro::new(10.0, 0.0, 1.0);
        let mut y = 0.0;
        for _ in 0..500 {
            y = f.filter(0.7, 0.001);
        }
        assert!((y - 0.7).abs() < 0.01);

        let mut f2 = OneEuro::new(10.0, 0.0, 1.0);
        let mut prev = f2.filter(0.0, 0.001);
        for _ in 0..500 {
            let v = f2.filter(1.0, 0.001);
            assert!(v >= prev - 1e-6);
            prev = v;
        }
        assert!(prev > 0.9);
    }

    #[test]
    fn s_curve_is_smooth_and_keeps_sign() {
        // smoothstep at the midpoint is still 0.5, but the ends are softer.
        assert!((apply_curve(0.5, 1.0, 1.0) - 0.5).abs() < 1e-6);
        assert!(apply_curve(0.25, 1.0, 1.0) < 0.25);
        assert!(apply_curve(0.75, 1.0, 1.0) > 0.75);
        assert!(apply_curve(-0.25, 1.0, 1.0) < 0.0);
        // Monotonic over the range.
        let mut prev = -1.0;
        for i in 0..=100 {
            let v = apply_curve(i as f32 / 100.0, 1.0, 1.0);
            assert!(v >= prev);
            prev = v;
        }
    }

    #[test]
    fn rest_baseline_learns_small_offset_without_eating_presses() {
        let mut m = AxisMapper::new();
        // Rest at 0.06mm: the baseline learns it and the output is zero.
        for _ in 0..2000 {
            m.update_key_depth(9, 0.06);
        }
        assert!((m.get_key_rest(9) - 0.06).abs() < 0.005);
        assert!(m.get_key_depth(9) < 0.01);
        // A press is measured from rest and must not raise the baseline.
        m.update_key_depth(9, 0.56);
        assert!((m.get_key_depth(9) - 0.50).abs() < 0.01);
        assert!(m.get_key_rest(9) < 0.08);
        // A lower reading is definitely rest and snaps immediately.
        m.update_key_depth(9, 0.02);
        assert!((m.get_key_rest(9) - 0.02).abs() < 1e-6);
    }

    #[test]
    fn test_two_key_neutral() {
        let cal = default_cal();
        // Both keys released
        assert_eq!(map_two_key(0.0, 0.0, &cal), 0);
    }

    #[test]
    fn test_two_key_positive_full() {
        let cal = default_cal();
        // Positive key fully pressed
        let val = map_two_key(4.0, 0.0, &cal);
        assert_eq!(val, AXIS_MAX);
    }

    #[test]
    fn test_two_key_negative_full() {
        let cal = default_cal();
        // Negative key fully pressed
        let val = map_two_key(0.0, 4.0, &cal);
        assert_eq!(val, AXIS_MIN);
    }

    #[test]
    fn test_two_key_both_pressed() {
        let cal = default_cal();
        // Both keys pressed equally -> cancel out
        let val = map_two_key(2.0, 2.0, &cal);
        assert_eq!(val, 0);
    }

    #[test]
    fn test_two_key_deadzone() {
        let mut cal = default_cal();
        cal.deadzone_percent = 10.0;

        // Small press should be absorbed by deadzone
        let val = map_two_key(0.2, 0.0, &cal); // 5% travel
        assert_eq!(val, 0);
    }

    #[test]
    fn test_single_key_neutral() {
        let cal = default_cal();
        let val = map_single_key(0.0, false, &cal);
        assert_eq!(val, AXIS_MIN);
    }

    #[test]
    fn test_single_key_full() {
        let cal = default_cal();
        let val = map_single_key(4.0, false, &cal);
        assert_eq!(val, AXIS_MAX);
    }

    #[test]
    fn test_single_key_inverted() {
        let cal = default_cal();
        let val = map_single_key(4.0, true, &cal);
        assert_eq!(val, AXIS_MIN);
    }
}
