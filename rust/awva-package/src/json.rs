// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The JSON the packager reads and writes: the manifest (nsc_manifest's, then the package's). An
//! object keeps its keys in their order; a number keeps its text. Written as two-space indented
//! text (one key or item a line).
use crate::Error;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
	Null,
	Bool(bool),
	/// its text, as it was read
	Num(String),
	Str(String),
	Arr(Vec<Value>),
	Obj(Vec<(String, Value)>),
}

impl Value {
	pub fn get(&self, key: &str) -> Option<&Value> {
		match self {
			Value::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
			_ => None,
		}
	}
	pub fn as_str(&self) -> Option<&str> {
		match self {
			Value::Str(s) => Some(s),
			_ => None,
		}
	}
	/// an integer
	pub fn as_i64(&self) -> Option<i64> {
		match self {
			Value::Num(n) => n.parse().ok(),
			_ => None,
		}
	}
	/// the key's value set (in its place, else at the end)
	pub fn set(&mut self, key: &str, v: Value) {
		if let Value::Obj(m) = self {
			match m.iter_mut().find(|(k, _)| k == key) {
				Some((_, old)) => *old = v,
				None => m.push((key.into(), v)),
			}
		}
	}
	pub fn str(s: &str) -> Value {
		Value::Str(s.into())
	}
	pub fn int(n: i64) -> Value {
		Value::Num(n.to_string())
	}

	/// the text: two-space indents, as the packages' manifests are written
	pub fn pretty(&self) -> String {
		let mut o = String::new();
		self.write(&mut o, 0);
		o
	}
	fn write(&self, o: &mut String, depth: usize) {
		let pad = |o: &mut String, d: usize| o.extend(std::iter::repeat_n("  ", d));
		match self {
			Value::Null => o.push_str("null"),
			Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
			Value::Num(n) => o.push_str(n),
			Value::Str(s) => quote(o, s),
			Value::Arr(a) if a.is_empty() => o.push_str("[]"),
			Value::Obj(m) if m.is_empty() => o.push_str("{}"),
			Value::Arr(a) => {
				o.push_str("[\n");
				for (i, v) in a.iter().enumerate() {
					pad(o, depth + 1);
					v.write(o, depth + 1);
					o.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
				}
				pad(o, depth);
				o.push(']');
			}
			Value::Obj(m) => {
				o.push_str("{\n");
				for (i, (k, v)) in m.iter().enumerate() {
					pad(o, depth + 1);
					quote(o, k);
					o.push_str(": ");
					v.write(o, depth + 1);
					o.push_str(if i + 1 < m.len() { ",\n" } else { "\n" });
				}
				pad(o, depth);
				o.push('}');
			}
		}
	}
}

/// a string as JSON, awva's one rule for the JSON its tools write (the packager's manifests, the
/// programs' (awva-sdk): a component's manifest, a render's): ASCII only, anything else as \u
/// escapes (a component's own preset files are its reader's: awva-component's preset::write)
pub fn string(s: &str) -> String {
	let mut o = String::new();
	quote(&mut o, s);
	o
}

fn quote(o: &mut String, s: &str) {
	o.push('"');
	for c in s.chars() {
		match c {
			'"' => o.push_str("\\\""),
			'\\' => o.push_str("\\\\"),
			'\n' => o.push_str("\\n"),
			'\r' => o.push_str("\\r"),
			'\t' => o.push_str("\\t"),
			'\u{8}' => o.push_str("\\b"),
			'\u{c}' => o.push_str("\\f"),
			c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
				let mut b = [0u16; 2];
				for u in c.encode_utf16(&mut b) {
					o.push_str(&format!("\\u{u:04x}"));
				}
			}
			c => o.push(c),
		}
	}
	o.push('"');
}

/// JSON text read: Err says where it stops being JSON
pub fn parse(text: &str) -> Result<Value, Error> {
	let mut p = Parser { s: text.as_bytes(), i: 0 };
	let v = p.value(0)?;
	p.ws();
	if p.i != p.s.len() {
		return Err(p.err("text after the value"));
	}
	Ok(v)
}

struct Parser<'a> {
	s: &'a [u8],
	i: usize,
}

