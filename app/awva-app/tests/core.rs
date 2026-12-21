// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The UI's side of the core, against the real core (awva-core) on the built-in engines the plugins'
// build makes (plugins/build/app/engines: plugins/build.sh app; AWVA_BUILTIN another folder): the null
// sink (a fake output list) and no MIDI ports, so it opens no device. The core is one per process, so
// the checks run in order in one test.
//   cargo test -p awva-app --test core -- --ignored write_fixtures    the screenshots' data
//                                                                     (fixtures/) from the real core
use std::path::PathBuf;
use std::time::Duration;

use awva_app::core::{Backend, Bus, Core, Options, Status, StreamState, Theme};
use serde_json::json;

fn builtin() -> PathBuf {
	match std::env::var_os("AWVA_BUILTIN").filter(|p| !p.is_empty()) {
		Some(p) => PathBuf::from(p),
		None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/build/app/engines"),
	}
}

fn start(engines_dir: &std::path::Path) -> Core {
	let builtin = builtin();
	assert!(builtin.is_dir(), "{}: no built-in engines (plugins/build.sh app, or AWVA_BUILTIN)", builtin.display());
	Core::start(&Options::from_json(&json!({
		"no_audio": true,
		"midi": false,
		"builtin_dir": builtin,
		"engines_dir": engines_dir,
		// (the packages' images: a folder of the test's, removed with it)
		"images_dir": engines_dir.join("images"),
		"simulate_devices": [
			{"id": "spk", "name": "Speakers", "bus": "builtin"},
			{"id": "buds", "name": "Buds", "bus": "bluetooth"},
		],
	})))
	.expect("the core started")
}

fn wait_for(core: &mut Core, ok: impl Fn(&Status) -> bool) -> Status {
	for _ in 0..100 {
		let s = core.status();
		if ok(&s) {
			return s;
		}
		std::thread::sleep(Duration::from_millis(20));
	}
	core.status()
}

fn none_dir(name: &str) -> PathBuf {
	let d = std::env::temp_dir().join(format!("awva-{name}-{}", std::process::id()));
	std::fs::create_dir_all(&d).expect("a folder");
	d
}

#[test]
fn the_core_as_the_screen_sees_it() {
	let none = none_dir("ui");
	let mut c = start(&none);
	// (the core through the screen's interface; ump(), for the tests, is the core's own)
	macro_rules! core {
		() => {
			(&mut c as &mut dyn Backend)
		};
	}

	// the catalog lists the built-in engines, every one playable
	let engines = core!().catalog();
	assert!(engines.len() >= 9, "{} engines", engines.len());
	assert!(engines.iter().all(|e| e.builtin && e.ok));
	for id in ["va", "bowed", "brass"] {
		assert!(engines.iter().any(|e| e.id == id), "no {id}");
	}
	assert_eq!(core!().audio().state, StreamState::Null);

	// an engine plays, with its presets and heroes
	assert!(core!().select_engine("builtin:va").is_ok());
	let s = core!().sound().expect("a sound");
	assert_eq!(s.engine.title, "Virtual Analog");
	assert!(!s.presets.is_empty());
	assert!(!s.heroes.is_empty());
	assert_eq!(s.params.last().expect("a parameter").name, "output");
	let refused = core!().select_engine("builtin:nosuch");
	assert!(refused.as_ref().is_err_and(|e| e.contains("no such engine")), "{refused:?}");

	// a preset changes the values; the generation tells the UI to read them again
	core!().select_engine("builtin:va").expect("it plays");
	let g0 = core!().status().generation;
	assert!(core!().select_preset(1).is_ok());
	let st = wait_for(&mut c, |s| s.generation != g0);
	assert_ne!(st.generation, g0);
	assert_eq!(core!().sound().expect("a sound").preset, 1);

	// a parameter set reaches the engine
	let s = core!().sound().expect("a sound");
	let i = s.heroes[0];
	let p = &s.params[i];
	let v = p.min + (p.max - p.min) * 0.25;
	core!().set_param(i, v).expect("the parameter set");
	std::thread::sleep(Duration::from_millis(100));
	let got = core!().sound().expect("a sound").params[i].value;
	let tol = (p.max - p.min) * 1e-3 + if p.kind != 0 { 0.5 } else { 0.0 };
	assert!((got - v).abs() <= tol, "{got} for {v}");

	// an MPE note sounds, through the safety chain, and the master level is the core's
	core!().set_master_db(0.0).expect("the level set");
	// (an MPE note on member channel 2: bend centre, Note On, pressure, then off)
	c.ump(&[0x20E10040, 0x20913C64, 0x20D15000]);
	let s = wait_for(&mut c, |s| s.peak_l > 0.01);
	assert!(s.peak_l > 0.01, "silent: {}", s.peak_l);
	assert!(s.peak_l <= 0.8913, "past the limiter's ceiling: {}", s.peak_l);
	assert!(s.midi_events >= 3);
	assert_eq!(s.master_db, 0.0);
	c.ump(&[0x20813C40]);
	core!().set_master_db(-60.0).expect("the level set");
	assert_eq!(core!().status().master_db, -60.0);

	// the outputs listed, one chosen, an unknown one refused
	let d = core!().audio_devices();
	assert_eq!(d.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Speakers", "Buds"]);
	assert!(d[0].is_default);
	assert_eq!(d[1].bus, Bus::BLUETOOTH);
	assert!(core!().set_audio_device("buds").is_ok());
	assert_eq!(core!().audio().device, "Buds");
	assert_eq!(core!().audio().chosen, "buds");
	assert!(core!().set_audio_device("nosuch").is_err());
	assert!(core!().set_audio_device("").is_ok());
	assert_eq!(core!().audio().device, "Speakers");

	// settings round trip
	core!().set_theme(Theme::Dark);
	assert_eq!(core!().theme(), Theme::Dark);

	core!().stop();
	let _ = std::fs::remove_dir_all(none);
}

fn pretty<T: serde::Serialize>(v: &T) -> String {
	serde_json::to_string_pretty(v).expect("JSON") + "\n"
}

/// the screenshots' data: the catalog and two sounds, as the real core gives them
#[test]
#[ignore]
fn write_fixtures() {
	let none = none_dir("fixtures");
	let mut core = start(&none);
	let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
	std::fs::write(out.join("catalog.json"), pretty(&core.catalog())).expect("written");
	for (key, preset) in [("builtin:bowed", 2), ("builtin:va", 1)] {
		core.select_engine(key).expect("it plays");
		core.select_preset(preset).expect("its preset");
		// (the audio thread applies it)
		std::thread::sleep(Duration::from_millis(100));
		let name = format!("sound_{}.json", key.split(':').nth(1).expect("an id"));
		std::fs::write(out.join(name), pretty(&core.sound().expect("a sound"))).expect("written");
	}
	core.stop();
	let _ = std::fs::remove_dir_all(none);
}
