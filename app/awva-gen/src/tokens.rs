// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The design tokens (design/tokens.json) as the app's Rust, the plugins' editor's Rust and the
// plugins' test hosts' C++.
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Map, Value};

pub type Tokens = Map<String, Value>;

pub fn read(path: &Path) -> Tokens {
	let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
	match serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display())) {
		Value::Object(m) => m,
		_ => panic!("{}: not an object", path.display()),
	}
}

/// "#RRGGBB" or "#AARRGGBB" as 0xAARRGGBB
fn argb(hex: &str) -> String {
	let h = hex[1..].to_uppercase();
	if h.len() == 6 { format!("0xFF{h}") } else { format!("0x{h}") }
}

fn obj<'a>(v: &'a Value, what: &str) -> &'a Map<String, Value> {
	v.as_object().unwrap_or_else(|| panic!("tokens: {what} is not an object"))
}

fn num(v: &Value) -> f64 {
	v.as_f64().expect("tokens: a number")
}

/// a C++ float literal
fn cf(v: f64) -> String {
	if v == v.round() { format!("{v:.0}.0f") } else { format!("{v}f") }
}

/// a Rust f32 literal
fn rf(v: f64) -> String {
	format!("{v:?}")
}

fn upper_first(s: &str) -> String {
	let mut c = s.chars();
	c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn rust(t: &Tokens) -> String {
	let colors = obj(&t["colors"], "colors");
	let mut b = String::new();
	b += "// GENERATED from app/design/tokens.json by app/awva-gen: do not edit.\n";
	b += "// SPDX-FileCopyrightText: 2026 Sorbet AI\n";
	b += "// SPDX-License-Identifier: Apache-2.0\n";
	b += "use crate::theme::{Colors, TypeToken};\n\n";
	for theme in ["light", "dark"] {
		writeln!(b, "pub const {}: Colors = Colors {{", theme.to_uppercase()).unwrap();
		for (k, v) in colors {
			writeln!(b, "    {}: {},", snake(k), argb(obj(v, k)[theme].as_str().expect("a colour"))).unwrap();
		}
		writeln!(b, "    dark: {},", theme == "dark").unwrap();
		b += "};\n\n";
	}
	for (k, v) in obj(&t["sizes"], "sizes") {
		writeln!(b, "pub const {}: f32 = {};", screaming(k), rf(num(v))).unwrap();
	}
	b += "\n";
	let ty = obj(&t["type"], "type");
	writeln!(b, "pub const FAMILY: &str = {:?};", ty["family"].as_str().expect("a family")).unwrap();
	for (k, v) in ty.iter().filter(|(_, v)| v.is_object()) {
		let s = obj(v, k);
		writeln!(
			b,
			"pub const {}: TypeToken = TypeToken {{ size: {}, line: {}, weight: {}, spacing: {} }};",
			screaming(k),
			rf(num(&s["size"])),
			rf(num(&s["line"])),
			s["weight"],
			rf(num(&s["spacing"]))
		)
		.unwrap();
	}
	b
}

/// the plugins' editor's tokens (plugins/awva-plugin/src/editor/tokens.rs): its own types, the same
/// values as the app's, and the editor's window sizes
pub fn plugin_rust(t: &Tokens) -> String {
	let colors = obj(&t["colors"], "colors");
	let mut b = String::new();
	b += "// GENERATED from app/design/tokens.json by app/awva-gen: do not edit.\n";
	b += "// SPDX-FileCopyrightText: 2026 Sorbet AI\n";
	b += "// SPDX-License-Identifier: Apache-2.0\n";
	b += "//! The awva design tokens (app/DESIGN.md) for the plugins' editor; the app's theme has the same.\n\n";
	b += "/// a theme's colours, 0xAARRGGBB\n";
	b += "#[derive(Clone, Copy, Debug, PartialEq)]\npub struct Colors {\n";
	for k in colors.keys() {
		writeln!(b, "\tpub {}: u32,", snake(k)).unwrap();
	}
	b += "\tpub dark: bool,\n}\n\n";
	b += "/// a type style: size and line in points, the weight, the letter spacing in points\n";
	b += "#[derive(Clone, Copy, Debug, PartialEq)]\npub struct TypeToken {\n\tpub size: f32,\n\tpub line: f32,\n\tpub weight: i32,\n\tpub spacing: f32,\n}\n\n";
	for theme in ["light", "dark"] {
		writeln!(b, "pub const {}: Colors = Colors {{", theme.to_uppercase()).unwrap();
		for (k, v) in colors {
			writeln!(b, "\t{}: {},", snake(k), argb(obj(v, k)[theme].as_str().expect("a colour"))).unwrap();
		}
		writeln!(b, "\tdark: {},", theme == "dark").unwrap();
		b += "};\n\n";
	}
	for (k, v) in obj(&t["sizes"], "sizes") {
		writeln!(b, "pub const {}: f32 = {};", screaming(k), rf(num(v))).unwrap();
	}
	b += "\n";
	let ty = obj(&t["type"], "type");
	writeln!(b, "pub const FAMILY: &str = {:?};", ty["family"].as_str().expect("a family")).unwrap();
	for (k, v) in ty.iter().filter(|(_, v)| v.is_object()) {
		let s = obj(v, k);
		writeln!(
			b,
			"pub const {}: TypeToken = TypeToken {{ size: {}, line: {}, weight: {}, spacing: {} }};",
			screaming(&format!("type{}", upper_first(k))),
			rf(num(&s["size"])),
			rf(num(&s["line"])),
			s["weight"],
			rf(num(&s["spacing"]))
		)
		.unwrap();
	}
	b += "\n";
	for (k, v) in obj(&obj(&t["windows"], "windows")["editor"], "editor") {
		writeln!(b, "pub const EDITOR_{}: i32 = {v};", screaming(k)).unwrap();
	}
	b
}

/// bg0 -> bg0, onSage -> on_sage
fn snake(k: &str) -> String {
	let mut s = String::new();
	for c in k.chars() {
		if c.is_ascii_uppercase() {
			s.push('_');
			s.push(c.to_ascii_lowercase());
		} else {
			s.push(c);
		}
	}
	s
}

/// radiusSmall -> RADIUS_SMALL
fn screaming(k: &str) -> String {
	snake(k).to_uppercase()
}

pub fn cpp(t: &Tokens) -> String {
	let colors = obj(&t["colors"], "colors");
	let mut b = String::new();
	b += "// GENERATED from app/design/tokens.json by app/awva-gen: do not edit.\n";
	b += "// SPDX-FileCopyrightText: 2026 Sorbet AI\n";
	b += "// SPDX-License-Identifier: Apache-2.0\n";
	b += "//\n";
	b += "// The awva design tokens (app/DESIGN.md) for the plugins' test hosts (tests/editor_host_test.cpp: the\n";
	b += "// editor's size and layout); the editor (awva-plugin/src/editor/tokens.rs) and the app have the same.\n";
	b += "#pragma once\n\n#include <cstdint>\n\nnamespace awva_tokens {\n\n";
	b += "struct Colors { // 0xAARRGGBB\n";
	writeln!(b, "\tuint32_t {};", colors.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap();
	b += "\tbool dark;\n};\n";
	for theme in ["light", "dark"] {
		let k = if theme == "light" { "kLight" } else { "kDark" };
		let vals: Vec<String> = colors.iter().map(|(n, v)| format!("{}u", argb(obj(v, n)[theme].as_str().expect("a colour")))).collect();
		writeln!(b, "inline constexpr Colors {k} = {{{}, {}}};", vals.join(", "), theme == "dark").unwrap();
	}
	b += "\n";
	for (k, v) in obj(&t["sizes"], "sizes") {
		writeln!(b, "inline constexpr float {k} = {};", cf(num(v))).unwrap();
	}
	b += "\nstruct Type {\n\tfloat size, line;\n\tint weight;\n\tfloat spacing;\n};\n";
	let ty = obj(&t["type"], "type");
	writeln!(b, "inline constexpr const char* kFamily = \"{}\";", ty["family"].as_str().expect("a family")).unwrap();
	for (k, v) in ty.iter().filter(|(_, v)| v.is_object()) {
		let s = obj(v, k);
		writeln!(
			b,
			"inline constexpr Type type{} = {{{}, {}, {}, {}}};",
			upper_first(k),
			cf(num(&s["size"])),
			cf(num(&s["line"])),
			s["weight"],
			cf(num(&s["spacing"]))
		)
		.unwrap();
	}
	b += "\n";
	for (k, v) in obj(&obj(&t["windows"], "windows")["editor"], "editor") {
		writeln!(b, "inline constexpr int kEditor{} = {v};", upper_first(k)).unwrap();
	}
	b += "\n} // namespace awva_tokens\n";
	b
}
