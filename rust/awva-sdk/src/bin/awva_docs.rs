// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_docs: the engines' reference pages from their components (docs/engines/<name>.md) and the
//! engine list of the index (docs/README.md). What a page says of an engine is its component's
//! descriptor (the embedded profile's: the engine without a MIDI side), and the preset an instance
//! plays after init(). Only the text between the generated markers is written; everything else in a
//! page (its "How it works") is kept as it is.
//!
//! Usage: awva_docs DOCS_DIR [--check]
//!   (no option)   write the generated parts (a missing page is created)
//!   --check       exit 1 if any generated part is out of date, writing nothing (ctest docs.up_to_date)
//! Exit 2: bad arguments or a page that can't be written.
use std::fmt::Write;
use std::path::Path;
use std::process::ExitCode;

use awva_component::abi::{NSC_PARAM_STEPS, NSC_PARAM_TOGGLE};
use awva_component::dsp::input;
use awva_component::engine::COST_REFERENCE;
use awva_host::{Component, Instance, text};
use awva_sdk::engines::{LINKED, Linked};
use awva_sdk::json::g;

/// the generated part's markers: it starts at the line that starts with BEGIN and ends with END
const BEGIN: &str = "<!-- awva_docs: generated";
const BEGIN_LINE: &str =
	"<!-- awva_docs: generated from the engine's component (rust/awva-sdk/src/bin/awva_docs.rs); run it to update, don't edit -->";
const END: &str = "<!-- awva_docs: end -->";

/// what each input is as a control and where it comes from in MIDI (the note's own is always there)
const INPUTS: [(u32, &str, &str, &str); 8] = [
	(
		input::PRESSURE,
		"pressure",
		"`pressure`, 0 released .. 1 MIDI 2.0's full scale (engines take up to 1.5)",
		"MPE: channel pressure of the note's channel; MIDI 1.0: poly or channel pressure; MIDI 2.0: Poly Pressure (full scale = 1)",
	),
	(
		input::PRESSURE_RATE,
		"pressure rate",
		"`pressure_rate`, how fast the pressure moves: > 0 while the note is struck, < 0 while it is released",
		"note-on velocity (a strike that fades), note-off velocity (the release)",
	),
	(
		input::TIMBRE,
		"timbre",
		"`timbre`, -1 .. 1",
		"MPE: CC74 of the note's channel; MIDI 1.0: CC74 (64 = 0) or CC1; MIDI 2.0: Registered Per-Note Controller 74, CC74 (bipolar)",
	),
	(input::VELOCITY, "velocity", "`velocity`, the Note On's velocity 0 .. 1", "Note On velocity"),
	(input::RELEASE, "release", "`release`, the Note Off's velocity 0 .. 1", "Note Off velocity"),
	(input::SUSTAIN, "sustain", "`sustain`, 0 .. 1 (0 at rest)", "CC64"),
	(
		input::ACCEL,
		"acceleration",
		"`motion.accel_g`, the acceleration's magnitude in g (1 at rest)",
		"CC16 on channel 1, a host's motion sensor or MIDI 2.0 Assignable Controller 0x10",
	),
	(
		input::SPIN,
		"spin",
		"`motion.spin[3]`, the angular rate about each axis, -1 .. 1",
		"a host's gyroscope or AWVA MIDI 2.0 Assignable Controllers 0x14 to 0x16",
	),
];

/// printf's %g (6 digits), as the pages have always written numbers
fn num(v: f64) -> String {
	g(v, 6)
}

/// a text as a table cell ('|' escaped)
fn cell(t: &str) -> String {
	t.replace('|', "\\|")
}

fn bytes(n: u32) -> String {
	match n {
		0 => "none".into(),
		n if n >= 1024 && n % 1024 == 0 => format!("{} KB", n / 1024),
		n if n >= 1024 => format!("{} KB ({n} bytes)", num(n as f64 / 1024.0)),
		n => format!("{n} bytes"),
	}
}

fn heroes_line(names: &[&str]) -> String {
	if names.is_empty() { "(none)".into() } else { names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ") }
}

/// what a page says of an engine: its component without a MIDI side (the embedded profile: its hot
/// region is the engine's own)
fn embedded(e: &Linked) -> Component {
	Component::new(e.embedded).expect("a linked engine's component is this ABI's")
}

/// the engine's own parameters: the component's, without "output" (nsc.h: always the last)
fn own_params(c: Component) -> &'static [awva_component::abi::NscParam] {
	let p = c.params();
	&p[..p.len() - 1]
}

