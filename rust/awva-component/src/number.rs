// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A JSON number as a preset's reader takes it (awva/preset.h Reader::number): through double, as
//! the nearest float, exact for the writer's digits. One reader for the preset files at run time
//! (preset.rs) and the factory presets at compile time (factory.rs): a constant function.

/// why a number wasn't read
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberError {
	/// not JSON's number syntax
	Syntax,
	/// beyond float's range
	Range,
}

const fn is_digit(c: u8) -> bool {
	c.is_ascii_digit()
}

const fn pow10(e: i32) -> f64 {
	let mut p = 1.0;
	let mut k = 0;
	while k < e {
		p *= 10.0;
		k += 1;
	}
	p
}

/// the number at s[at..] (no white space before it): its value and where it ends
pub const fn read(s: &[u8], at: usize) -> Result<(f32, usize), NumberError> {
	let n = s.len();
	let mut i = at;
	let mut neg = false;
	if i < n && s[i] == b'-' {
		neg = true;
		i += 1;
	}
	if i >= n || !is_digit(s[i]) {
		return Err(NumberError::Syntax);
	}
	// the first 17 significant digits as an integer, the rest as the power of ten
	let mut mant = 0.0f64;
	let mut digits = 0;
	let mut exp10: i32 = 0;
	if s[i] == b'0' {
		i += 1;
	} else {
		while i < n && is_digit(s[i]) {
			if digits < 17 {
				mant = mant * 10.0 + (s[i] - b'0') as f64;
				if mant != 0.0 {
					digits += 1;
				}
			} else {
				exp10 += 1;
			}
			i += 1;
		}
	}
	if i < n && s[i] == b'.' {
		i += 1;
		if i >= n || !is_digit(s[i]) {
			return Err(NumberError::Syntax);
		}
		while i < n && is_digit(s[i]) {
			if digits < 17 {
				mant = mant * 10.0 + (s[i] - b'0') as f64;
				if mant != 0.0 {
					digits += 1;
				}
				exp10 -= 1;
			}
			i += 1;
		}
	}
	if i < n && (s[i] == b'e' || s[i] == b'E') {
		i += 1;
		let mut eneg = false;
		if i < n && (s[i] == b'+' || s[i] == b'-') {
			eneg = s[i] == b'-';
			i += 1;
		}
		if i >= n || !is_digit(s[i]) {
			return Err(NumberError::Syntax);
		}
		let mut e: i32 = 0;
		while i < n && is_digit(s[i]) {
			if e < 1000 {
				e = e * 10 + (s[i] - b'0') as i32;
			}
			i += 1;
		}
		exp10 += if eneg { -e } else { e };
	}
	let mut v = mant;
	// powers of ten up to 1e22 are exact in double; beyond, the value is out of float's range
	if exp10 > 0 {
		v = if exp10 > 40 { 1e300 } else { v * pow10(exp10) };
	} else if exp10 < 0 {
		v = if exp10 < -60 {
			0.0
		} else if exp10 >= -22 {
			v / pow10(-exp10)
		} else {
			v / pow10(22) / pow10(-exp10 - 22)
		};
	}
	// above float's largest up to half its last step rounds to it; from there on it's inf
	if v >= 3.4028235677973366e38 {
		return Err(NumberError::Range);
	}
	if v > 3.4028234663852886e38 {
		v = 3.4028234663852886e38;
	}
	Ok(((if neg { -v } else { v }) as f32, i))
}
