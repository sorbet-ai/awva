// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! nsc_manifest: a component library's manifest, its descriptor as JSON: what a host lists before
//! it loads one, and what the packager (awva-package) makes a package's header and manifest from.
//!
//! Usage: nsc_manifest <component library> [<out.json>]   (no file: stdout)
//! Exit 1: the library isn't a component of this ABI, or a text of its descriptor isn't UTF-8, or
//! the file can't be written; 2: bad arguments.
use std::ffi::c_char;
use std::path::Path;
use std::process::ExitCode;

use awva_host::load::library;
use awva_host::{Component, cstr};
use awva_sdk::json::{g, string};

fn fail(msg: impl AsRef<str>) -> ! {
	eprintln!("nsc_manifest: {}", msg.as_ref());
	std::process::exit(1)
}

/// a descriptor's text as a JSON string ("" for NULL)
fn text(what: &str, s: *const c_char) -> String {
	string(cstr(s).map_or(Ok(""), |c| c.to_str()).unwrap_or_else(|_| fail(format!("the descriptor's {what} is not UTF-8"))))
}

fn manifest(c: Component) -> String {
	let d = c.desc();
	let names = |what: &str, n: &mut dyn Iterator<Item = *const c_char>| n.map(|s| text(what, s)).collect::<Vec<_>>().join(", ");
	let params = names("parameter names", &mut c.params().iter().map(|p| p.name));
	let presets = names("preset names", &mut c.presets().iter().map(|p| p.name));
	let fields = [
		("id", text("id", d.id)),
		("uid", text("uid", d.uid)),
		("name", text("name", d.name)),
		("short_name", text("short_name", d.short_name)),
		("summary", text("summary", d.summary)),
		("abi", d.abi.to_string()),
		("version", text("version", d.version)),
		("schema_hash", format!("\"{:08x}\"", d.schema_hash)),
		("colour", format!("\"{:06x}\"", d.colour)),
		("channels", d.channels.to_string()),
		("max_voices", d.max_voices.to_string()),
		("max_events", d.max_events.to_string()),
		("max_note_ids", d.max_note_ids.to_string()),
		("max_notes", d.max_notes.to_string()),
		("mono", d.mono.to_string()),
		("cost", g(d.cost as f64, 6)),
		("hot_bytes", d.hot_bytes.to_string()),
		("stream_bytes", d.stream_bytes.to_string()),
		("bulk_bytes", d.bulk_bytes.to_string()),
		("params", format!("[{params}]")),
		("presets", format!("[{presets}]")),
	];
	let body: Vec<String> = fields.iter().map(|(k, v)| format!("  \"{k}\": {v}")).collect();
	format!("{{\n{}\n}}\n", body.join(",\n"))
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	if args.is_empty() || args.len() > 2 {
		eprintln!("usage: nsc_manifest <component library> [<out.json>]");
		return ExitCode::from(2);
	}
	let c = library(Path::new(&args[0])).unwrap_or_else(|e| fail(format!("{}: {e}", args[0])));
	let json = manifest(c);
	match args.get(1) {
		Some(out) => std::fs::write(out, json).unwrap_or_else(|e| fail(format!("{out}: {e}"))),
		None => print!("{json}"),
	}
	ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
	use super::*;
	use awva_sdk::engines::linked;

	#[test]
	fn a_manifest_is_the_descriptor() {
		let m = manifest(linked("sine").expect("sine").component());
		assert!(m.starts_with("{\n  \"id\": \"sine\",\n  \"uid\": \"com.sorbet-ai.awva.sine\",\n"), "{m}");
		assert!(m.contains(",\n  \"max_events\": 1024,\n  \"max_note_ids\": 64,\n"), "{m}");
		assert!(m.ends_with("\"output\"],\n  \"presets\": []\n}\n"), "{m}");
	}
}
