// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core's own checks (no audio device, no MIDI port), on the built-in engines the plugins' build
// makes (plugins/build/app/engines: plugins/build.sh app; AWVA_BUILTIN another folder), through its
// public API and awva-host's (the safety chain, the player and the MIDI setup it replays are
// awva-host's own tests; the spreading of a burst over the steps the core's unit test):
//   - ioquay's own self-test (the policy, glitches and sessions on null devices and fake endpoints)
//   - packages (.awvapkg, awva-package/2): an image package, a presets-only package, and broken
//     ones (another awva, another computer, no such engine, a damaged section, the old format),
//     each listed as the README says; one written or removed while the core runs (scanned off the UI
//     thread), or rewritten while it plays
//   - exclusive mode's Windows volume (simulated) measures as shared at that volume
//   - a Bluetooth endpoint's buffer raised on its late wake-ups, kept for the next start
//   - the output chosen, on a fake endpoint list: listed with its bus, kept, missing at the start
//     (the default plays, a line says so), a switch faded in at -12 dB at most, the buffer its bus allows
//   - an audio thread that takes no commands: an engine chosen then is refused, the one playing kept
//   - the engine at the rate its stream opened at (outputs at their rates): its pitch; a switch to
//     another rate while it plays, a note at once; a rate it doesn't take refused, the sound playing
//     on; no restart counted as an xrun
//   - the controller's MPE setup kept over a Panic and a rate change
//   - a MIDI ring that overflows leaves no note hanging
//   - the sound kept between starts: its preset by name; an engine gone at the start not forgotten
//   - the data folder held by one process; settings that can't be written said in the status
// The core is one per process: the checks that start it run in order, in one test.
use std::path::{Path, PathBuf};
use std::time::Duration;

use awva_core::awva_host::load::{self, AWVA_COMMIT, LIBRARY_SUFFIX, host_tag};
use awva_core::awva_host::safety::MASTER_MIN_DB;
use awva_core::awva_host::{Catalog, Component, Folders, Instance, fx, text};
use awva_core::awva_host::{LoadError, Refused};
use awva_core::{AudioMode, Bus, Core, Error, Learned, Options, Theme};
use awva_package::{BOARD_TAG, Image, Manifest, ModuleHeader, Package, crc32};
use serde_json::Value;

fn builtin() -> PathBuf {
	match std::env::var_os("AWVA_BUILTIN").filter(|p| !p.is_empty()) {
		Some(p) => PathBuf::from(p),
		None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/build/app/engines"),
	}
}

fn engine(id: &str) -> Component {
	let p = builtin().join(format!("{id}{LIBRARY_SUFFIX}"));
	load::library(&p).unwrap_or_else(|e| panic!("{}: {e} (plugins/build.sh app, or AWVA_BUILTIN)", p.display()))
}

