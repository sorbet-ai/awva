// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// JSON: reading is serde_json's (the options, the settings, manifests, presets' titles and heroes);
// writing the settings file is ours, so its bytes stay as they were (the strings escaped as below,
// numbers as printf's "%.9g").
use serde_json::Value;

/// a string as JSON: the quote, the backslash, \n \r \t escaped, other control characters as \u00xx
pub fn jstr(s: &str) -> String {
	let mut o = String::with_capacity(s.len() + 2);
	o.push('"');
	for c in s.chars() {
		match c {
			'"' => o.push_str("\\\""),
			'\\' => o.push_str("\\\\"),
			'\n' => o.push_str("\\n"),
			'\r' => o.push_str("\\r"),
			'\t' => o.push_str("\\t"),
			c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
			c => o.push(c),
		}
	}
	o.push('"');
	o
}

/// a number as printf's "%.9g" (9 significant digits, the shorter of fixed and exponent, trailing
/// zeros dropped); not finite: "null"
pub fn jnum(v: f64) -> String {
	if !v.is_finite() {
		return "null".into();
	}
	if v == 0.0 {
		return if v.is_sign_negative() { "-0".into() } else { "0".into() };
	}
	const P: i32 = 9;
	// the exponent after rounding to P digits
	let e = format!("{:.*e}", (P - 1) as usize, v);
	let (mant, exp) = e.split_once('e').expect("an exponent");
	let x: i32 = exp.parse().expect("the exponent");
	if !(-4..P).contains(&x) {
		let m = trim_zeros(mant);
		let sign = if x < 0 { '-' } else { '+' };
		format!("{m}e{sign}{:02}", x.abs())
	} else {
		let decimals = (P - 1 - x).max(0) as usize;
		trim_zeros(&format!("{v:.decimals$}"))
	}
}

fn trim_zeros(s: &str) -> String {
	if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
}

/// a JSON object's string member, else def
pub fn str_of(v: &Value, k: &str, def: &str) -> String {
	v.get(k).and_then(Value::as_str).unwrap_or(def).to_string()
}
/// a JSON object's bool member, else def
pub fn flag_of(v: &Value, k: &str, def: bool) -> bool {
	v.get(k).and_then(Value::as_bool).unwrap_or(def)
}
/// a JSON object's number member, else def
pub fn num_of(v: &Value, k: &str, def: f64) -> f64 {
	v.get(k).and_then(Value::as_f64).unwrap_or(def)
}
/// text as JSON, None when it isn't
pub fn parse(text: &str) -> Option<Value> {
	serde_json::from_str(text).ok()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn numbers_as_printf_g9() {
		for (v, s) in [
			(0.0, "0"),
			(-18.0, "-18"),
			(0.1f32 as f64, "0.100000001"),
			(1.0, "1"),
			(123456789.0, "123456789"),
			(1234567890.0, "1.23456789e+09"),
			(0.0001, "0.0001"),
			(0.00001, "1e-05"),
			(-60.0, "-60"),
			(2.5e-7, "2.5e-07"),
			(20000.0, "20000"),
			(0.6666666666, "0.666666667"),
			(9.9999999999, "10"),
			(f64::NAN, "null"),
		] {
			assert_eq!(jnum(v), s, "{v}");
		}
	}

	#[test]
	fn strings_escaped() {
		assert_eq!(jstr("a\"b\\c\nd\u{1}é"), "\"a\\\"b\\\\c\\nd\\u0001é\"");
	}
}
