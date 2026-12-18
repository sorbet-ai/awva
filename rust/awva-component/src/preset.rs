// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A sound preset as one flat JSON file (awva/preset.h): the engine (id, version, the hash of its
//! parameter schema), a title and description, the hero parameters, the parameters by name, the
//! modes.
//!
//! ```text
//! {
//!   "format": "awva-preset/1",
//!   "engine": {"id": "accordion", "version": "1.2.0", "params_hash": "7f3a9c21"},
//!   "title": "Musette",
//!   "heroes": ["detune", "reeds", "bellows"],
//!   "params": {"detune": 0.35, "reeds": 3, "bellows": 0.8},
//!   "modes": {"mono": false}
//! }
//! ```
//!
//! One format everywhere, and this is preset.h's reader and writer, the same bytes and values: no
//! heap, fixed capacities (a parse that doesn't fit fails). The writer prints a float with the
//! fewest digits that read back as the same float. The reader takes JSON's syntax, flat: unknown
//! keys are skipped (any value, nested too); strings may have the escapes \" \\ \/ \b \f \n \r \t,
//! and \uXXXX from 1 to 0x7f (others, \u0000 too, read as '?'). (preset.h's compile-time reading of
//! the factory presets is not here: no Rust engine has factory presets yet.)
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use crate::dsp::{ParamDesc, ParamKind};
use core::ffi::CStr;

pub const FORMAT: &[u8] = b"awva-preset/1";
pub const MAX_PARAMS: usize = 96;
pub const MAX_TAGS: usize = 8;
pub const MAX_HEROES: usize = 8;
pub const MAX_MODES: usize = 4;
pub const NAME: usize = 24;
pub const ID: usize = 32;
pub const VERSION: usize = 48;
pub const TITLE: usize = 64;
pub const TEXT: usize = 256;

/// the bytes of t up to its first NUL (a C string's)
fn c_bytes(t: &[u8]) -> &[u8] {
	match t.iter().position(|&c| c == 0) {
		Some(n) => &t[..n],
		None => t,
	}
}

/// a fixed-capacity string, NUL-terminated
#[derive(Clone, Copy)]
pub struct Str<const N: usize> {
	s: [u8; N],
	n: usize,
}

impl<const N: usize> Str<N> {
	pub const EMPTY: Self = Str { s: [0; N], n: 0 };
	pub fn as_bytes(&self) -> &[u8] {
		&self.s[..self.n]
	}
	/// with its NUL (for the C ABI)
	pub fn as_ptr(&self) -> *const core::ffi::c_char {
		self.s.as_ptr() as *const core::ffi::c_char
	}
	pub fn len(&self) -> usize {
		self.n
	}
	pub fn is_empty(&self) -> bool {
		self.n == 0
	}
	pub fn push(&mut self, c: u8) -> bool {
		if self.n + 1 >= N {
			return false;
		}
		self.s[self.n] = c;
		self.n += 1;
		self.s[self.n] = 0;
		true
	}
	/// t (up to its first NUL); false if it didn't fit (what fitted is kept)
	pub fn set(&mut self, t: &[u8]) -> bool {
		self.n = 0;
		self.s[0] = 0;
		for &c in c_bytes(t) {
			if !self.push(c) {
				return false;
			}
		}
		true
	}
	/// the same text as t (up to its first NUL)
	pub fn is(&self, t: &[u8]) -> bool {
		self.as_bytes() == c_bytes(t)
	}
}

#[derive(Clone, Copy)]
pub struct Param {
	pub name: Str<NAME>,
	pub value: f32,
}
#[derive(Clone, Copy)]
pub struct Mode {
	pub name: Str<NAME>,
	pub on: bool,
}

pub struct Preset {
	pub engine: Str<ID>,
	pub version: Str<VERSION>,
	pub params_hash: u32,
	pub has_hash: bool,
	pub title: Str<TITLE>,
	pub author: Str<TITLE>,
	pub description: Str<TEXT>,
	pub tags: [Str<NAME>; MAX_TAGS],
	pub num_tags: usize,
	pub heroes: [Str<NAME>; MAX_HEROES],
	pub num_heroes: usize,
	pub params: [Param; MAX_PARAMS],
	pub num_params: usize,
	pub modes: [Mode; MAX_MODES],
	pub num_modes: usize,
}

