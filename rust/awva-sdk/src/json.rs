// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Text as the programs write it (a render's manifest, a component's, the docs): JSON strings, and
//! numbers as printf's %g, so a file reads the same as one the C++ tools wrote.

/// printf's %.<p>g: p significant digits, trailing zeros dropped
pub fn g(x: f64, p: usize) -> String {
	if !x.is_finite() {
		return format!("{x}");
	}
	if x == 0.0 {
		return "0".into();
	}
	let e = format!("{:.*e}", p - 1, x);
	let (m, ex) = e.split_once('e').expect("an exponent");
	let ex: i32 = ex.parse().expect("an exponent");
	let trim = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
	if ex < -4 || ex >= p as i32 {
		format!("{}e{}{:02}", trim(m.to_string()), if ex < 0 { '-' } else { '+' }, ex.abs())
	} else {
		trim(format!("{:.*}", (p as i32 - 1 - ex).max(0) as usize, x))
	}
}

/// a JSON string
pub fn string(s: &str) -> String {
	let mut o = String::from("\"");
	for ch in s.chars() {
		match ch {
			'"' | '\\' => {
				o.push('\\');
				o.push(ch);
			}
			c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
			c => o.push(c),
		}
	}
	o + "\""
}

/// a JSON number (%.9g), null when not finite
pub fn number(v: f64) -> String {
	if v.is_finite() { g(v, 9) } else { "null".into() }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn numbers_as_printf_g() {
		assert_eq!(g(1234.5, 6), "1234.5");
		assert_eq!(g(0.000123456789, 6), "0.000123457");
		assert_eq!(g(1.5e-5, 6), "1.5e-05");
		assert_eq!(g(123456789.0, 6), "1.23457e+08");
		assert_eq!(g(100.0, 6), "100");
		assert_eq!(g(40.5, 9), "40.5");
		assert_eq!(g(1e-5, 3), "1e-05");
		assert_eq!(g(-20.0, 6), "-20");
		assert_eq!(number(f64::NAN), "null");
	}

	#[test]
	fn strings_escaped() {
		assert_eq!(string("a\"b\\c\n"), "\"a\\\"b\\\\c\\u000a\"");
	}
}
