// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A core keeps files of the user's only in the data folder it is given (Options::data_dir; the
// app's own runs): started as the CLI, the smoke runs and the tests start it (with an images folder
// of their own, Options::images_dir), it writes nothing into the user's folders and removes nothing
// of them (awva's cache, filled: a copy of an image no package has, another file), whatever it is
// asked to do (an engine, a preset, the level, an effect, the theme, an output with glitches to
// log). The user's folders are this test's own: APPDATA, LOCALAPPDATA, HOME and XDG_* point into a
// scratch folder, set before anything reads them (the one test of this binary: no other thread
// reads the environment meanwhile).
use std::path::{Path, PathBuf};
use std::time::Duration;

use awva_core::awva_host::fx;
use awva_core::awva_host::load::LIBRARY_SUFFIX;
use awva_core::{Core, Options, Theme};
use awva_desktop::paths;

fn files_under(d: &Path, out: &mut Vec<PathBuf>) {
	for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
		let p = e.path();
		if p.is_dir() {
			files_under(&p, out);
		} else {
			out.push(p);
		}
	}
}

#[test]
fn a_core_without_a_data_folder_writes_nothing_of_the_users() {
	let builtin = match std::env::var_os("AWVA_BUILTIN").filter(|p| !p.is_empty()) {
		Some(p) => PathBuf::from(p),
		None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/build/app/engines"),
	};
	let scratch = std::env::temp_dir().join(format!("awva-no-user-files-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&scratch);
	let home = scratch.join("home");
	std::fs::create_dir_all(&home).expect("a folder");
	for k in ["APPDATA", "LOCALAPPDATA", "HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
		// SAFETY: no other thread runs yet that reads the environment (this binary's one test)
		unsafe { std::env::set_var(k, &home) };
	}
	// awva's cache as the user's app left it: a copy of an image (no package has it here) and another file
	let cache = paths::images_dir();
	assert!(cache.starts_with(&home), "the cache is this test's: {}", cache.display());
	std::fs::create_dir_all(&cache).expect("a folder");
	let mut kept = vec![cache.join(format!("00000000-12{LIBRARY_SUFFIX}")), cache.join("notes.txt")];
	for f in &kept {
		std::fs::write(f, b"the user's").expect("written");
	}
	let mut core = Core::start(&Options::from_json(&serde_json::json!({
		"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"),
		"images_dir": scratch.join("images"), "simulate_bus": "usb", "simulate_wake_ms": 20,
	})))
	.expect("the core starts");
	core.select_engine("builtin:va").expect("va plays");
	core.select_preset(1).expect("a preset");
	core.set_master_db(-20.0).expect("the level set");
	core.set_fx(fx::named("bypass").expect("bypass"), 1.0).expect("an effect set");
	core.set_theme(Theme::Dark);
	std::thread::sleep(Duration::from_millis(500)); // (an endpoint waking every 20 ms: glitches to log)
	let lat = core.latency();
	core.midi_refresh();
	core.stop();
	let mut files = Vec::new();
	files_under(&home, &mut files);
	files.sort();
	kept.sort();
	let intact = kept.iter().all(|f| std::fs::read(f).is_ok_and(|b| b == b"the user's"));
	let _ = std::fs::remove_dir_all(&scratch);
	assert!(lat.glitches > 0, "glitches to log: {}", lat.glitches);
	assert!(files == kept && intact, "nothing of the user's written or removed: {files:?}");
}