impl Preset {
	/// an empty preset (5 KB: build it in place with clear() where the stack is small)
	pub const EMPTY: Preset = Preset {
		engine: Str::EMPTY,
		version: Str::EMPTY,
		params_hash: 0,
		has_hash: false,
		title: Str::EMPTY,
		author: Str::EMPTY,
		description: Str::EMPTY,
		tags: [Str::EMPTY; MAX_TAGS],
		num_tags: 0,
		heroes: [Str::EMPTY; MAX_HEROES],
		num_heroes: 0,
		params: [Param { name: Str::EMPTY, value: 0.0 }; MAX_PARAMS],
		num_params: 0,
		modes: [Mode { name: Str::EMPTY, on: false }; MAX_MODES],
		num_modes: 0,
	};

	/// an empty preset, by value (5 KB on the caller's stack: preset.h's too)
	pub const fn new() -> Preset {
		Self::EMPTY
	}

	/// empty again, in place
	pub fn clear(&mut self) {
		self.engine.set(b"");
		self.version.set(b"");
		self.params_hash = 0;
		self.has_hash = false;
		self.title.set(b"");
		self.author.set(b"");
		self.description.set(b"");
		self.num_tags = 0;
		self.num_heroes = 0;
		self.num_params = 0;
		self.num_modes = 0;
	}
	/// the value of parameter name, or None
	pub fn param(&self, name: &[u8]) -> Option<f32> {
		self.params[..self.num_params].iter().find(|p| p.name.is(name)).map(|p| p.value)
	}
	pub fn mode(&self, name: &[u8]) -> Option<bool> {
		self.modes[..self.num_modes].iter().find(|m| m.name.is(name)).map(|m| m.on)
	}
	pub fn add_param(&mut self, name: &[u8], v: f32) -> bool {
		if self.num_params == MAX_PARAMS {
			return false;
		}
		let p = &mut self.params[self.num_params];
		if !p.name.set(name) {
			return false;
		}
		p.value = v;
		self.num_params += 1;
		true
	}
	pub fn add_mode(&mut self, name: &[u8], on: bool) -> bool {
		if self.num_modes == MAX_MODES {
			return false;
		}
		if !self.modes[self.num_modes].name.set(name) {
			return false;
		}
		self.modes[self.num_modes].on = on;
		self.num_modes += 1;
		true
	}
}

// --- reading ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
	None,
	/// not JSON (or not flat where it must be)
	Syntax,
	/// a string or a list beyond its capacity
	TooLong,
	/// "format" missing or not awva-preset/1
	NoFormat,
	/// engine.id missing
	NoEngine,
	/// params_hash not 8 hex digits
	BadHash,
	/// a parameter that isn't a finite number or a boolean
	BadValue,
}

pub const fn error_name(e: Error) -> &'static CStr {
	match e {
		Error::None => c"none",
		Error::Syntax => c"syntax",
		Error::TooLong => c"too_long",
		Error::NoFormat => c"no_format",
		Error::NoEngine => c"no_engine",
		Error::BadHash => c"bad_hash",
		Error::BadValue => c"bad_value",
	}
}

struct Reader<'a> {
	s: &'a [u8],
	err: Error,
	at: usize, // where it stopped
}

#[inline]
fn is_digit(c: u8) -> bool {
	c.is_ascii_digit()
}
fn hex_digit(c: u8) -> i32 {
	match c {
		b'0'..=b'9' => (c - b'0') as i32,
		b'a'..=b'f' => (c - b'a') as i32 + 10,
		b'A'..=b'F' => (c - b'A') as i32 + 10,
		_ => -1,
	}
}
fn pow10(e: i32) -> f64 {
	let mut p = 1.0;
	for _ in 0..e {
		p *= 10.0;
	}
	p
}

impl<'a> Reader<'a> {
	fn new(s: &'a [u8]) -> Self {
		Reader { s, err: Error::None, at: 0 }
	}
	fn ws(&mut self) {
		while self.at < self.s.len() && matches!(self.s[self.at], b' ' | b'\t' | b'\n' | b'\r') {
			self.at += 1;
		}
	}
	fn peek(&mut self, c: u8) -> bool {
		self.ws();
		self.at < self.s.len() && self.s[self.at] == c
	}
	fn eat(&mut self, c: u8) -> bool {
		if !self.peek(c) {
			return self.fail(Error::Syntax);
		}
		self.at += 1;
		true
	}
	fn fail(&mut self, e: Error) -> bool {
		if self.err == Error::None {
			self.err = e;
		}
		false
	}
	fn done(&mut self) -> bool {
		self.ws();
		self.at == self.s.len()
	}
	fn cur(&self) -> u8 {
		if self.at < self.s.len() { self.s[self.at] } else { 0 }
	}

