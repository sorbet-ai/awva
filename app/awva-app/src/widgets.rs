// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The few painted controls the UI is made of (DESIGN.md, "Components"): the knob, the level with its
// meter, a parameter's ribbon, and the figures they show. The screen (screen/) wires them to the
// pointer and the keys.
use std::f32::consts::PI;

use gpui::{Bounds, Hsla, Pixels};

use crate::icons::Pen;
use crate::theme::{KNOB_STROKE, METER_STROKE, SLIDER_STROKE, c};

/// a parameter's name as the UI shows it: `_` as a space
pub fn param_label(name: &str) -> String {
	name.replace('_', " ")
}

/// a value as a knob or a row shows it: whole steps, else to the precision its range needs
pub fn format_value(v: f64, min: f64, max: f64, kind: i32) -> String {
	if kind != 0 {
		return format!("{}", v.round() as i64);
	}
	let span = (max - min).abs();
	if span >= 100.0 {
		format!("{v:.0}")
	} else if span >= 10.0 {
		format!("{v:.1}")
	} else {
		format!("{v:.2}")
	}
}

/// 0 .. 1 along a parameter's range
pub fn norm(v: f64, min: f64, max: f64) -> f64 {
	let span = max - min;
	if span == 0.0 { 0.0 } else { ((v - min) / span).clamp(0.0, 1.0) }
}

/// where a value's ribbon starts: the minimum, or zero for a range that crosses it
pub fn origin(min: f64, max: f64) -> f64 {
	if min < 0.0 && max > 0.0 { norm(0.0, min, max) } else { 0.0 }
}

/// a value set: clamped to its range, whole for steps and toggles
pub fn settle(v: f64, min: f64, max: f64, kind: i32) -> f64 {
	let v = v.clamp(min.min(max), max.max(min));
	if kind != 0 { v.round() } else { v }
}

// --- the knob ------------------------------------------------------------------------------------

/// A value as a ribbon arc: a 270° track, the value from the minimum (or from zero), a short
/// pointer at the value. `size` square.
pub fn paint_knob(pen: &mut Pen, size: f32, v: f32, from: f32, track: u32, arc: u32, dot: u32) {
	const START: f32 = PI * 0.75;
	const SWEEP: f32 = PI * 1.5;
	let inset = KNOB_STROKE / 2.0 + 1.0;
	let (cx, cy, r) = (size / 2.0, size / 2.0, size / 2.0 - inset);
	pen.color = c(track);
	pen.arc(cx, cy, r, START, SWEEP, KNOB_STROKE);
	let (a, b) = (from.min(v), from.max(v));
	if b - a > 0.001 {
		pen.color = c(arc);
		pen.arc(cx, cy, r, START + SWEEP * a, SWEEP * (b - a), KNOB_STROKE);
	}
	// the pointer: a short ribbon end at the value
	let ang = START + SWEEP * v;
	let rad = r - KNOB_STROKE - 3.0;
	let (dx, dy) = (ang.cos(), ang.sin());
	pen.color = c(dot);
	pen.line(&[(cx + dx * (rad - 7.0), cy + dy * (rad - 7.0)), (cx + dx * rad, cy + dy * rad)], 2.5);
}

// --- a parameter's ribbon (a row of "Every parameter") ---------------------------------------------

/// a 4 px ribbon across the width, its value from `from`
pub fn paint_ribbon(pen: &mut Pen, b: Bounds<Pixels>, v: f32, from: f32, track: u32, fill: u32) {
	let w = f32::from(b.size.width);
	let y = f32::from(b.size.height) / 2.0;
	pen.color = c(track);
	pen.line(&[(2.0, y), (w - 2.0, y)], SLIDER_STROKE);
	let (a, z) = (from.min(v), from.max(v));
	pen.color = c(fill);
	pen.line(&[(2.0 + (w - 4.0) * a, y), (2.0 + (w - 4.0) * z, y)], SLIDER_STROKE);
}