fn engine_section(e: &Linked) -> String {
	let c = embedded(e);
	let d = c.desc();
	let inst = Instance::new(c, 48000, 1).unwrap_or_else(|why| panic!("{}: init at 48 kHz: {why}", e.name));
	let preset = inst.preset();
	let preset_name = |i: i32| usize::try_from(i).ok().and_then(|i| c.presets().get(i)).map_or("", |p| text(p.name));

	let mut o = format!("{BEGIN_LINE}\n\n**{}**\n\n", c.summary());
	let _ = write!(o, "Crate `rust/engines/{}` (Rust), component id `{}`.\n\n", e.name, text(d.uid));
	o += "## Inputs\n\n| input | control | from MIDI |\n|---|---|---|\n";
	o += "| note | `note`, the pitch in semitones (69 = A4), bends included | the note number, plus the channel's pitch bend (MPE) or the note's own pitch (MIDI 2.0) |\n";
	for (bit, name, control, midi) in INPUTS {
		if d.inputs & bit != 0 {
			let _ = writeln!(o, "| {name} | {control} | {midi} |");
		}
	}
	o += "\nAn input not listed makes no difference to the sound; each listed one changes it in at least one preset (the contract suite checks both). What each does in this engine: \"Playing\" below. MIDI in detail: [Playing with MIDI 2.0 and MPE](../midi.md).\n\n";
	o += "## Presets\n\n";
	if c.presets().is_empty() {
		o += "None: the parameters are the sound.\n\n";
	} else {
		o += "| # | name | hero parameters |\n|---|---|---|\n";
		for (i, p) in c.presets().iter().enumerate() {
			let _ = writeln!(o, "| {i} | {} | {} |", text(p.name), heroes_line(&c.hero_names(i as i32)));
		}
		let _ = write!(o, "\nAfter `init()` the engine plays preset {preset} ({}).\n\n", preset_name(preset));
	}
	let _ = write!(o, "## Hero parameters\n\n{}\n\n## Parameters\n\n", heroes_line(&c.hero_names(-1)));
	o += "Default: the value after `init()`";
	if !c.presets().is_empty() {
		let _ = write!(o, " (preset {preset})");
	}
	o += ". The id is the component ABI's (FNV-1a 32 of the name). ";
	let _ = write!(
		o,
		"Label, icon and what it does: the parameter's text for people (`param_text/{}.json`; the icons: [Parameter icons](../icons.md)).\n\n",
		e.name
	);
	o += "| id | name | label | icon | group | min | max | default | kind | what it does |\n|---|---|---|---|---|---|---|---|---|---|\n";
	for (i, p) in own_params(c).iter().enumerate() {
		let kind = match p.kind {
			NSC_PARAM_STEPS => "steps",
			NSC_PARAM_TOGGLE => "toggle",
			_ => "continuous",
		};
		let _ = writeln!(
			o,
			"| `{:08x}` | `{}` | {} | `{}` | {} | {} | {} | {} | {kind} | {} |",
			p.id,
			text(p.name),
			cell(text(p.label)),
			cell(text(p.icon)),
			text(p.group),
			num(p.min as f64),
			num(p.max as f64),
			num(inst.param(i) as f64),
			cell(text(p.hover))
		);
	}
	if own_params(c).is_empty() {
		o += "| | (none) | | | | | | | | |\n";
	}
	o += "\n## Cost and memory\n\n| | |\n|---|---|\n";
	let _ = writeln!(o, "| voices | up to {} |", d.max_voices);
	let _ = writeln!(o, "| channels | {}{} |", d.channels, if d.channels == 1 { " (mono)" } else { " (stereo)" });
	let _ = writeln!(o, "| CPU | {} instructions a voice and frame ({COST_REFERENCE}) |", num(d.cost as f64));
	let _ = writeln!(o, "| tail | silent and idle within {} s of the last release |", num(d.tail_seconds as f64));
	let _ = writeln!(o, "| hot (the engine object) | {} (on a 64-bit host) |", bytes(d.hot_bytes));
	let _ = writeln!(o, "| stream (StreamMemory) | {} |", bytes(d.stream_bytes));
	let _ = write!(o, "| bulk (BulkMemory) | {} |\n\n{END}", bytes(d.bulk_bytes));
	o
}

fn index_section() -> String {
	let mut o = format!("{BEGIN_LINE}\n\n| engine | what it is | presets | parameters |\n|---|---|---|---|\n");
	for e in LINKED {
		let c = embedded(e);
		let _ = writeln!(o, "| [{0}](engines/{0}.md) | {1} | {2} | {3} |", e.name, c.summary(), c.presets().len(), own_params(c).len());
	}
	o + "\n" + END
}

/// the page with its generated part replaced, or a new page around it (head, the part, tail)
fn updated(old: Option<&str>, generated: &str, head: &str, tail: &str) -> String {
	let part = old.and_then(|t| Some((t.find(BEGIN)?, t.find(END)?))).filter(|(a, b)| a < b);
	match (old, part) {
		(Some(t), Some((a, b))) => format!("{}{generated}{}", &t[..a], &t[b + END.len()..]),
		_ => format!("{head}{generated}{tail}"),
	}
}

/// one page brought up to date: Ok(true) when it was (or, checking, is) stale
fn process(path: &Path, generated: &str, head: &str, tail: &str, check: bool) -> Result<bool, String> {
	let old = std::fs::read_to_string(path).ok();
	let now = updated(old.as_deref(), generated, head, tail);
	if old.as_deref() == Some(now.as_str()) {
		return Ok(false);
	}
	if check {
		eprintln!("out of date: {} (run awva_docs on the docs directory)", path.display());
	} else {
		std::fs::write(path, now).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
		println!("wrote {}", path.display());
	}
	Ok(true)
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let (dir, check) = match args.as_slice() {
		[d] => (Path::new(d), false),
		[d, c] if c == "--check" => (Path::new(d), true),
		_ => {
			eprintln!("usage: awva_docs DOCS_DIR [--check]");
			return ExitCode::from(2);
		}
	};
	let mut pages: Vec<(std::path::PathBuf, String, String, &str)> = LINKED
		.iter()
		.map(|e| {
			let head =
				format!("<!-- SPDX-FileCopyrightText: 2026 Sorbet AI -->\n<!-- SPDX-License-Identifier: Apache-2.0 -->\n# {}\n\n", e.name);
			(dir.join("engines").join(format!("{}.md", e.name)), engine_section(e), head, "\n\n## How it works\n\n(to be written)\n")
		})
		.collect();
	pages.push((dir.join("README.md"), index_section(), "# awva documentation\n\n".into(), "\n"));
	let mut stale = false;
	for (path, generated, head, tail) in &pages {
		match process(path, generated, head, tail, check) {
			Ok(s) => stale |= s,
			Err(e) => {
				eprintln!("awva_docs: {e}");
				return ExitCode::from(2);
			}
		}
	}
	if check && stale { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
