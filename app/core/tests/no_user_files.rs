// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A core keeps files of the user's only in the data folder it is given (Options::data_dir; the
// app's own runs): started as the CLI, the smoke runs and the tests start it, it writes nothing into
// the user's folders, whatever it is asked to do (an engine, a preset, the level, an effect, the
// theme, an output with glitches to log). The user's folders are this test's own: APPDATA,
// LOCALAPPDATA, HOME and XDG_* point into a scratch folder, set before anything reads them (the one
// test of this binary: no other thread reads the environment meanwhile).
use std::path::{Path, PathBuf};
use std::time::Duration;

use awva_core::awva_host::fx;
use awva_core::{Core, Options, Theme};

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
	let mut core = Core::start(&Options::from_json(&serde_json::json!({
		"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"),
		"simulate_bus": "usb", "simulate_wake_ms": 20,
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
	let mut written = Vec::new();
	files_under(&home, &mut written);
	let _ = std::fs::remove_dir_all(&scratch);
	assert!(lat.glitches > 0 && written.is_empty(), "nothing of the user's written ({} glitches): {written:?}", lat.glitches);
}