/// x in a ribbon (its bounds) as 0 .. 1
pub fn ribbon_at(b: Bounds<Pixels>, x: Pixels) -> f64 {
	let w = f32::from(b.size.width);
	if w <= 0.0 { 0.0 } else { (f32::from(x - b.origin.x) / w).clamp(0.0, 1.0) as f64 }
}

// --- the level: a fader with its meter --------------------------------------------------------------

pub const LEVEL_MIN_DB: f64 = -60.0;
pub const LEVEL_MAX_DB: f64 = 6.0;
pub const LEVEL_WIDTH: f32 = 112.0;
pub const LEVEL_DEFAULT_DB: f64 = -18.0;

/// a level, dB, as 0 .. 1 along the fader
pub fn level_pos(db: f64) -> f64 {
	((db - LEVEL_MIN_DB) / (LEVEL_MAX_DB - LEVEL_MIN_DB)).clamp(0.0, 1.0)
}

fn peak_pos(peak: f32) -> f32 {
	if peak <= 0.0 { 0.0 } else { level_pos(20.0 * peak.log10() as f64) as f32 }
}

/// x in the fader (its bounds) as a level, whole dB
pub fn level_at(b: Bounds<Pixels>, x: Pixels) -> f64 {
	(LEVEL_MIN_DB + ribbon_at(b, x) * (LEVEL_MAX_DB - LEVEL_MIN_DB)).round()
}

pub struct LevelColors {
	pub track: u32,
	pub fill: u32,
	pub meter: u32,
	pub knob: u32,
}

/// The master level: a 4 px ribbon with a round handle, and under it the meter, two 2 px lines (L, R)
pub fn paint_level(pen: &mut Pen, b: Bounds<Pixels>, db: f64, peak_l: f32, peak_r: f32, k: &LevelColors) {
	let w = f32::from(b.size.width);
	let level = level_pos(db) as f32;
	let y = 8.0;
	pen.color = c(k.track);
	pen.line(&[(2.0, y), (w - 2.0, y)], SLIDER_STROKE);
	pen.color = c(k.fill);
	pen.line(&[(2.0, y), (2.0 + (w - 4.0) * level, y)], SLIDER_STROKE);
	pen.color = c(k.knob);
	pen.disc(2.0 + (w - 4.0) * level, y, 5.0);
	for (i, peak) in [peak_l, peak_r].into_iter().enumerate() {
		let yy = 17.0 + i as f32 * 4.0;
		let v = peak_pos(peak);
		pen.color = c(k.track);
		pen.line(&[(2.0, yy), (w - 2.0, yy)], METER_STROKE);
		if v > 0.0 {
			pen.color = c(k.meter);
			pen.line(&[(2.0, yy), (2.0 + (w - 4.0) * v, yy)], METER_STROKE);
		}
	}
}

/// the level's figure
pub fn level_text(db: f64) -> String {
	if db <= LEVEL_MIN_DB { "off".into() } else { format!("{db:.0} dB") }
}

/// a colour, for painting
pub fn hsla(argb: u32) -> Hsla {
	c(argb)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn values_as_shown() {
		assert_eq!(format_value(0.954, 0.0, 1.0, 0), "0.95");
		assert_eq!(format_value(34.04, 0.0, 50.0, 0), "34.0");
		assert_eq!(format_value(440.4, 0.0, 1000.0, 0), "440");
		assert_eq!(format_value(2.6, 0.0, 8.0, 1), "3");
		assert_eq!(param_label("force_hi"), "force hi");
		assert_eq!(level_text(-18.0), "-18 dB");
		assert_eq!(level_text(-60.0), "off");
		assert_eq!(settle(2.4, 0.0, 8.0, 1), 2.0);
		assert_eq!(origin(-1.0, 1.0), 0.5);
		assert_eq!(origin(0.0, 1.0), 0.0);
	}
}
