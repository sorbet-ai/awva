// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A parameter as people see it, in the app's screen and the plugins' editor alike (app/DESIGN.md):
//! its name as a label, its value as text, where its ribbon starts and how far it goes.
use awva_component::abi::NSC_PARAM_CONTINUOUS;

/// a parameter's name as it is shown: `_` as a space
pub fn label(name: &str) -> String {
	name.replace('_', " ")
}

/// a value as a knob or a row shows it: whole steps, else to the precision its range needs
pub fn format_value(v: f64, min: f64, max: f64, kind: i32) -> String {
	if kind != NSC_PARAM_CONTINUOUS {
		return format!("{}", v.round() as i64);
	}
	let span = (max - min).abs();
	let decimals = if span >= 100.0 {
		0
	} else if span >= 10.0 {
		1
	} else {
		2
	};
	format!("{v:.decimals$}")
}

/// 0 .. 1 along a parameter's range
pub fn norm(v: f64, min: f64, max: f64) -> f64 {
	let span = max - min;
	if span <= 0.0 { 0.0 } else { ((v - min) / span).clamp(0.0, 1.0) }
}

/// where a value's ribbon starts: the minimum, or zero for a range that crosses it
pub fn origin(min: f64, max: f64) -> f64 {
	if min < 0.0 && max > 0.0 { norm(0.0, min, max) } else { 0.0 }
}

/// a value set: clamped to its range, whole for steps and toggles
pub fn settle(v: f64, min: f64, max: f64, kind: i32) -> f64 {
	let v = v.clamp(min.min(max), max.max(min));
	if kind != NSC_PARAM_CONTINUOUS { v.round() } else { v }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn values_as_text_and_ribbons() {
		assert_eq!(format_value(440.4, 20.0, 20000.0, 0), "440");
		assert_eq!(format_value(0.5, -12.0, 12.0, 0), "0.5");
		assert_eq!(format_value(0.125, 0.0, 1.0, 0), "0.12");
		assert_eq!(format_value(2.6, 0.0, 4.0, 1), "3");
		assert_eq!(label("bow_position"), "bow position");
		assert_eq!((norm(5.0, 0.0, 10.0), norm(20.0, 0.0, 10.0), norm(1.0, 1.0, 1.0)), (0.5, 1.0, 0.0));
		assert_eq!((origin(-1.0, 1.0), origin(0.0, 1.0)), (0.5, 0.0));
		assert_eq!((settle(1.6, 0.0, 4.0, 1), settle(9.0, 0.0, 4.0, 0)), (2.0, 4.0));
	}
}