	/// a string into out (None: skip)
	fn string<const N: usize>(&mut self, mut out: Option<&mut Str<N>>) -> bool {
		if !self.eat(b'"') {
			return false;
		}
		if let Some(o) = out.as_deref_mut() {
			o.set(b"");
		}
		let n = self.s.len();
		while self.at < n {
			let mut c = self.s[self.at];
			self.at += 1;
			if c == b'"' {
				return true;
			}
			if c < 0x20 {
				return self.fail(Error::Syntax);
			}
			if c == b'\\' {
				if self.at >= n {
					return self.fail(Error::Syntax);
				}
				let e = self.s[self.at];
				self.at += 1;
				c = match e {
					b'"' => b'"',
					b'\\' => b'\\',
					b'/' => b'/',
					b'b' => 0x08,
					b'f' => 0x0c,
					b'n' => b'\n',
					b'r' => b'\r',
					b't' => b'\t',
					b'u' => {
						let mut u: u32 = 0;
						for _ in 0..4 {
							if self.at >= n {
								return self.fail(Error::Syntax);
							}
							let d = hex_digit(self.s[self.at]);
							self.at += 1;
							if d < 0 {
								return self.fail(Error::Syntax);
							}
							u = u * 16 + d as u32;
						}
						// (\u0000 too: a NUL would cut the string short wherever it is a C string)
						if u > 0 && u < 0x80 { u as u8 } else { b'?' }
					}
					_ => return self.fail(Error::Syntax),
				};
			}
			if let Some(o) = out.as_deref_mut()
				&& !o.push(c)
			{
				return self.fail(Error::TooLong);
			}
		}
		self.fail(Error::Syntax)
	}
	fn skip_string(&mut self) -> bool {
		self.string::<1>(None)
	}

