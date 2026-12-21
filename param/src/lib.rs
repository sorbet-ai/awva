// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A parameter as people see it, in the app's screen and the plugins' editor alike (app/DESIGN.md):
//! its name as a label, its value as text, where its ribbon starts and how far it goes.
//! A crate of its own with no dependencies: a host that shows parameters needs no component host
//! (awva-host, its build) for it.

/// A parameter's kinds, nsc.h's `nsc_param_kind` (awva-host's tests hold them to the ABI's).
pub const NSC_PARAM_CONTINUOUS: i32 = 0;
pub const NSC_PARAM_STEPS: i32 = 1;
pub const NSC_PARAM_TOGGLE: i32 = 2;

/// a parameter's name as it is shown: `_` as a space
pub fn label(name: &str) -> String {
	name.replace('_', " ")
}

/// A value as every host shows it (the app's knobs and rows, the plugins' editor, a DAW's automation
/// through CLAP), by its parameter's kind and range: a toggle "on" or "off"; steps whole; a continuous
/// one to the precision its range needs (a range of 100 or more whole, of 10 one decimal, of 1 two,
/// a smaller one three), and whole from 1000 on. Never a negative zero ("-0.00" is "0.00").
pub fn format_value(v: f64, min: f64, max: f64, kind: i32) -> String {
	match kind {
		NSC_PARAM_TOGGLE => return if v >= 0.5 { "on" } else { "off" }.into(),
		NSC_PARAM_CONTINUOUS => {}
		_ => return format!("{}", v.round() as i64),
	}
	let span = (max - min).abs();
	let decimals = if span >= 100.0 || v.abs() >= 1000.0 {
		0
	} else if span >= 10.0 {
		1
	} else if span >= 1.0 {
		2
	} else {
		3
	};
	let s = format!("{v:.decimals$}");
	match s.strip_prefix('-') {
		Some(zero) if zero.bytes().all(|b| b == b'0' || b == b'.') => zero.to_string(),
		_ => s,
	}
}

/// A value from its text as format_value writes it or a person types it: "on" and "off" for a
/// toggle, else the number at the text's start ("440 Hz" is 440); None for no number.
pub fn parse_value(t: &str, kind: i32) -> Option<f64> {
	let t = t.trim();
	if kind == NSC_PARAM_TOGGLE {
		match t {
			"on" => return Some(1.0),
			"off" => return Some(0.0),
			_ => {}
		}
	}
	(1..=t.len()).rev().filter(|&n| t.is_char_boundary(n)).find_map(|n| t[..n].parse::<f64>().ok().filter(|v| v.is_finite()))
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
	fn values_as_text() {
		let (c, steps, toggle) = (NSC_PARAM_CONTINUOUS, NSC_PARAM_STEPS, NSC_PARAM_TOGGLE);
		for (v, min, max, kind, text) in [
			// a continuous one: the precision its range needs
			(440.4, 20.0, 20000.0, c, "440"),
			(0.5, -12.0, 12.0, c, "0.5"),
			(0.125, 0.0, 1.0, c, "0.12"),
			(0.1234, 0.0, 0.5, c, "0.123"),
			(1.23456, 0.0, 4.0, c, "1.23"),
			(1234.56, 0.0, 50.0, c, "1235"),
			(-1500.4, -2000.0, 0.0, c, "-1500"),
			// never a negative zero
			(-0.001, -1.0, 1.0, c, "0.00"),
			(-0.0, 0.0, 1.0, c, "0.00"),
			(-0.04, -12.0, 12.0, c, "0.0"),
			(-0.4, -100.0, 100.0, c, "0"),
			(-0.05, -12.0, 12.0, c, "-0.1"),
			// steps whole, a toggle on or off
			(2.6, 0.0, 4.0, steps, "3"),
			(-0.4, -2.0, 2.0, steps, "0"),
			(-1.0, -2.0, 2.0, steps, "-1"),
			(1.0, 0.0, 1.0, toggle, "on"),
			(0.0, 0.0, 1.0, toggle, "off"),
		] {
			assert_eq!(format_value(v, min, max, kind), text, "{v} in {min} .. {max}, kind {kind}");
		}
		// read back
		for (t, kind, v) in [
			("on", toggle, Some(1.0)),
			("off", toggle, Some(0.0)),
			(" 440 Hz", c, Some(440.0)),
			("-0.5", c, Some(-0.5)),
			("3", steps, Some(3.0)),
		] {
			assert_eq!(parse_value(t, kind), v, "{t}");
		}
		assert_eq!((parse_value("on", c), parse_value("x", c), parse_value("", toggle)), (None, None, None));
	}

	#[test]
	fn labels_and_ribbons() {
		assert_eq!(label("bow_position"), "bow position");
		assert_eq!((norm(5.0, 0.0, 10.0), norm(20.0, 0.0, 10.0), norm(1.0, 1.0, 1.0)), (0.5, 1.0, 0.0));
		assert_eq!((origin(-1.0, 1.0), origin(0.0, 1.0)), (0.5, 0.0));
		assert_eq!((settle(1.6, 0.0, 4.0, 1), settle(9.0, 0.0, 4.0, 0)), (2.0, 4.0));
	}
}