/// a file's bytes (the test fails without them)
fn read(path: &Path) -> Vec<u8> {
	std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// the settings the core wrote (JSON; Null: none)
fn saved(path: &Path) -> Value {
	std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

fn scratch(name: &str) -> PathBuf {
	let d = std::env::temp_dir().join(format!("awva-core-{name}-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&d);
	std::fs::create_dir_all(&d).expect("a folder");
	d
}

fn start(o: Value) -> Core {
	Core::start(&Options::from_json(&o)).expect("the core starts")
}

// --- packages ----------------------------------------------------------------------------------------

/// an .awvapkg (awva-package/2), written here with the packager's writer: the manifest, an image
/// for each (tag, library) given, the presets (tag, text)
fn write_awvapkg(out: &Path, manifest: &Manifest, images: &[(&str, &Path)], presets: &[(&str, &str)]) {
	let libs: Vec<Vec<u8>> = images.iter().map(|(_, path)| read(path)).collect();
	let mut imgs = Vec::new();
	for ((tag, path), lib) in images.iter().zip(&libs) {
		let c = load::library(path).expect("a component");
		let d = c.desc();
		let header = ModuleHeader {
			abi: d.abi,
			// (the board's image tag is its arch's, "armv7em")
			arch: if *tag == BOARD_TAG { "armv7em".into() } else { tag.to_string() },
			toolchain: "core_checks".into(),
			hot_bytes: d.hot_bytes,
			stream_bytes: d.stream_bytes,
			bulk_bytes: d.bulk_bytes,
			max_voices: d.max_voices,
			channels: d.channels,
			colour: d.colour,
			schema_hash: d.schema_hash,
			// (the manifest's: an image of another engine is the loader's to find)
			id: manifest.id.clone(),
			uid: text(d.uid).into(),
			version: c.version().into(),
			..Default::default()
		};
		imgs.push((*tag, Image { header, relocs: Vec::new(), code: lib }));
	}
	let imgs: Vec<(&str, &Image)> = imgs.iter().map(|(t, i)| (*t, i)).collect();
	let presets: Vec<(&str, &[u8])> = presets.iter().map(|(t, p)| (*t, p.as_bytes())).collect();
	std::fs::write(out, Package::write(manifest, &imgs, &presets).expect("a package")).expect("written");
}

/// a package's manifest: its label, its engine, the awva commit its images are built on ("": none)
fn manifest(label: &str, id: &str, awva: &str) -> Manifest {
	Manifest { label: label.into(), id: id.into(), awva: (!awva.is_empty()).then(|| awva.into()), engine: Vec::new() }
}

fn package_checks(builtin: &Path, scratch: &Path) {
	let root = scratch.join("engines");
	std::fs::create_dir_all(&root).expect("a folder");
	let lib = builtin.join(format!("va{LIBRARY_SUFFIX}"));
	// a preset of va, written by the component itself; and va's factory preset 0 as its file (as a
	// package's image carries its presets/<id> files)
	let c = engine("va");
	let mut inst = Instance::new(c, 48000, 10).expect("48 kHz");
	inst.set_param(0, c.params()[0].min);
	let preset = String::from_utf8(inst.save_preset("Package Sound")).expect("text");
	inst.set_preset(0);
	let factory0 = String::from_utf8(inst.save_preset(text(c.presets()[0].name))).expect("text");
	let pin = AWVA_COMMIT;
	let lib = lib.as_path();
	let tag = host_tag();
	let tag = tag.as_str();
	// a library package: the built-in va as a package, its preset and another engine's
	write_awvapkg(
		&root.join("va-test.awvapkg"),
		&manifest("va test (fit)", "va", &pin[..7]),
		&[(tag, lib)],
		&[
			("00-factory", &factory0),
			("01-package-sound", &preset),
			("02-not-va", "{\"format\": \"awva-preset/1\", \"engine\": \"bowed\", \"params\": {}}"),
		],
	);
	// a presets-only package for the built-in va, and one whose file name comes after the library
	// package's (it binds to the built-in all the same, never to another package's library)
	write_awvapkg(&root.join("va-fit.awvapkg"), &manifest("va fit v1", "va", ""), &[], &[("01-fit", &preset)]);
	write_awvapkg(&root.join("va-zfit.awvapkg"), &manifest("va fit v2", "va", ""), &[], &[("01-fit", &preset)]);
	// refused ones
	write_awvapkg(&root.join("broken-base.awvapkg"), &manifest("old base", "va", "1726a05"), &[(tag, lib)], &[]);
	write_awvapkg(&root.join("broken-target.awvapkg"), &manifest("another computer", "va", pin), &[("armv7em-fpv5-d16-softfp", lib)], &[]);
	write_awvapkg(&root.join("broken-engine.awvapkg"), &manifest("no engine", "nosuchengine", ""), &[], &[("01-fit", &preset)]);
	write_awvapkg(&root.join("broken-crc.awvapkg"), &manifest("damaged", "va", pin), &[(tag, lib)], &[]);
	let mut b = read(&root.join("broken-crc.awvapkg"));
	let mid = b.len() / 2;
	b[mid] ^= 0x5a; // (a byte of the image)
	std::fs::write(root.join("broken-crc.awvapkg"), &b).expect("written");
	std::fs::write(root.join("broken-format.awvapkg"), b"{\"format\": \"awva-package/1\"}").expect("written");
	// an image of va (a byte longer: a copy of its own) in a package that says it is sine
	let other = scratch.join(format!("va-other{LIBRARY_SUFFIX}"));
	let mut b = read(lib);
	b.push(0);
	std::fs::write(&other, &b).expect("written");
	let other_copy = format!("{:08x}-{}{LIBRARY_SUFFIX}", crc32(0, &b), b.len());
	write_awvapkg(&root.join("broken-id.awvapkg"), &manifest("not sine", "sine", pin), &[(tag, &other)], &[]);

	// (a copy of an image no package has any more: removed by the scan)
	let images = &scratch.join("images");
	let folders = Folders::new(builtin, &root, images);
	let stale = images.join(format!("00000000-0{LIBRARY_SUFFIX}"));
	std::fs::create_dir_all(images).expect("a folder");
	std::fs::write(&stale, b"an old image").expect("written");
	let cat = Catalog::scan(&folders);
	let va = cat.find("builtin:va").expect("the built-in va");
	let va_c = *va.component.as_ref().expect("the built-in va plays");
	assert!(va.label == "built in", "the built-in va is listed, built in");
	let pa = cat.find("package:va-test").expect("the package");
	let pa_c = pa.component.clone().unwrap_or_else(|e| panic!("the package plays: {e}"));
	assert!(pa.label == "va test (fit)" && pa_c != va_c, "an .awvapkg's image for this computer loads from its own copy, under its label");
	assert!(
		pa.presets.len() == pa_c.desc().num_presets as usize + 1
			&& pa.presets.last().expect("one").name() == "Package Sound"
			&& pa.refused.len() == 1,
		"its factory presets, then its preset sections by title (a factory preset's own file listed once); another engine's preset refused"
	);
	let pb = cat.find("package:va-fit").expect("listed");
	assert!(
		pb.component == Ok(va_c) && pb.presets.len() == 1 && pb.label == "va fit v1",
		"a presets-only package plays the built-in engine with its presets"
	);
	let pz = cat.find("package:va-zfit").expect("listed");
	assert!(
		pz.component == Ok(va_c) && pz.presets.len() == 1,
		"a presets-only package after a library package of its engine binds to the built-in"
	);
	let e = cat.find("package:broken-base").expect("listed");
	assert!(
		matches!(&e.component, Err(Refused::Load(LoadError::Awva(base))) if base == "1726a05"),
		"an image built on another awva is refused unloaded: {:?}",
		e.component
	);
	let e = cat.find("package:broken-id").expect("listed");
	assert!(
		matches!(&e.component, Err(Refused::Load(LoadError::Id { image, manifest })) if image == "va" && manifest == "sine")
			&& !images.join(&other_copy).exists(),
		"an image of another engine than its manifest's is refused, its library closed: its copy removed by the scan ({:?})",
		e.component
	);
	for k in ["package:broken-target", "package:broken-engine", "package:broken-crc", "package:broken-format"] {
		let e = cat.find(k).expect("listed");
		let why = e.component.as_ref().expect_err("refused");
		println!("ok   packages: {k} is refused: {why}");
	}
	// a rescan: the package's library is the one loaded, from the one copy of its image
	let lib_bytes = read(lib);
	let copy = images.join(format!("{:08x}-{}{LIBRARY_SUFFIX}", crc32(0, &lib_bytes), lib_bytes.len()));
	let after_copy = std::fs::read(&copy).ok();
	let cat = Catalog::scan(&folders);
	assert!(
		cat.find("package:va-test").is_some_and(|p| p.component == Ok(pa_c))
			&& after_copy.as_deref() == Some(lib_bytes.as_slice())
			&& !stale.exists(),
		"a rescan reuses the package's library, its image copied once by its content; an old copy is removed"
	);

	// the core on this folder: the package plays, its preset selects
	let mut core = start(
		serde_json::json!({"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": root, "images_dir": scratch.join("images")}),
	);
	assert!(core.select_engine("package:va-fit").is_ok(), "the core plays a presets-only package");
	let s = core.sound().expect("a sound");
	assert!(s.preset == 0 && !s.heroes.is_empty(), "the sound: its preset and heroes");
	assert_eq!(
		core.select_engine("package:broken-engine"),
		Err(Error::NoEngine("package:broken-engine".into())),
		"a refused package can't be played, and says why"
	);

	// a big package (32 MB) written while the core runs: the refresh returns before it is scanned
	// (the scan runs off the UI thread), and the catalog has it when the status says so
	let big = format!("{}{}}}", &preset[..preset.rfind('}').expect("an object")], " ".repeat(32 << 20));
	write_awvapkg(&root.join("big.awvapkg"), &manifest("big", "va", ""), &[], &[("01-big", &big)]);
	let g = core.status().catalog;
	let t = std::time::Instant::now();
	core.midi_refresh();
	let (took, before) = (t.elapsed(), core.status().catalog);
	for _ in 0..1000 {
		if core.status().catalog != g {
			break;
		}
		std::thread::sleep(Duration::from_millis(5));
	}
	assert!(
		before == g && core.catalog().iter().any(|e| e.key == "package:big" && e.ok),
		"a refresh doesn't wait for the scan ({took:?}), its catalog in when done"
	);
	std::fs::remove_file(root.join("big.awvapkg")).expect("removed");
	refreshed(&mut core);

	// a package written while the core runs: listed at the next refresh, by itself; one being
	// written (<name>.awvapkg.tmp), or anything else that is no package of the folder's, changes
	// nothing (no scan)
	let g0 = core.status().catalog;
	let tmp = root.join("va-iter9.awvapkg.tmp");
	write_awvapkg(&tmp, &manifest("half written", "va", ""), &[], &[("01-fit", &preset)]);
	std::fs::create_dir_all(root.join("unzipped")).expect("a folder");
	std::fs::write(root.join("unzipped/notes.awvapkg"), b"below the folder").expect("written");
	core.midi_refresh();
	std::thread::sleep(Duration::from_millis(200));
	core.midi_refresh();
	assert!(
		core.status().catalog == g0 && !core.catalog().iter().any(|e| e.label == "half written"),
		"a package being written (.tmp), or a file below the folder, isn't listed and makes no scan"
	);
	std::fs::rename(&tmp, root.join("va-iter9.awvapkg")).expect("renamed");
	refreshed(&mut core);
	assert!(
		core.catalog().iter().any(|e| e.key == "package:va-iter9") && core.status().catalog != g0,
		"a package that appears while the core runs is listed at the next refresh, and the UI is told"
	);
	// the package playing, its file removed: it keeps playing, the sound still there
	assert!(core.select_engine("package:va-iter9").is_ok(), "the new package plays");
	std::fs::remove_file(root.join("va-iter9.awvapkg")).expect("removed");
	refreshed(&mut core);
	assert_eq!(
		core.sound().expect("a sound").engine.key,
		"package:va-iter9",
		"a package removed while it plays keeps playing (its entry kept)"
	);
	// a package rewritten while it plays (another engine's image, then a half-written file): the sound
	// is still the one chosen, its presets its own engine's; choosing it again plays the new one
	let sine_lib = builtin.join(format!("sine{LIBRARY_SUFFIX}"));
	write_awvapkg(&root.join("swap.awvapkg"), &manifest("swap v1", "va", pin), &[(tag, lib)], &[]);
	refreshed(&mut core);
	core.select_engine("package:swap").expect("v1 plays");
	let n = core.sound().expect("a sound").presets.len();
	core.select_preset(n as i32 - 1).expect("its last preset");
	let v1 = core.sound().expect("a sound");
	write_awvapkg(&root.join("swap.awvapkg"), &manifest("swap v2", "sine", pin), &[(tag, &sine_lib)], &[]);
	refreshed(&mut core);
	let s = core.sound().expect("a sound");
	assert!(
		s.engine.id == "va" && s.presets == v1.presets && s.preset == v1.preset && core.select_preset(s.preset).is_ok(),
		"a package rewritten while it plays: the sound is still v1's, with v1's presets: {} {:?}",
		s.engine.id,
		s.presets.iter().map(|p| &p.name).collect::<Vec<_>>()
	);
	std::fs::write(root.join("swap.awvapkg"), b"AWVA half written").expect("written");
	refreshed(&mut core);
	let s = core.sound().expect("a sound");
	assert!(s.presets == v1.presets && s.preset == v1.preset, "a package half written while it plays: the sound as it was");
	write_awvapkg(&root.join("swap.awvapkg"), &manifest("swap v2", "sine", pin), &[(tag, &sine_lib)], &[]);
	refreshed(&mut core);
	core.select_engine("package:swap").expect("v2 plays");
	assert_eq!(core.sound().expect("a sound").engine.id, "sine", "chosen again: the package as it is now");
	core.stop();
}

/// the packages folder changed: the refresh scans it again; the new catalog in when the status says so
fn refreshed(core: &mut Core) {
	let g = core.status().catalog;
	core.midi_refresh();
	for _ in 0..1000 {
		if core.status().catalog != g {
			return;
		}
		std::thread::sleep(Duration::from_millis(5));
	}
	panic!("no new catalog after a refresh");
}

/// exclusive mode's Windows volume (the null sink simulating it) against shared at that volume: a held
/// sine note through the live path, the tapped level (shared: the mixer's volume comes after the tap).
/// The level is the rms over whole cycles of the note: from the first rising zero crossing of the last
/// half second to the last one (a part cycle at the ends, and where the window falls, would move it).
fn held_note_rms(builtin: &Path, scratch: &Path, sim_db: Option<f64>, name: &str) -> f64 {
	let wav = scratch.join(name);
	let mut o = serde_json::json!({"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"), "probe_wav": wav});
	if let Some(db) = sim_db {
		o["simulate_volume_db"] = db.into();
	}
	let mut core = start(o);
	core.select_engine("builtin:sine").expect("sine plays");
	// (the master effects bypassed, a held sine is a sine: their chorus and plate would move the
	// level with where the note falls against their LFOs)
	core.set_fx(fx::named("bypass").expect("bypass"), 1.0).expect("the effects bypassed");
	core.set_master_db(-6.0).expect("the level set");
	core.ump(&[0x4090_3c00, 0xc000_0000]); // (MIDI 2.0 Note On, key 60)
	std::thread::sleep(Duration::from_millis(1500));
	core.stop();
	let d = read(&wav);
	assert!(d.len() >= 44 + 8 * 24000, "a probe of {} bytes", d.len());
	let s: Vec<f32> = d[44..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
	let frames = s.len() / 2;
	let (mut first, mut last) = (0, 0);
	for i in frames - 24000 + 1..frames {
		if s[2 * (i - 1)] < 0.0 && s[2 * i] >= 0.0 {
			if first == 0 {
				first = i;
			}
			last = i;
		}
	}
	assert!(last > first, "the note's cycles");
	let sq: f64 = (first..last).map(|i| s[2 * i] as f64 * s[2 * i] as f64).sum();
	(sq / (last - first) as f64).sqrt()
}

fn exclusive_volume_checks(builtin: &Path, scratch: &Path) {
	let shared = held_note_rms(builtin, scratch, None, "shared.wav");
	let excl = held_note_rms(builtin, scratch, Some(-10.46), "exclusive.wav");
	let diff = 20.0 * (excl / shared).log10();
	// (the measure's own error: under 0.0008 dB)
	assert!(
		shared > 1e-3 && (diff + 10.46).abs() < 0.002,
		"exclusive at -10.46 dB measures as shared at that volume: {:.4} dB apart",
		diff + 10.46
	);
}

/// the null sink as a fake endpoint on a bus, waking at most every wake_ms; exclusive at 144 frames
/// asked for; the audio state and its latency figures after a second
fn fake_endpoint(
	builtin: &Path,
	scratch: &Path,
	bus: &str,
	wake_ms: i32,
	data: &Path,
	ask: bool,
) -> (awva_core::AudioInfo, awva_core::LatencyInfo) {
	let mut core = start(serde_json::json!({
		"no_audio": true, "midi": false, "data_dir": data, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"),
		"simulate_bus": bus, "simulate_wake_ms": wake_ms,
	}));
	core.select_engine("builtin:sine").expect("sine plays");
	if ask {
		let _ = core.set_audio_mode(AudioMode::Exclusive, Some(144));
	}
	std::thread::sleep(Duration::from_millis(1000));
	let lat = core.latency();
	let a = core.audio();
	core.stop();
	(a, lat)
}

fn bluetooth_checks(builtin: &Path, scratch: &Path) {
	let data = scratch.join("bt");
	let settings = data.join("settings.json");
	let _ = std::fs::remove_file(&settings);
	// a Bluetooth endpoint waking every 20 ms: 480 frames (10 ms) come late, 960 (20 ms) play
	let (a, lat) = fake_endpoint(builtin, scratch, "bluetooth", 20, &data, true);
	assert!(
		a.mode == AudioMode::Exclusive
			&& a.buffer == 960
			&& lat.buffer_frames == 960
			&& a.learned == Learned::Frames(960)
			&& a.bus == Bus::BLUETOOTH
			&& a.message.is_empty()
			&& lat.recoveries == 1,
		"Bluetooth, wakes every 20 ms: {a:?} {lat:?}"
	);
	let saved = saved(&settings);
	assert_eq!(
		saved["learned"]["fake-endpoint"],
		serde_json::to_value(Learned::Frames(960)).expect("JSON"),
		"the buffer it sustains is kept in the settings: {saved}"
	);
	// the next start: at 960 at once, no glitch
	let (b, lat) = fake_endpoint(builtin, scratch, "bluetooth", 20, &data, false);
	assert!(b.mode == AudioMode::Exclusive && b.buffer == 960 && lat.glitches == 0, "the next start plays at 960 at once: {b:?} {lat:?}");
	// one waking every 40 ms: no buffer up to twice its period plays: shared, with the notice
	let _ = std::fs::remove_file(&settings);
	let (c, _) = fake_endpoint(builtin, scratch, "bluetooth", 40, &data, true);
	assert!(
		c.mode == AudioMode::Shared
			&& c.wanted == AudioMode::Exclusive
			&& c.buffer == 480
			&& c.learned == Learned::SharedOnly
			&& c.message == "Bluetooth output: exclusive mode glitched up to 960 frames, playing shared",
		"Bluetooth, wakes every 40 ms: {c:?}"
	);
	let saved = self::saved(&settings);
	assert_eq!(
		saved["learned"]["fake-endpoint"],
		serde_json::to_value(Learned::SharedOnly).expect("JSON"),
		"shared only is kept in the settings: {saved}"
	);
	// a USB endpoint waking every 20 ms: exactly as asked (144 frames), its glitches counted, nothing raised
	let _ = std::fs::remove_file(&settings);
	let (d, lat) = fake_endpoint(builtin, scratch, "usb", 20, &data, true);
	assert!(
		d.mode == AudioMode::Exclusive
			&& d.buffer == 144
			&& lat.glitches > 10
			&& lat.recoveries == 0
			&& d.learned == Learned::Nothing
			&& d.message.is_empty(),
		"USB, wakes every 20 ms: {d:?} {lat:?}"
	);
	let _ = std::fs::remove_file(&settings);
}

/// the output chosen (a fake endpoint list: no device opened): listed with its bus; the choice kept
/// for the next start; a missing one plays the default and says so; a switch opens the stream again
/// on the new output, faded in at -12 dB at most, its buffer as that output's bus allows
fn output_device_checks(builtin: &Path, scratch: &Path) {
	let data = scratch.join("device");
	let settings = data.join("settings.json");
	let _ = std::fs::remove_file(&settings);
	let list = serde_json::json!([{"id": "speakers", "name": "Speakers", "bus": "builtin"}, {"id": "usb-dac", "name": "USB DAC", "bus": "usb"}, {"id": "buds", "name": "Buds", "bus": "bluetooth"}]);
	let start_on = |devices: Value| {
		let mut c = start(serde_json::json!({
			"no_audio": true, "midi": false, "data_dir": data, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"), "simulate_devices": devices,
		}));
		c.select_engine("builtin:sine").expect("sine plays");
		c
	};
	let mut core = start_on(list);
	let d = core.audio_devices();
	let listed = d.len() == 3
		&& d[0].name == "Speakers"
		&& d[0].is_default
		&& d[1].bus == Bus::USB
		&& d[2].bus == Bus::BLUETOOTH
		&& !d[2].is_default;
	let a = core.audio();
	assert!(
		listed && a.device == "Speakers" && a.chosen.is_empty() && !a.missing,
		"every endpoint listed with its bus and the default; the default plays: {d:?} {a:?}"
	);
	core.set_master_db(0.0).expect("the level set");
	let _ = core.set_audio_mode(AudioMode::Exclusive, Some(144));
	let usb = core.set_audio_device("usb-dac").is_ok();
	let st = core.status();
	let a = core.audio();
	assert!(
		usb && a.device == "USB DAC" && a.bus == Bus::USB && a.mode == AudioMode::Exclusive && a.buffer == 144 && st.master_db == -12.0,
		"the USB DAC chosen plays exclusive at 144 frames, the level -12 dB: {a:?} {}",
		st.master_db
	);
	let bt = core.set_audio_device("buds").is_ok();
	let a = core.audio();
	assert!(
		bt && a.device == "Buds" && a.bus == Bus::BLUETOOTH && a.buffer == 480,
		"Bluetooth buds chosen: exclusive at the device's period at least: {a:?}"
	);
	assert!(core.set_audio_device("nosuch").is_err() && core.audio().device == "Buds", "an output not listed is refused");
	core.stop();
	assert_eq!(saved(&settings)["output_device"], "buds", "the choice is kept in the settings");
	// the next start, the buds gone: the default plays, and says so
	let mut core = start_on(serde_json::json!([{"id": "speakers", "name": "Speakers", "bus": "builtin"}]));
	let a = core.audio();
	assert!(
		a.device == "Speakers" && a.missing && a.chosen == "buds" && a.notice == "Buds isn't connected: playing the default",
		"the saved output missing at the start: {a:?}"
	);
	assert!(
		core.set_audio_device("").is_ok() && !core.audio().missing && core.audio().notice.is_empty(),
		"the system default chosen again"
	);
	core.stop();
	let _ = std::fs::remove_file(&settings);
}

/// the frequency of a probe's left channel over its last half second, in cycles per sample (rising
/// zero crossings, whole cycles)
fn cycles_per_sample(wav: &Path) -> f64 {
	let d = read(wav);
	let s: Vec<f32> = d[44..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
	let frames = s.len() / 2;
	let (mut first, mut last, mut n) = (0, 0, 0);
	for i in frames.saturating_sub(20000).max(1)..frames {
		if s[2 * (i - 1)] < 0.0 && s[2 * i] >= 0.0 {
			if first == 0 {
				first = i;
			} else {
				n += 1;
			}
			last = i;
		}
	}
	assert!(n > 10, "the note's cycles in {}", wav.display());
	n as f64 / (last - first) as f64
}

/// until the sound has a voice (at most 150 ms: a few periods)
fn sounds_at_once(core: &mut Core) -> bool {
	for _ in 0..15 {
		if core.status().voices > 0 {
			return true;
		}
		std::thread::sleep(Duration::from_millis(10));
	}
	false
}

/// the engine runs at the rate its stream opened at, read from the stream (a fake output list, each
/// output at its rate): a held A4 measures 440 Hz at the stream's rate; another output at another
/// rate chosen while it plays: the engine set to it, a note sounding at once; one at a rate the
/// engine doesn't take: refused, the output's state says why, the sound playing on without a
/// device (each output taking 100 ms to open; periods of 1024 frames: over twice a timer's
/// granularity). That a restart counts no xrun is core.rs's XrunClock's test: a count over a run of
/// real time also takes in the late callbacks of a loaded machine.
fn rate_checks(builtin: &Path, scratch: &Path) {
	let list = serde_json::json!([
		{"id": "spk", "name": "Speakers", "bus": "other", "rate": 44100},
		{"id": "dac", "name": "DAC", "bus": "usb", "rate": 96000},
		{"id": "hfp", "name": "Headset", "bus": "bluetooth", "rate": 8000},
	]);
	let wav = scratch.join("rates.wav");
	let o = |probe: bool| {
		let mut o = serde_json::json!({
			"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"), "simulate_devices": list,
			"simulate_open_ms": 100, "null_period": 1024,
		});
		if probe {
			o["probe_wav"] = wav.to_string_lossy().into_owned().into();
		}
		o
	};
	let mut core = start(o(true));
	core.select_engine("builtin:sine").expect("sine plays");
	core.set_fx(fx::named("bypass").expect("bypass"), 1.0).expect("the effects bypassed");
	core.ump(&[0x4090_4500, 0xc000_0000]); // (MIDI 2.0 Note On, A4)
	std::thread::sleep(Duration::from_millis(800));
	let rate = core.audio().rate as f64;
	core.stop();
	let hz = cycles_per_sample(&wav) * rate;
	assert!(rate == 44100.0 && (hz - 440.0).abs() < 1.0, "A4 at the stream's rate ({rate} Hz): {hz:.2} Hz");

	let mut core = start(o(false));
	core.select_engine("builtin:sine").expect("sine plays");
	std::thread::sleep(Duration::from_millis(1000));
	core.ump(&[0x4080_4500, 0]); // (a message placed a second into the stream)
	std::thread::sleep(Duration::from_millis(50));
	let dac = core.set_audio_device("dac");
	core.ump(&[0x4090_4500, 0xc000_0000]);
	assert!(
		dac.is_ok() && core.audio().rate == 96000 && sounds_at_once(&mut core),
		"another output at another rate: the engine set to it, a note sounding at once: {dac:?} {:?}",
		core.audio()
	);
	core.ump(&[0x4080_4500, 0]);
	std::thread::sleep(Duration::from_millis(200));
	let hfp = core.set_audio_device("hfp");
	let a = core.audio();
	core.ump(&[0x4090_4500, 0xc000_0000]);
	assert!(
		matches!(hfp, Err(Error::Effects(8000))) // (outside the effects' rates, so every engine's: checked first)
			&& a.state == awva_core::StreamState::Failed
			&& a.message.contains("8000 Hz")
			&& core.status().sample_rate == 96000
			&& sounds_at_once(&mut core),
		"an output at a rate the engine doesn't take: refused, said, the sound playing on: {hfp:?} {a:?}"
	);
	core.ump(&[0x4080_4500, 0]);
	let spk = core.set_audio_device("spk");
	let a = core.audio();
	assert!(spk.is_ok() && a.state == awva_core::StreamState::Null && a.rate == 44100, "back on an output it takes: {spk:?} {a:?}");
	core.stop();
}

/// the controller's MPE setup outlives a reset and a rate change: a bend range of 12 sent once,
/// then a Panic, or a switch to an output at another rate; a full bend up on A3 is then A4 (with the
/// default range, 48, it would be four octaves up)
fn setup_kept_checks(builtin: &Path, scratch: &Path) {
	let wav = scratch.join("setup.wav");
	for (what, then) in [("a Panic", None), ("a rate change", Some("dac"))] {
		let mut core = start(serde_json::json!({
			"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"), "probe_wav": wav,
			"simulate_devices": [{"id": "spk", "name": "Speakers", "bus": "other", "rate": 48000}, {"id": "dac", "name": "DAC", "bus": "usb", "rate": 44100}],
		}));
		core.select_engine("builtin:sine").expect("sine plays");
		core.set_fx(fx::named("bypass").expect("bypass"), 1.0).expect("the effects bypassed");
		// (member channel 2: RPN 0, the bend range, 12 semitones; the RPN closed)
		core.ump(&[0x20b1_6500, 0x20b1_6400, 0x20b1_060c, 0x20b1_657f, 0x20b1_647f]);
		std::thread::sleep(Duration::from_millis(50));
		match then {
			None => core.panic().expect("all notes off"),
			Some(id) => core.set_audio_device(id).expect("the DAC plays"),
		}
		core.ump(&[0x20e1_7f7f, 0x2091_3964]); // (the bend all the way up, then A3)
		std::thread::sleep(Duration::from_millis(800));
		let rate = core.audio().rate as f64;
		core.stop();
		let hz = cycles_per_sample(&wav) * rate;
		assert!((hz - 440.0).abs() < 1.0, "after {what}, a full bend up on A3 with the range of 12 the controller sent: {hz:.2} Hz");
	}
}

/// a port's ring overflowing (3000 messages at once, its ring holds 1024): the Note Off at the end
/// is lost with the rest, and no note hangs (the notes ended); the port plays again after it
fn overflow_checks(builtin: &Path, scratch: &Path) {
	let mut core = start(serde_json::json!({
		"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"),
	}));
	core.select_engine("builtin:sine").expect("sine plays");
	let mut w = vec![0x2091_3c64]; // (Note On, member channel 2)
	w.extend((0..3000u32).map(|k| 0x20d1_0000 | (k % 128) << 8)); // (its pressure)
	w.push(0x2081_3c40); // (its Note Off)
	core.ump(&w);
	std::thread::sleep(Duration::from_millis(500));
	let left = core.status().voices;
	core.ump(&[0x2092_4064]);
	assert!(left == 0 && sounds_at_once(&mut core), "a ring that overflowed leaves no note hanging ({left} voices), and plays on");
	core.stop();
}

/// the sound kept between starts: its preset by name (a preset added before it in the list doesn't
/// move it); an engine not playable at the start (its package gone) plays the first engine, and the
/// settings keep the one chosen
fn saved_sound_checks(builtin: &Path, scratch: &Path) {
	let root = scratch.join("saved");
	std::fs::create_dir_all(&root).expect("a folder");
	let data = scratch.join("saved-data");
	let settings = data.join("settings.json");
	let _ = std::fs::remove_file(&settings);
	let c = engine("va");
	let mut inst = Instance::new(c, 48000, 10).expect("48 kHz");
	inst.set_param(0, c.params()[0].min);
	let alpha = String::from_utf8(inst.save_preset("Alpha")).expect("text");
	inst.set_param(0, c.params()[0].max);
	let beta = String::from_utf8(inst.save_preset("Beta")).expect("text");
	let o = serde_json::json!({"no_audio": true, "midi": false, "data_dir": data, "builtin_dir": builtin, "engines_dir": root, "images_dir": scratch.join("images")});
	write_awvapkg(&root.join("pk.awvapkg"), &manifest("pk", "va", ""), &[], &[("02-beta", &beta)]);
	let mut core = start(o.clone());
	core.select_engine("package:pk").expect("the package plays");
	core.select_preset(0).expect("Beta");
	core.stop();
	write_awvapkg(&root.join("pk.awvapkg"), &manifest("pk", "va", ""), &[], &[("01-alpha", &alpha), ("02-beta", &beta)]);
	let mut core = start(o.clone());
	let s = core.sound().expect("a sound");
	let name = usize::try_from(s.preset).ok().and_then(|i| s.presets.get(i)).map(|p| p.name.clone());
	core.stop();
	assert!(
		s.engine.key == "package:pk" && name.as_deref() == Some("Beta"),
		"the preset kept by name, a preset added before it: {} {name:?}",
		s.engine.key
	);
	// Distinct sections can have identical display titles. The second is still
	// selected after a restart, including after inserting another earlier tag.
	let twin = alpha.replace("Alpha", "Beta");
	for (files, want) in [
		(vec![("01-other", twin.as_str()), ("02-beta", beta.as_str())], 1),
		(vec![("00-first", alpha.as_str()), ("01-other", twin.as_str()), ("02-beta", beta.as_str())], 2),
	] {
		write_awvapkg(&root.join("pk.awvapkg"), &manifest("pk", "va", ""), &[], &files);
		let mut core = start(o.clone());
		let sound = core.sound().expect("a sound");
		assert_eq!(sound.preset, want);
		assert_eq!(sound.presets[want as usize - 1].name, sound.presets[want as usize].name);
		core.select_preset(want).expect("second Beta");
		core.stop();
	}
	std::fs::remove_file(root.join("pk.awvapkg")).expect("removed");
	let mut core = start(o);
	let s = core.sound().expect("the first engine plays");
	core.stop();
	let kept = saved(&settings);
	assert!(
		s.engine.key != "package:pk" && kept["engine"] == "package:pk",
		"its package gone at the start: another engine plays, the one chosen kept: {} {kept}",
		s.engine.key
	);
}

/// the data folder: one another process holds (its lock taken here, as an app started twice would
/// find it) refuses the core; settings that can't be written (settings.json a folder) say so in the
/// status
fn data_folder_checks(builtin: &Path, scratch: &Path) {
	let data = scratch.join("held");
	std::fs::create_dir_all(&data).expect("a folder");
	let held = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data.join("awva.lock")).expect("the lock file");
	held.try_lock().expect("the folder held");
	let o = serde_json::json!({"no_audio": true, "midi": false, "data_dir": data, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images")});
	let r = Core::start(&Options::from_json(&o)).err();
	assert_eq!(r, Some(Error::Held), "a data folder another process holds");
	drop(held);
	std::fs::create_dir_all(data.join("settings.json")).expect("a folder in the way");
	let mut core = start(o);
	core.set_theme(Theme::Dark);
	core.midi_refresh();
	let unsaved = core.status().settings_unsaved;
	core.stop();
	assert!(unsaved, "settings that can't be written: the status says so");
}

/// a master level that is NaN (the API's, the CLI's --master-db nan): silence, said as -60 dB
fn nan_level_checks(builtin: &Path, scratch: &Path) {
	let mut core = start(
		serde_json::json!({"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images")}),
	);
	core.set_master_db(f32::NAN).expect("a level");
	let db = core.status().master_db;
	core.stop();
	assert_eq!(db, MASTER_MIN_DB, "a NaN level is silence");
}

/// the system's default output moves while the default plays at 0 dB (fake endpoints): the stream
/// stays where it is until the core follows (ioquay never reopens it by itself on the new device at
/// the level playing), and the core's follow starts the new device at -12 dB at most, faded in from
/// silence: its first blocks at the start level
fn default_output_checks(builtin: &Path, scratch: &Path) {
	let list =
		serde_json::json!([{"id": "speakers", "name": "Speakers", "bus": "builtin"}, {"id": "usb-dac", "name": "USB DAC", "bus": "usb"}]);
	let mut core = start(serde_json::json!({
		"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"), "simulate_devices": list,
	}));
	core.select_engine("builtin:sine").expect("sine plays");
	core.set_master_db(0.0).expect("the level set");
	core.ump(&[0x4090_4500, 0xc000_0000]); // (MIDI 2.0 Note On, A4, held)
	std::thread::sleep(Duration::from_millis(800)); // (the start's fade over)
	let _ = core.status(); // (the peaks from here)
	std::thread::sleep(Duration::from_millis(100));
	let before = core.status().peak_l;
	core.simulate_default_output("usb-dac");
	std::thread::sleep(Duration::from_millis(300)); // (ioquay's service thread would have followed by now)
	let stayed = core.audio().device;
	core.midi_refresh(); // (the core's follow: a restart on the new default)
	let _ = core.status(); // (the peaks from the restart on)
	std::thread::sleep(Duration::from_millis(60));
	let (st, a) = (core.status(), core.audio());
	core.stop();
	assert!(before > 0.1, "the note plays at 0 dB first: peak {before}");
	assert_eq!(stayed, "Speakers", "the default moved: the stream stays on its device until the core follows");
	let start_gain = 10f32.powf(-12.0 / 20.0);
	assert!(
		a.device == "USB DAC" && st.master_db == -12.0 && st.peak_l <= before * start_gain * 1.01,
		"the core follows the default to the USB DAC at -12 dB, its first blocks at that level: {} {} peak {} (was {before})",
		a.device,
		st.master_db,
		st.peak_l
	);
}

/// an audio thread that isn't taking commands (an endpoint waking every 10 s at most), its command
/// ring filled: an engine chosen then is refused, and the sound is still the engine playing (its
/// instance alive: the UI's view of it is read)
fn stalled_audio_checks(builtin: &Path, scratch: &Path) {
	let mut core = start(serde_json::json!({
		"no_audio": true, "midi": false, "builtin_dir": builtin, "engines_dir": scratch.join("none"), "images_dir": scratch.join("images"),
		"simulate_bus": "usb", "simulate_wake_ms": 10000,
	}));
	core.select_engine("builtin:sine").expect("sine plays");
	// (the audio thread seen taking a command: a value set, then read back from the instance; its
	// next wake-up is 10 s away however loaded the machine)
	let p = core.sound().expect("a sound").params[0].clone();
	let v = if p.value == p.min { p.max } else { p.min };
	core.set_param(0, v as f32).expect("a parameter");
	let t = std::time::Instant::now();
	while core.sound().expect("a sound").params[0].value != v {
		assert!(t.elapsed() < Duration::from_secs(15), "the audio thread took no command at its wake-up");
		std::thread::sleep(Duration::from_millis(5));
	}
	// the command ring filled until it refuses (the audio thread may still be draining it right
	// after the wake-up seen above: a fixed count raced it on a loaded machine)
	let t = std::time::Instant::now();
	while core.set_param(0, 0.5).is_ok() {
		assert!(t.elapsed() < Duration::from_secs(5), "the command ring never filled");
	}
	let r = core.select_engine("builtin:va");
	let s = core.sound().expect("a sound");
	assert!(
		r.is_err() && s.engine.key == "builtin:sine" && s.params.iter().all(|p| p.value.is_finite()),
		"an engine chosen while the audio takes no commands is refused, the one playing kept: {r:?}, {}",
		s.engine.key
	);
	core.stop();
}

/// ioquay's audio self-test, run first, before the core takes the library up: the period, exclusive
/// and Bluetooth policy, the bus names, glitches and sessions on null devices and fake endpoints (no
/// device is opened)
fn ioquay_checks() {
	let mut report = vec![0 as std::ffi::c_char; 1 << 16];
	// SAFETY: a report buffer and its size
	let failures = unsafe { ioquay_sys::ioq_selftest(report.as_mut_ptr(), report.len() as i32) };
	assert_eq!(failures, 0, "ioquay's self-test: {}", ioquay_sys::text(&report));
}

#[test]
fn the_core_and_its_audio_and_packages() {
	let b = builtin();
	assert!(b.join(format!("va{LIBRARY_SUFFIX}")).exists(), "{}: no built-in engines (plugins/build.sh app, or AWVA_BUILTIN)", b.display());
	let s = scratch("checks");
	ioquay_checks();
	package_checks(&b, &s);
	exclusive_volume_checks(&b, &s);
	bluetooth_checks(&b, &s);
	output_device_checks(&b, &s);
	default_output_checks(&b, &s);
	stalled_audio_checks(&b, &s);
	rate_checks(&b, &s);
	setup_kept_checks(&b, &s);
	overflow_checks(&b, &s);
	saved_sound_checks(&b, &s);
	data_folder_checks(&b, &s);
	nan_level_checks(&b, &s);
	let _ = std::fs::remove_dir_all(&s);
}