	/// a number: JSON's syntax, as the nearest float (through double: exact for the writer's digits)
	fn number(&mut self, out: &mut f32) -> bool {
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
			return self.fail(Error::Syntax);
		}
		let mut mant: f64 = 0.0;
		let mut digits = 0;
		let mut exp10: i32 = 0;
		let mut take = |c: u8, frac: bool| {
			if digits < 17 {
				mant = mant * 10.0 + (c - b'0') as i32 as f64;
				if mant != 0.0 {
					digits += 1;
				}
				if frac {
					exp10 -= 1;
				}
			} else if !frac {
				exp10 += 1;
			}
		};
		if s[i] == b'0' {
			i += 1;
		} else {
			while i < n && is_digit(s[i]) {
				take(s[i], false);
				i += 1;
			}
		}
		if i < n && s[i] == b'.' {
			i += 1;
			if i >= n || !is_digit(s[i]) {
				return self.fail(Error::Syntax);
			}
			while i < n && is_digit(s[i]) {
				take(s[i], true);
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
				return self.fail(Error::Syntax);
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
		// above float's largest up to half its last step rounds to it; from there on it's inf
		if v >= 3.4028235677973366e38 {
			return self.fail(Error::BadValue);
		}
		if v > 3.4028234663852886e38 {
			v = 3.4028234663852886e38;
		}
		*out = (if neg { -v } else { v }) as f32;
		true
	}

	/// a literal true / false / null
	fn literal(&mut self, w: &[u8]) -> bool {
		self.ws();
		let mut i = self.at;
		for &c in w {
			if i >= self.s.len() || self.s[i] != c {
				return self.fail(Error::Syntax);
			}
			i += 1;
		}
		self.at = i;
		true
	}

	/// one value of any kind skipped, nested up to 32 deep, without recursion
	fn skip_value(&mut self) -> bool {
		let mut objects: u32 = 0; // bit d: level d is an object (else an array)
		let mut depth = 0;
		loop {
			self.ws();
			if self.at >= self.s.len() {
				return self.fail(Error::Syntax);
			}
			let c = self.s[self.at];
			if c == b'{' || c == b'[' {
				self.at += 1;
				if self.peek(if c == b'{' { b'}' } else { b']' }) {
					self.at += 1;
				} else {
					if depth == 32 {
						return self.fail(Error::Syntax);
					}
					objects = if c == b'{' { objects | (1u32 << depth) } else { objects & !(1u32 << depth) };
					depth += 1;
					if c == b'{' && !(self.skip_string() && self.eat(b':')) {
						return false;
					}
					continue; // its first value
				}
			} else if c == b'"' {
				if !self.skip_string() {
					return false;
				}
			} else if c == b't' || c == b'f' || c == b'n' {
				let w: &[u8] = if c == b't' {
					b"true"
				} else if c == b'f' {
					b"false"
				} else {
					b"null"
				};
				if !self.literal(w) {
					return false;
				}
			} else {
				let mut f = 0.0f32;
				if !self.number(&mut f) {
					return false;
				}
			}
			// a value ended: the next one at its level, or the levels it closes
			loop {
				if depth == 0 {
					return true;
				}
				let object = ((objects >> (depth - 1)) & 1) != 0;
				if self.peek(b',') {
					self.at += 1;
					if object && !(self.skip_string() && self.eat(b':')) {
						return false;
					}
					break;
				}
				if !self.eat(if object { b'}' } else { b']' }) {
					return false;
				}
				depth -= 1;
			}
		}
	}
}

/// "key": value pairs of an object, f(r, key) reads each value
fn object<F: FnMut(&mut Reader, &Str<NAME>) -> bool>(r: &mut Reader, mut f: F) -> bool {
	if !r.eat(b'{') {
		return false;
	}
	if r.peek(b'}') {
		r.at += 1;
		return true;
	}
	loop {
		let mut key = Str::<NAME>::EMPTY;
		if !r.string(Some(&mut key)) {
			if r.err == Error::TooLong {
				r.err = Error::Syntax; // (a key too long for any field: not ours)
			}
			return false;
		}
		if !r.eat(b':') {
			return false;
		}
		if !f(r, &key) {
			return false;
		}
		if r.peek(b',') {
			r.at += 1;
			continue;
		}
		return r.eat(b'}');
	}
}

/// an array of strings into out, count n
fn strings<const N: usize>(r: &mut Reader, out: &mut [Str<N>], n: &mut usize) -> bool {
	*n = 0;
	if !r.eat(b'[') {
		return false;
	}
	if r.peek(b']') {
		r.at += 1;
		return true;
	}
	loop {
		if *n == out.len() {
			return r.fail(Error::TooLong);
		}
		if !r.string(Some(&mut out[*n])) {
			return false;
		}
		*n += 1;
		if r.peek(b',') {
			r.at += 1;
			continue;
		}
		return r.eat(b']');
	}
}

fn hex32(s: &Str<16>, out: &mut u32) -> bool {
	if s.len() != 8 {
		return false;
	}
	let mut v: u32 = 0;
	for &c in s.as_bytes() {
		let d = hex_digit(c);
		if d < 0 {
			return false;
		}
		v = v * 16 + d as u32;
	}
	*out = v;
	true
}

/// json into p; Error::None when it is a preset
pub fn read(json: &[u8], p: &mut Preset) -> Error {
	p.clear();
	let mut r = Reader::new(json);
	let mut format = false;
	let ok = object(&mut r, |rr, key| {
		if key.is(b"format") {
			let mut f = Str::<32>::EMPTY;
			if !rr.string(Some(&mut f)) {
				return false;
			}
			format = f.is(FORMAT);
			return true;
		}
		if key.is(b"engine") {
			return object(rr, |e, k| {
				if k.is(b"id") {
					return e.string(Some(&mut p.engine));
				}
				if k.is(b"version") {
					return e.string(Some(&mut p.version));
				}
				if k.is(b"params_hash") {
					let mut h = Str::<16>::EMPTY;
					if !e.string(Some(&mut h)) {
						return false;
					}
					if !hex32(&h, &mut p.params_hash) {
						return e.fail(Error::BadHash);
					}
					p.has_hash = true;
					return true;
				}
				e.skip_value()
			});
		}
		if key.is(b"title") {
			return rr.string(Some(&mut p.title));
		}
		if key.is(b"description") {
			return rr.string(Some(&mut p.description));
		}
		if key.is(b"author") {
			return rr.string(Some(&mut p.author));
		}
		if key.is(b"tags") {
			return strings(rr, &mut p.tags, &mut p.num_tags);
		}
		if key.is(b"heroes") {
			return strings(rr, &mut p.heroes, &mut p.num_heroes);
		}
		if key.is(b"params") || key.is(b"modes") {
			let params = key.is(b"params");
			return object(rr, |e, k| {
				let mut v = 0.0f32;
				let b;
				e.ws();
				let c = e.cur();
				if c == b't' || c == b'f' {
					if !e.literal(if c == b't' { b"true" } else { b"false" }) {
						return false;
					}
					b = c == b't';
					v = if b { 1.0 } else { 0.0 };
				} else if c == b'-' || c.is_ascii_digit() {
					if !e.number(&mut v) {
						return false;
					}
					b = v != 0.0;
				} else {
					return e.fail(Error::BadValue);
				}
				if params {
					return p.add_param(k.as_bytes(), v) || e.fail(Error::TooLong);
				}
				p.add_mode(k.as_bytes(), b) || e.fail(Error::TooLong)
			});
		}
		rr.skip_value()
	});
	if !ok {
		return if r.err == Error::None { Error::Syntax } else { r.err };
	}
	if !r.done() {
		return Error::Syntax;
	}
	if !format {
		return Error::NoFormat;
	}
	if p.engine.is_empty() {
		return Error::NoEngine;
	}
	Error::None
}

// --- applying it to an engine: survival by name ---

/// names reported per list (the counts count them all)
pub const MAX_REPORTED: usize = 16;

/// What a preset gives an engine: matched by name, a value out of range clamped (and rounded, as a
/// write is), a name the engine no longer has skipped, a parameter the preset doesn't name at its
/// default; all reported. Another engine's preset is refused.
pub struct Resolved {
	/// another engine: nothing applied
	pub refused: bool,
	/// the same schema hash, every value as written, nothing skipped or missing
	pub exact: bool,
	pub num_clamped: usize,
	pub num_skipped: usize,
	pub num_missing: usize,
	pub clamped: [Str<NAME>; MAX_REPORTED],
	pub skipped: [Str<NAME>; MAX_REPORTED],
	pub missing: [Str<NAME>; MAX_REPORTED],
}

impl Resolved {
	pub const EMPTY: Resolved = Resolved {
		refused: false,
		exact: false,
		num_clamped: 0,
		num_skipped: 0,
		num_missing: 0,
		clamped: [Str::EMPTY; MAX_REPORTED],
		skipped: [Str::EMPTY; MAX_REPORTED],
		missing: [Str::EMPTY; MAX_REPORTED],
	};
	pub const fn new() -> Resolved {
		Self::EMPTY
	}
}

fn note(list: &mut [Str<NAME>; MAX_REPORTED], count: &mut usize, name: &[u8]) {
	if *count < MAX_REPORTED {
		list[*count].set(name);
	}
	*count += 1;
}

/// the write rule (params.h write_param, preset.h write_rule): clamped, rounded unless continuous
pub fn write_rule(d: &ParamDesc, v: f32) -> f32 {
	let mut x = if v < d.min {
		d.min
	} else if v > d.max {
		d.max
	} else {
		v
	};
	if d.kind != ParamKind::Continuous {
		x = (x + if x >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
	}
	x
}

/// p for an engine (its id, its schema hash, its parameters descs, their defaults): values, and r
/// what was done (in place: a Resolved is 1.2 KB)
pub fn resolve(p: &Preset, engine_id: &[u8], hash: u32, descs: &[ParamDesc], defaults: &[f32], values: &mut [f32], r: &mut Resolved) {
	r.refused = false;
	r.exact = false;
	r.num_clamped = 0;
	r.num_skipped = 0;
	r.num_missing = 0;
	if !p.engine.is(engine_id) {
		r.refused = true;
		return;
	}
	for (i, d) in descs.iter().enumerate() {
		let name = d.name.to_bytes();
		match p.param(name) {
			None => {
				values[i] = defaults[i];
				note(&mut r.missing, &mut r.num_missing, name);
			}
			Some(v) => {
				values[i] = write_rule(d, v);
				if values[i].to_bits() != v.to_bits() {
					note(&mut r.clamped, &mut r.num_clamped, name);
				}
			}
		}
	}
	for k in 0..p.num_params {
		let known = descs.iter().any(|d| p.params[k].name.is(d.name.to_bytes()));
		if !known {
			note(&mut r.skipped, &mut r.num_skipped, p.params[k].name.as_bytes());
		}
	}
	r.exact = p.has_hash && p.params_hash == hash && r.num_clamped == 0 && r.num_skipped == 0 && r.num_missing == 0;
}

// --- writing ---

/// out: the text so far, n its length; full: something didn't fit
struct Writer<'a> {
	out: &'a mut [u8],
	n: usize,
	full: bool,
}

impl Writer<'_> {
	fn put(&mut self, c: u8) {
		if self.n + 1 < self.out.len() {
			self.out[self.n] = c;
			self.n += 1;
			self.out[self.n] = 0;
		} else {
			self.full = true;
		}
	}
	fn puts(&mut self, s: &[u8]) {
		for &c in s {
			self.put(c);
		}
	}
	fn string(&mut self, s: &[u8]) {
		self.put(b'"');
		for &c in c_bytes(s) {
			if c == b'"' || c == b'\\' {
				self.put(b'\\');
				self.put(c);
			} else if c == b'\n' {
				self.puts(b"\\n");
			} else if c == b'\t' {
				self.puts(b"\\t");
			} else if c < 0x20 {
				const HX: &[u8; 16] = b"0123456789abcdef";
				self.puts(b"\\u00");
				self.put(HX[(c >> 4) as usize]);
				self.put(HX[(c & 15) as usize]);
			} else {
				self.put(c);
			}
		}
		self.put(b'"');
	}
	/// a float with the fewest significant digits (1..9) that read back as the same float
	fn number(&mut self, v: f32) {
		let mut buf = [0u8; 40];
		let n = format_float(v, &mut buf);
		self.puts(&buf[..n]);
	}
}