impl Parser<'_> {
	fn err(&self, what: &'static str) -> Error {
		Error::Json { what, at: self.i }
	}
	fn ws(&mut self) {
		while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
			self.i += 1;
		}
	}
	fn eat(&mut self, lit: &str) -> bool {
		if self.s[self.i..].starts_with(lit.as_bytes()) {
			self.i += lit.len();
			true
		} else {
			false
		}
	}
	fn value(&mut self, depth: usize) -> Result<Value, Error> {
		if depth > 64 {
			return Err(self.err("nested too deep"));
		}
		self.ws();
		let Some(&c) = self.s.get(self.i) else { return Err(self.err("no value")) };
		match c {
			b'{' => {
				self.i += 1;
				let mut m = Vec::new();
				self.ws();
				if self.eat("}") {
					return Ok(Value::Obj(m));
				}
				loop {
					self.ws();
					if self.s.get(self.i) != Some(&b'"') {
						return Err(self.err("no key"));
					}
					let k = self.string()?;
					self.ws();
					if !self.eat(":") {
						return Err(self.err("no ':'"));
					}
					m.push((k, self.value(depth + 1)?));
					self.ws();
					if self.eat("}") {
						return Ok(Value::Obj(m));
					}
					if !self.eat(",") {
						return Err(self.err("no ',' or '}'"));
					}
				}
			}
			b'[' => {
				self.i += 1;
				let mut a = Vec::new();
				self.ws();
				if self.eat("]") {
					return Ok(Value::Arr(a));
				}
				loop {
					a.push(self.value(depth + 1)?);
					self.ws();
					if self.eat("]") {
						return Ok(Value::Arr(a));
					}
					if !self.eat(",") {
						return Err(self.err("no ',' or ']'"));
					}
				}
			}
			b'"' => Ok(Value::Str(self.string()?)),
			b't' if self.eat("true") => Ok(Value::Bool(true)),
			b'f' if self.eat("false") => Ok(Value::Bool(false)),
			b'n' if self.eat("null") => Ok(Value::Null),
			b'-' | b'0'..=b'9' => self.number(),
			_ => Err(self.err("not a value")),
		}
	}
	fn number(&mut self) -> Result<Value, Error> {
		let a = self.i;
		let digits = |p: &mut Self| {
			let b = p.i;
			while p.i < p.s.len() && p.s[p.i].is_ascii_digit() {
				p.i += 1;
			}
			p.i > b
		};
		self.eat("-");
		let int = self.i;
		if !digits(self) || (self.s[int] == b'0' && self.i - int > 1) {
			return Err(self.err("not a number"));
		}
		if self.eat(".") && !digits(self) {
			return Err(self.err("not a number"));
		}
		if self.i < self.s.len() && matches!(self.s[self.i], b'e' | b'E') {
			self.i += 1;
			if !self.eat("+") {
				self.eat("-");
			}
			if !digits(self) {
				return Err(self.err("not a number"));
			}
		}
		Ok(Value::Num(String::from_utf8_lossy(&self.s[a..self.i]).into_owned()))
	}
	fn hex4(&mut self) -> Result<u32, Error> {
		let h = self.s.get(self.i..self.i + 4).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u32::from_str_radix(h, 16).ok());
		self.i += 4;
		h.ok_or_else(|| self.err("a bad \\u escape"))
	}
	fn string(&mut self) -> Result<String, Error> {
		self.i += 1; // (the opening quote)
		let mut out: Vec<u8> = Vec::new();
		loop {
			let Some(&c) = self.s.get(self.i) else { return Err(self.err("an unterminated string")) };
			self.i += 1;
			match c {
				b'"' => return String::from_utf8(out).map_err(|_| self.err("not UTF-8")),
				b'\\' => {
					let Some(&e) = self.s.get(self.i) else { return Err(self.err("an unterminated string")) };
					self.i += 1;
					let ch = match e {
						b'"' => '"',
						b'\\' => '\\',
						b'/' => '/',
						b'b' => '\u{8}',
						b'f' => '\u{c}',
						b'n' => '\n',
						b'r' => '\r',
						b't' => '\t',
						b'u' => {
							// (a high surrogate and its low one: one character; either alone is none)
							let mut u = self.hex4()?;
							if (0xd800..0xdc00).contains(&u) && self.eat("\\u") {
								let lo = self.hex4()?;
								if !(0xdc00..0xe000).contains(&lo) {
									return Err(self.err("a bad \\u escape"));
								}
								u = 0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00);
							}
							char::from_u32(u).ok_or_else(|| self.err("a bad \\u escape"))?
						}
						_ => return Err(self.err("a bad escape")),
					};
					let mut b = [0u8; 4];
					out.extend_from_slice(ch.encode_utf8(&mut b).as_bytes());
				}
				c if c < 0x20 => return Err(self.err("a control character in a string")),
				c => out.push(c),
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn read_and_written() {
		let v = parse(r#" {"a": [1, 2.50, -3e-05], "b": {}, "c": [], "d": "x\"\u00e9\n", "e": true, "f": null} "#).expect("JSON");
		assert_eq!(v.get("a"), Some(&Value::Arr(vec![Value::int(1), Value::Num("2.50".into()), Value::Num("-3e-05".into())])));
		assert_eq!(v.get("d").and_then(Value::as_str), Some("x\"é\n"));
		assert_eq!(
			v.pretty(),
			"{\n  \"a\": [\n    1,\n    2.50,\n    -3e-05\n  ],\n  \"b\": {},\n  \"c\": [],\n  \"d\": \"x\\\"\\u00e9\\n\",\n  \"e\": true,\n  \"f\": null\n}"
		);
		assert!(parse("{\"a\": 1,}").is_err());
		assert!(parse("[1] 2").is_err());
		assert!(parse("01x").is_err());
	}

	#[test]
	fn a_surrogate_pair_is_whole_and_a_number_has_no_leading_zero() {
		assert_eq!(parse(r#""\ud83d\ude00""#), Ok(Value::str("\u{1f600}")));
		assert!(parse(r#""\ud83d\u0041""#).is_err(), "a high surrogate before a character that isn't a low one");
		assert!(parse(r#""\ud83d""#).is_err(), "a high surrogate alone");
		assert!(parse(r#""\ude00""#).is_err(), "a low surrogate alone");
		for n in ["0", "-0", "0.5", "10", "-0e1"] {
			assert_eq!(parse(n), Ok(Value::Num(n.into())), "{n}");
		}
		for n in ["01", "-01", "00", "1.", "-", ".5"] {
			assert!(parse(n).is_err(), "{n}");
		}
	}
}
