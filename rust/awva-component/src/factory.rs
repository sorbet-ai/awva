// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The factory presets, read from their files at compile time (awva/preset.h factory): an engine's
//! presets are presets/<engine>/NN-<name>.preset.json, the files themselves, compiled in as text
//! (src/presets.rs, written by tools/presets_inc.cmake) and read here in a constant evaluation into
//! every parameter's value, in the engine's order. A file that isn't a preset, lacks a parameter,
//! has one the engine doesn't, or a value out of its range doesn't compile. The numbers are read as
//! preset.h reads them (through double), so a value is the C++ engine's, bit for bit.
use awva_dsp::{ParamDesc, ParamKind};
use core::ffi::CStr;

/// the longest preset name, its NUL included (preset.h NAME)
const NAME: usize = 24;

/// a constant reader of one file's bytes
struct Reader<'a> {
	s: &'a [u8],
	at: usize,
}

const fn is_digit(c: u8) -> bool {
	c >= b'0' && c <= b'9'
}

impl<'a> Reader<'a> {
	const fn ws(&mut self) {
		while self.at < self.s.len() && matches!(self.s[self.at], b' ' | b'\t' | b'\n' | b'\r') {
			self.at += 1;
		}
	}
	const fn peek(&mut self) -> u8 {
		self.ws();
		if self.at < self.s.len() { self.s[self.at] } else { 0 }
	}
	const fn eat(&mut self, c: u8) {
		if self.peek() != c {
			panic!("a factory preset file isn't JSON");
		}
		self.at += 1;
	}
	/// a string without escapes: its bytes' range
	const fn string(&mut self) -> (usize, usize) {
		self.eat(b'"');
		let start = self.at;
		while self.at < self.s.len() && self.s[self.at] != b'"' {
			if self.s[self.at] == b'\\' {
				panic!("a factory preset's name or key with an escape");
			}
			self.at += 1;
		}
		let end = self.at;
		self.eat(b'"');
		(start, end)
	}
	const fn is(&self, (a, b): (usize, usize), t: &[u8]) -> bool {
		if b - a != t.len() {
			return false;
		}
		let mut i = 0;
		while i < t.len() {
			if self.s[a + i] != t[i] {
				return false;
			}
			i += 1;
		}
		true
	}
	const fn literal(&mut self, w: &[u8]) {
		self.ws();
		let mut i = 0;
		while i < w.len() {
			if self.at >= self.s.len() || self.s[self.at] != w[i] {
				panic!("a factory preset file isn't JSON");
			}
			self.at += 1;
			i += 1;
		}
	}
	/// a number as preset.h's Reader::number reads it: through double, as the nearest float
	const fn number(&mut self) -> f32 {
		self.ws();
		let s = self.s;
		let n = s.len();
		let mut i = self.at;
		let mut neg = false;
		if i < n && s[i] == b'-' {
			neg = true;
			i += 1;
		}
		if i >= n || !is_digit(s[i]) {
			panic!("a factory preset's value isn't a number");
		}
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
				panic!("a factory preset's value isn't a number");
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
				panic!("a factory preset's value isn't a number");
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
		self.at = i;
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
		if v >= 3.4028235677973366e38 {
			panic!("a factory preset's value is out of float's range");
		}
		if v > 3.4028234663852886e38 {
			v = 3.4028234663852886e38;
		}
		(if neg { -v } else { v }) as f32
	}
	/// any value, skipped
	const fn skip(&mut self) {
		match self.peek() {
			b'"' => {
				self.string();
			}
			b'{' => {
				self.at += 1;
				if self.peek() == b'}' {
					self.at += 1;
					return;
				}
				loop {
					self.string();
					self.eat(b':');
					self.skip();
					if self.peek() == b',' {
						self.at += 1;
					} else {
						break;
					}
				}
				self.eat(b'}');
			}
			b'[' => {
				self.at += 1;
				if self.peek() == b']' {
					self.at += 1;
					return;
				}
				loop {
					self.skip();
					if self.peek() == b',' {
						self.at += 1;
					} else {
						break;
					}
				}
				self.eat(b']');
			}
			b't' => self.literal(b"true"),
			b'f' => self.literal(b"false"),
			b'n' => self.literal(b"null"),
			_ => {
				self.number();
			}
		}
	}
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

/// a value as a write leaves it (params.h write_param, preset.h write_rule)
const fn write_rule(d: &ParamDesc, value: f32) -> f32 {
	let mut v = if value < d.min {
		d.min
	} else if value > d.max {
		d.max
	} else {
		value
	};
	if !matches!(d.kind, ParamKind::Continuous) {
		v = (v + if v >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
	}
	v
}

const fn same(a: &[u8], b: &[u8]) -> bool {
	if a.len() != b.len() {
		return false;
	}
	let mut i = 0;
	while i < a.len() {
		if a[i] != b[i] {
			return false;
		}
		i += 1;
	}
	true
}

/// The factory preset file `json` of an engine with the parameters `params` (N of them): every
/// parameter named once, each value as a write leaves it, its title `name`.
pub const fn factory<const N: usize>(json: &str, name: &CStr, params: &[ParamDesc]) -> [f32; N] {
	if params.len() != N {
		panic!("factory::<N>: N is the engine's parameter count");
	}
	let mut r = Reader { s: json.as_bytes(), at: 0 };
	let mut values = [0.0f32; N];
	let mut seen = [false; N];
	let (mut format, mut title, mut num) = (false, false, 0);
	r.eat(b'{');
	loop {
		let key = r.string();
		r.eat(b':');
		if r.is(key, b"format") {
			let f = r.string();
			format = r.is(f, b"awva-preset/1");
		} else if r.is(key, b"title") {
			let t = r.string();
			let n = name.to_bytes();
			if n.len() >= NAME {
				panic!("a factory preset's title longer than a name");
			}
			if !r.is(t, n) {
				panic!("a factory preset's title isn't its name (presets.rs: tools/presets_inc.cmake)");
			}
			title = true;
		} else if r.is(key, b"params") {
			r.eat(b'{');
			if r.peek() != b'}' {
				loop {
					let k = r.string();
					r.eat(b':');
					let c = r.peek();
					let v = if c == b't' {
						r.literal(b"true");
						1.0
					} else if c == b'f' {
						r.literal(b"false");
						0.0
					} else {
						r.number()
					};
					let mut i = 0;
					while i < N && !same(params[i].name.to_bytes(), r.s.split_at(k.1).0.split_at(k.0).1) {
						i += 1;
					}
					if i == N {
						panic!("a factory preset with a parameter the engine doesn't have");
					}
					if seen[i] {
						panic!("a factory preset that names a parameter twice");
					}
					if write_rule(&params[i], v).to_bits() != v.to_bits() {
						panic!("a factory preset's value out of its range");
					}
					seen[i] = true;
					values[i] = v;
					num += 1;
					if r.peek() == b',' {
						r.at += 1;
					} else {
						break;
					}
				}
			}
			r.eat(b'}');
		} else {
			r.skip();
		}
		if r.peek() == b',' {
			r.at += 1;
		} else {
			break;
		}
	}
	r.eat(b'}');
	if r.peek() != 0 {
		panic!("a factory preset file with more after its object");
	}
	if !format {
		panic!("a factory preset file without its format");
	}
	if !title {
		panic!("a factory preset file without its title");
	}
	if num != N {
		panic!("a factory preset that doesn't name every parameter");
	}
	values
}

/// every factory preset of an engine: files[i] with the title names[i]
pub const fn factories<const N: usize, const P: usize>(files: &[&str; P], names: &[&CStr; P], params: &[ParamDesc]) -> [[f32; N]; P] {
	let mut r = [[0.0f32; N]; P];
	let mut i = 0;
	while i < P {
		r[i] = factory::<N>(files[i], names[i], params);
		i += 1;
	}
	r
}

/// the parameters with their values after init (ParamDesc::def): a preset's
pub const fn with_defaults<const N: usize>(params: [ParamDesc; N], values: &[f32; N]) -> [ParamDesc; N] {
	let mut r = params;
	let mut i = 0;
	while i < N {
		r[i].def = values[i];
		i += 1;
	}
	r
}