/// v as the writer prints it, into buf (40 bytes); its length
pub fn format_float(v: f32, buf: &mut [u8; 40]) -> usize {
	if v == 0.0 {
		let neg = (v.to_bits() >> 31) != 0;
		if neg {
			buf[0] = b'-';
			buf[1] = b'0';
			buf[2] = 0;
			return 2;
		}
		buf[0] = b'0';
		buf[1] = 0;
		return 1;
	}
	let mut len = 0;
	for digits in 1..=9 {
		len = format_digits(v, digits, buf);
		let mut back = 0.0f32;
		let mut r = Reader::new(&buf[..len]);
		if r.number(&mut back) && r.done() && back.to_bits() == v.to_bits() {
			return len;
		}
	}
	len
}

/// v with `digits` significant digits: plain decimals for 1e-5 <= |v| < 1e9, else d.ddde+XX
pub fn format_digits(f: f32, digits: i32, buf: &mut [u8; 40]) -> usize {
	let mut v = f as f64;
	let mut k = 0;
	if v < 0.0 {
		buf[k] = b'-';
		k += 1;
		v = -v;
	}
	// the exponent e: 10^e <= v < 10^(e+1) (a value that isn't finite has none: never written)
	let mut e: i32 = 0;
	let mut p = 1.0f64;
	while v >= p * 10.0 && p.is_finite() {
		p *= 10.0;
		e += 1;
	}
	while v < p {
		p /= 10.0;
		e -= 1;
	}
	// the digits as an integer: round(v / 10^(e - digits + 1))
	let mut scaled = v;
	let shift = digits - 1 - e;
	let mut s = 0;
	while s < shift {
		scaled *= 10.0;
		s += 1;
	}
	let mut s = 0;
	while s > shift {
		scaled /= 10.0;
		s -= 1;
	}
	let mut m = (scaled + 0.5) as u64;
	let mut lim: u64 = 1;
	for _ in 0..digits {
		lim *= 10;
	}
	if m >= lim {
		// rounded up to the next power of ten
		m /= 10;
		e += 1;
	}
	let mut d = [0u8; 12];
	let mut s = digits - 1;
	while s >= 0 {
		d[s as usize] = b'0' + (m % 10) as u8;
		m /= 10;
		s -= 1;
	}
	let mut nd = digits;
	while nd > 1 && d[(nd - 1) as usize] == b'0' {
		nd -= 1; // trailing zeros
	}
	if (-5..9).contains(&e) {
		if e < 0 {
			buf[k] = b'0';
			buf[k + 1] = b'.';
			k += 2;
			let mut z = -1;
			while z > e {
				buf[k] = b'0';
				k += 1;
				z -= 1;
			}
			for s in 0..nd {
				buf[k] = d[s as usize];
				k += 1;
			}
		} else {
			for s in 0..=e {
				buf[k] = if s < nd { d[s as usize] } else { b'0' };
				k += 1;
			}
			if nd > e + 1 {
				buf[k] = b'.';
				k += 1;
				for s in e + 1..nd {
					buf[k] = d[s as usize];
					k += 1;
				}
			}
		}
	} else {
		buf[k] = d[0];
		k += 1;
		if nd > 1 {
			buf[k] = b'.';
			k += 1;
			for s in 1..nd {
				buf[k] = d[s as usize];
				k += 1;
			}
		}
		buf[k] = b'e';
		k += 1;
		let mut ae = e;
		if ae < 0 {
			buf[k] = b'-';
			k += 1;
			ae = -ae;
		}
		let mut t = [0u8; 4];
		let mut nt = 0;
		loop {
			t[nt] = b'0' + (ae % 10) as u8;
			nt += 1;
			ae /= 10;
			if ae == 0 {
				break;
			}
		}
		while nt > 0 {
			nt -= 1;
			buf[k] = t[nt];
			k += 1;
		}
	}
	buf[k] = 0;
	k
}

