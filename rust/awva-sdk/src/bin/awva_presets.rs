// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_presets: the factory presets as files, and a preset file as its reader understands it.
//!
//! Usage:
//!   awva_presets export <dir>   every engine's factory presets, as its component saves them, into
//!                               <dir>/<engine>/<NN>-<name>.preset.json (presets/ in the repository:
//!                               the same bytes, awva_sdk::presets)
//!   awva_presets show <file>    a preset file read and written again (awva-preset/1, the reader
//!                               every component and host has: awva_component::preset)
//! Exit 1: a file that isn't a preset; 2: bad arguments or a file that can't be read or written.
use std::path::Path;
use std::process::ExitCode;

use awva_component::preset::{self, Error, Preset};
use awva_sdk::engines::LINKED;
use awva_sdk::presets::factory_files;

fn export(dir: &Path) -> Result<(), String> {
	let mut n = 0;
	for e in LINKED {
		let files = factory_files(e.component());
		if files.is_empty() {
			continue;
		}
		let d = dir.join(e.name);
		std::fs::create_dir_all(&d).map_err(|err| format!("cannot make {}: {err}", d.display()))?;
		for (name, bytes) in &files {
			let f = d.join(name);
			std::fs::write(&f, bytes).map_err(|err| format!("cannot write {}: {err}", f.display()))?;
		}
		n += files.len();
	}
	println!("{n} preset files in {}", dir.display());
	Ok(())
}

fn show(file: &Path) -> ExitCode {
	let Ok(json) = std::fs::read(file) else {
		eprintln!("awva_presets: cannot read {}", file.display());
		return ExitCode::from(2);
	};
	let mut p = Box::new(Preset::new());
	match preset::read(&json, &mut p) {
		Error::None => {}
		e => {
			eprintln!("{}: {}", file.display(), preset::error_name(e).to_string_lossy());
			return ExitCode::from(1);
		}
	}
	let mut out = vec![0u8; 64 << 10]; // (a preset's capacities are the format's: it always fits)
	let n = preset::write(&p, &mut out);
	print!("{}", String::from_utf8_lossy(&out[..n]));
	ExitCode::SUCCESS
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
		["export", dir] => export(Path::new(dir)).map_or_else(
			|e| {
				eprintln!("awva_presets: {e}");
				ExitCode::from(2)
			},
			|()| ExitCode::SUCCESS,
		),
		["show", file] => show(Path::new(file)),
		_ => {
			eprintln!("usage: awva_presets export <dir> | show <file>");
			ExitCode::from(2)
		}
	}
}