/// p as JSON into out (NUL terminated), one field per line, the parameters in their order; the
/// length, 0 if it didn't fit
pub fn write(p: &Preset, out: &mut [u8]) -> usize {
	if out.is_empty() {
		return 0;
	}
	out[0] = 0;
	let mut w = Writer { out, n: 0, full: false };
	fn key(w: &mut Writer, k: &[u8], first: bool) {
		if !first {
			w.puts(b",\n");
		}
		w.puts(b"  ");
		w.string(k);
		w.puts(b": ");
	}
	fn list<const N: usize>(w: &mut Writer, items: &[Str<N>]) {
		w.put(b'[');
		for (i, it) in items.iter().enumerate() {
			if i > 0 {
				w.puts(b", ");
			}
			w.string(it.as_bytes());
		}
		w.put(b']');
	}
	w.puts(b"{\n");
	key(&mut w, b"format", true);
	w.string(FORMAT);
	key(&mut w, b"engine", false);
	w.puts(b"{\"id\": ");
	w.string(p.engine.as_bytes());
	if !p.version.is_empty() {
		w.puts(b", \"version\": ");
		w.string(p.version.as_bytes());
	}
	if p.has_hash {
		const HX: &[u8; 16] = b"0123456789abcdef";
		let mut h = [0u8; 8];
		for (i, c) in h.iter_mut().enumerate() {
			*c = HX[((p.params_hash >> (28 - 4 * i)) & 15) as usize];
		}
		w.puts(b", \"params_hash\": ");
		w.string(&h);
	}
	w.put(b'}');
	key(&mut w, b"title", false);
	w.string(p.title.as_bytes());
	if !p.description.is_empty() {
		key(&mut w, b"description", false);
		w.string(p.description.as_bytes());
	}
	if !p.author.is_empty() {
		key(&mut w, b"author", false);
		w.string(p.author.as_bytes());
	}
	if p.num_tags > 0 {
		key(&mut w, b"tags", false);
		list(&mut w, &p.tags[..p.num_tags]);
	}
	if p.num_heroes > 0 {
		key(&mut w, b"heroes", false);
		list(&mut w, &p.heroes[..p.num_heroes]);
	}
	key(&mut w, b"params", false);
	w.put(b'{');
	for i in 0..p.num_params {
		w.puts(if i > 0 { b",\n    " } else { b"\n    " });
		w.string(p.params[i].name.as_bytes());
		w.puts(b": ");
		w.number(p.params[i].value);
	}
	w.puts(if p.num_params > 0 { b"\n  }" } else { b"}" });
	if p.num_modes > 0 {
		key(&mut w, b"modes", false);
		w.put(b'{');
		for i in 0..p.num_modes {
			if i > 0 {
				w.puts(b", ");
			}
			w.string(p.modes[i].name.as_bytes());
			w.puts(if p.modes[i].on { b": true" } else { b": false" });
		}
		w.put(b'}');
	}
	w.puts(b"\n}\n");
	if w.full { 0 } else { w.n }
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use std::boxed::Box;

	fn preset() -> Box<Preset> {
		Box::new(Preset::EMPTY)
	}

	#[test]
	fn written_text_is_preset_h_s() {
		let mut p = preset();
		p.engine.set(b"sine");
		p.version.set(b"abc1234");
		p.params_hash = 0x0123abcd;
		p.has_hash = true;
		p.title.set(b"A \"test\"\n");
		p.heroes[0].set(b"harm");
		p.num_heroes = 1;
		p.add_param(b"harm", 0.7);
		p.add_param(b"pvib", 20.0);
		p.add_param(b"tiny", 1e-7);
		p.add_param(b"neg", -0.0);
		let mut out = [0u8; 8192];
		let n = write(&p, &mut out);
		let want = "{\n  \"format\": \"awva-preset/1\",\n  \"engine\": {\"id\": \"sine\", \"version\": \"abc1234\", \"params_hash\": \"0123abcd\"},\n  \"title\": \"A \\\"test\\\"\\n\",\n  \"heroes\": [\"harm\"],\n  \"params\": {\n    \"harm\": 0.7,\n    \"pvib\": 20,\n    \"tiny\": 1e-7,\n    \"neg\": -0\n  }\n}\n";
		assert_eq!(core::str::from_utf8(&out[..n]).unwrap(), want);
		assert_eq!(out[n], 0);
		let mut q = preset();
		assert_eq!(read(&out[..n], &mut q), Error::None);
		assert!(q.engine.is(b"sine") && q.title.is(b"A \"test\"\n") && q.has_hash && q.params_hash == 0x0123abcd);
		assert_eq!(q.param(b"harm"), Some(0.7));
		// too small: 0
		let mut small = [0u8; 40];
		assert_eq!(write(&p, &mut small), 0);
	}

	#[test]
	fn floats_round_trip_bit_for_bit() {
		let mut x: u64 = 7;
		let mut p = preset();
		let mut out = [0u8; 8192];
		let mut q = preset();
		for round in 0..2000 {
			p.clear();
			p.engine.set(b"e");
			for i in 0..MAX_PARAMS {
				x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
				let mut bits = (x >> 32) as u32;
				if (bits >> 23) & 0xff == 0xff {
					bits &= !(1 << 30); // (finite only)
				}
				let v = match (round + i) % 7 {
					0 => f32::from_bits(bits & 0x807f_ffff), // subnormal
					1 => f32::MAX,
					2 => -f32::MIN_POSITIVE,
					3 => (bits % 100000) as f32 / 1000.0,
					_ => f32::from_bits(bits),
				};
				let mut name = [b'p', b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
				name[0] = b'p';
				assert!(p.add_param(&name, v));
			}
			let n = write(&p, &mut out);
			assert!(n > 0);
			assert_eq!(read(&out[..n], &mut q), Error::None, "{}", core::str::from_utf8(&out[..n]).unwrap());
			for i in 0..MAX_PARAMS {
				assert_eq!(q.params[i].value.to_bits(), p.params[i].value.to_bits());
			}
		}
	}

	#[test]
	fn reader_refusals() {
		let mut p = preset();
		let r = |s: &str, p: &mut Preset| read(s.as_bytes(), p);
		assert_eq!(r(r#"{"engine": {"id": "x"}, "title": "t", "params": {}}"#, &mut p), Error::NoFormat);
		assert_eq!(r(r#"{"format": "awva-preset/1", "params": {}}"#, &mut p), Error::NoEngine);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "x", "params_hash": "12"}}"#, &mut p), Error::BadHash);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}}"#, &mut p), Error::TooLong);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "x"}, "params": {"a": "s"}}"#, &mut p), Error::BadValue);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "x"}, "params": {"a": 1e39}}"#, &mut p), Error::BadValue);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "x"},}"#, &mut p), Error::Syntax);
		assert_eq!(r(r#"{"format": "awva-preset/1", "engine": {"id": "x"}} x"#, &mut p), Error::Syntax);
		assert_eq!(r(r#"{"averyveryveryveryverylongkey": 1}"#, &mut p), Error::Syntax);
		// nested unknown values skipped, escapes, booleans as values and modes
		let s = r#"{"x": {"a": [1, {"b": [true, null, "q\"\u0041"]}], "c": {}}, "format": "awva-preset/1",
			"engine": {"id": "e\u0000f", "extra": [[]]}, "params": {"on": true, "v": -1.5e-3}, "modes": {"mono": 1}}"#;
		assert_eq!(r(s, &mut p), Error::None);
		assert!(p.engine.is(b"e?f"));
		assert_eq!(p.param(b"on"), Some(1.0));
		assert_eq!(p.param(b"v"), Some(-1.5e-3));
		assert_eq!(p.mode(b"mono"), Some(true));
	}

	#[test]
	fn resolve_by_name() {
		use crate::dsp::ParamText;
		const T: ParamText = ParamText { label: c"", hover: c"", icon: c"" };
		let descs = [
			ParamDesc { name: c"a", group: c"g", min: 0.0, max: 1.0, kind: ParamKind::Continuous, def: 0.5, text: T },
			ParamDesc { name: c"b", group: c"g", min: 0.0, max: 4.0, kind: ParamKind::Steps, def: 1.0, text: T },
			ParamDesc { name: c"c", group: c"g", min: 0.0, max: 1.0, kind: ParamKind::Continuous, def: 0.25, text: T },
		];
		let mut p = preset();
		assert_eq!(
			read(br#"{"format": "awva-preset/1", "engine": {"id": "e"}, "params": {"a": 2, "b": 2.4, "z": 1}}"#, &mut p),
			Error::None
		);
		let mut values = [0.0f32; 3];
		let mut r = Resolved::EMPTY;
		resolve(&p, b"e", 0, &descs, &[0.5, 1.0, 0.25], &mut values, &mut r);
		assert_eq!(values, [1.0, 2.0, 0.25]);
		assert_eq!((r.refused, r.exact, r.num_clamped, r.num_skipped, r.num_missing), (false, false, 2, 1, 1));
		assert!(r.skipped[0].is(b"z") && r.missing[0].is(b"c"));
		resolve(&p, b"other", 0, &descs, &[0.5, 1.0, 0.25], &mut values, &mut r);
		assert!(r.refused);
	}
}

impl Default for Preset {
	fn default() -> Self {
		Self::EMPTY
	}
}

impl Default for Resolved {
	fn default() -> Self {
		Self::EMPTY
	}
}
