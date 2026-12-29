// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva's components, linked in, through their ABI: what holds for every awva engine beyond the
//! conformance checks (which hold for any component): the descriptors' text and rates, the embedded
//! profile as the full one without its MIDI side, the one write rule, the factory preset files,
//! preset heroes, and parameter glides that arrive.
use std::path::Path;

use awva_component::abi::{NSC_BLOCK, NSC_PARAM_CONTINUOUS, NSC_PARAM_STEPS, NscParam};
use awva_component::dsp::{INSTRUMENT_AT_REST, ParamDesc, ParamKind, ParamText, write_param};
use awva_host::{Component, Instance, Offline, Render, Tap, TimedUmp, cstr, text, ump};
use awva_sdk::engines::LINKED;

const RATE: i32 = 48000;
const VOICES: i32 = 10;

fn component(c: &'static awva_component::abi::NscComponent) -> Component {
	Component::new(c).expect("this ABI")
}

#[test]
fn every_descriptor_has_its_text_its_uid_and_awvas_rates() {
	for e in LINKED {
		let c = e.component();
		let d = c.desc();
		assert_eq!(text(d.uid), format!("com.sorbet-ai.awva.{}", e.name));
		assert!(d.min_rate >= 11025 && d.max_rate == 192_000, "{}: rates {} .. {}", e.name, d.min_rate, d.max_rate);
		for p in c.params() {
			assert!(!p.label.is_null() && !p.hover.is_null() && !p.icon.is_null(), "{} {}: its text for people", e.name, text(p.name));
		}
		let out = c.params().last().expect("parameters");
		assert_eq!((text(out.name), text(out.label), text(out.icon)), ("output", "Output", "level"), "{}: the output level last", e.name);
	}
}

#[test]
fn the_embedded_profile_is_the_full_one_without_its_midi_side() {
	for e in LINKED {
		let (full, emb) = (e.component(), component(e.embedded));
		let (f, m) = (full.desc(), emb.desc());
		assert_eq!((m.max_events, m.max_note_ids, m.max_notes), (0, 0, 0), "{}: no MIDI side", e.name);
		assert_eq!((m.schema_hash, m.mono, m.channels, m.num_presets), (f.schema_hash, f.mono, f.channels, f.num_presets), "{}", e.name);
		let names = |c: Component| c.params().iter().map(|p| text(p.name)).collect::<Vec<_>>();
		assert_eq!(names(emb), names(full), "{}: the parameters", e.name);
		assert!(
			m.hot_bytes < f.hot_bytes,
			"{}: the MIDI side's tables gone from the state ({} B, full {} B)",
			e.name,
			m.hot_bytes,
			f.hot_bytes
		);
	}
}

/// a parameter as awva-dsp declares one, from the descriptor
fn desc_of(p: &NscParam) -> ParamDesc {
	let kind = match p.kind {
		NSC_PARAM_CONTINUOUS => ParamKind::Continuous,
		NSC_PARAM_STEPS => ParamKind::Steps,
		_ => ParamKind::Toggle,
	};
	let s = |c| cstr(c).expect("a parameter's text");
	ParamDesc {
		name: s(p.name),
		group: s(p.group),
		min: p.min,
		max: p.max,
		kind,
		def: p.def,
		text: ParamText { label: s(p.label), hover: s(p.hover), icon: s(p.icon) },
	}
}

#[test]
fn the_write_rule_through_the_abi_is_awva_dsps_at_any_value() {
	let (big, inf) = (1e10f32, f32::INFINITY);
	for e in LINKED {
		let c = e.component();
		let mut inst = Instance::new(c, RATE, VOICES).expect("init");
		for (i, p) in c.params().iter().enumerate() {
			let span = p.max - p.min;
			for v in [
				p.min,
				p.max,
				p.min - 0.4,
				p.max + 0.4,
				p.min + 0.5,
				p.min + 0.25 * span,
				p.min + 0.5 * span,
				-big,
				big,
				-inf,
				inf,
				-3e9,
				3e9,
			] {
				let mut want = 0.0;
				assert!(write_param(&desc_of(p), &mut want, v));
				inst.set_param(i, v);
				assert_eq!(inst.param(i).to_bits(), want.to_bits(), "{} {} = {v}", e.name, text(p.name));
			}
		}
	}
}

/// presets/<engine>'s files, in their order (NN-<name>.preset.json)
fn factory_files(engine: &str) -> Vec<Vec<u8>> {
	let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets").join(engine);
	let mut files: Vec<_> = std::fs::read_dir(&dir).map_or_else(|_| Vec::new(), |d| d.filter_map(|f| f.ok()).map(|f| f.path()).collect());
	files.retain(|p| p.to_string_lossy().ends_with(".preset.json"));
	files.sort();
	files.iter().map(|p| std::fs::read(p).expect("a preset file")).collect()
}

#[test]
fn every_factory_preset_file_loads_to_its_presets_values() {
	for e in LINKED {
		let c = e.component();
		let files = factory_files(e.name);
		assert_eq!(files.len(), c.presets().len(), "{}: a file for every factory preset", e.name);
		for (i, f) in files.iter().enumerate() {
			let mut a = Instance::new(c, RATE, VOICES).expect("init");
			let mut b = Instance::new(c, RATE, VOICES).expect("init");
			assert!(a.load_preset(f).is_ok(), "{} preset {i}", e.name);
			b.set_preset(i as i32);
			let bits = |x: &Instance| x.values().iter().map(|v| v.to_bits()).collect::<Vec<_>>();
			assert_eq!(bits(&a), bits(&b), "{} preset {i}: its file's values", e.name);
		}
	}
}

#[test]
fn a_files_heroes_that_arent_parameters_are_dropped_and_a_factory_preset_has_its_own() {
	let c = component(&awva_ep::awva_ep_full);
	let mut inst = Instance::new(c, RATE, VOICES).expect("init");
	let file = br#"{"format": "awva-preset/1", "engine": {"id": "ep"}, "heroes": ["decay", "nosuch", "tone"], "params": {"decay": 3}}"#;
	assert!(inst.load_preset(file).is_ok());
	let saved = String::from_utf8(inst.save_preset("x")).expect("text");
	assert!(saved.contains(r#""heroes": ["decay", "tone"]"#), "{saved}");
	inst.set_preset(0);
	assert!(!String::from_utf8(inst.save_preset("x")).expect("text").contains(r#""heroes": ["decay", "tone"]"#));
}

/// a MIDI 2.0 performance: 4 notes with velocities, pressure, bends, CC74 and releases
fn ump_performance() -> Vec<TimedUmp> {
	let mut v = Vec::new();
	for (n, key) in (0u32..).zip([60u32, 64, 67, 72]) {
		let ch = (1 + n) << 16;
		let on = 2400 * n as u64 + 13 * n as u64;
		v.push(TimedUmp { frame: on, w: [0x4090_0000 | ch | key << 8, (0x6000 + 0x1000 * n) << 16, 0, 0] });
		for k in 1u32..40 {
			let f = on + 480 * k as u64 + 7;
			v.push(TimedUmp { frame: f, w: [0x40d0_0000 | ch, 0x2000_0000 + 0x0200_0000 * (k % 20), 0, 0] });
			v.push(TimedUmp { frame: f + 3, w: [0x40e0_0000 | ch, 0x8000_0000 + 0x0040_0000 * k, 0, 0] });
			v.push(TimedUmp { frame: f + 5, w: [0x40b0_4a00 | ch, 0x1000_0000 * (k % 16), 0, 0] });
		}
		v.push(TimedUmp { frame: on + 24000, w: [0x4080_0000 | ch | key << 8, 0x4000_0000, 0, 0] });
	}
	v.sort_by_key(|e| e.frame);
	v
}

/// the silence a glide gets before the performance, blocks
const SETTLE: usize = 3 * RATE as usize / NSC_BLOCK;

/// the performance after SETTLE's silence
fn settled_performance() -> Vec<TimedUmp> {
	ump_performance().into_iter().map(|e| TimedUmp { frame: e.frame + (SETTLE * NSC_BLOCK) as u64, w: e.w }).collect()
}

/// the silence, then two seconds of the performance: those
fn settle_then_play(o: &mut Offline) -> Vec<f32> {
	let (mut l, mut r) = (Vec::new(), Vec::new());
	for _ in 0..SETTLE + 2 * RATE as usize / NSC_BLOCK {
		o.block(&mut l, &mut r);
	}
	l.split_off(SETTLE * NSC_BLOCK)
}

#[test]
fn glides_arrive_an_edit_after_a_preset_given_its_time_sounds_as_the_values_loaded_at_once() {
	// (a free-running oscillator's rate is left alone: its phase is the integral of the rate, so a
	// glide leaves it shifted for good)
	let free_running = [("wind", "vib_hz"), ("modal", "tremrate")];
	let how = Render { voices: VOICES, tap: Tap::Engine, ..Render::default() };
	let perf = settled_performance();
	for e in LINKED {
		let c = e.component();
		for pr in 0..c.presets().len().max(1) {
			let (mut a, mut b) = (Offline::new(c, &how, &perf).expect("a"), Offline::new(c, &how, &perf).expect("b"));
			if !c.presets().is_empty() {
				a.instance_mut().set_preset(pr as i32);
			}
			let mut rng = 1234u32 + pr as u32;
			for (i, p) in c.params().iter().enumerate().take(c.params().len() - 1) {
				rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				if !free_running.contains(&(e.name, text(p.name))) {
					a.instance_mut().set_param(i, p.min + (p.max - p.min) * ((rng >> 8) as f32 / 16_777_216.0));
				}
			}
			let file = a.instance().save_preset("x");
			assert!(b.instance_mut().load_preset(&file).is_ok());
			let bits = |x: Vec<f32>| x.into_iter().map(f32::to_bits).collect::<Vec<_>>();
			assert!(bits(settle_then_play(&mut a)) == bits(settle_then_play(&mut b)), "{} preset {pr}: the edits haven't arrived", e.name);
		}
	}
}

/// blocks of an engine (its own samples) from MIDI 1.0 in UMP at frames
fn play(c: Component, events: &[(u64, u32)], blocks: usize) -> Vec<f32> {
	let ev: Vec<TimedUmp> = events.iter().map(|&(frame, w0)| TimedUmp { frame, w: [w0, 0, 0, 0] }).collect();
	play_ump(c, &ev, blocks)
}

fn play_ump(c: Component, ev: &[TimedUmp], blocks: usize) -> Vec<f32> {
	let how = Render { voices: VOICES, keep_denormals: true, tap: Tap::Engine, ..Render::default() };
	let mut o = Offline::new(c, &how, ev).expect("it plays");
	let (mut l, mut r) = (Vec::new(), Vec::new());
	for _ in 0..blocks {
		o.block(&mut l, &mut r);
	}
	l
}

#[test]
fn master_motion_cc_reaches_the_same_flutter_as_the_sensor() {
	let c = component(&awva_brass::awva_brass_full);
	let render = |motion| {
		let events = [
			TimedUmp { frame: 0, w: ump::midi1(0x91, 65, 82) },
			TimedUmp { frame: 9600, w: motion },
			TimedUmp { frame: 28800, w: ump::midi1(0xb0, 16, 0) },
		];
		play_ump(c, &events, 48000 / NSC_BLOCK)
	};
	let clean = render(ump::midi1(0xb0, 16, 0));
	let roll = render(ump::midi1(0xb0, 16, 127));
	assert_eq!(clean, render(ump::midi1(0xb1, 16, 127)));
	assert_eq!(roll, render(ump::control_change(0, 16, u32::MAX)));
	assert_eq!(roll, render([0x4030_0010, 0xc000_0000, 0, 0]));
	assert_eq!(roll[..9600], clean[..9600]);
	let energy = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
	assert!(energy(&roll[14400..28800]) < 0.92 * energy(&clean[14400..28800]));
}

/// A hard key strike with no breath must allow a swell from silence. Lifting fast
/// shortens the ringing note, including when pressure drops to zero in the same block.
#[test]
fn trumpet_follows_breath_and_lift_on_mpe_and_midi2() {
	let c = component(&awva_brass::awva_brass_full);
	let energy = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
	for midi2 in [false, true] {
		let note = |no_breath: bool, fast: bool| {
			let (on, breath, off) = if midi2 {
				(ump::note_on(0, 62, u16::MAX), ump::poly_pressure(0, 62, 0), ump::note_off(0, 62, if fast { u16::MAX } else { 0 }))
			} else {
				(ump::midi1(0x91, 62, 127), ump::midi1(0xd1, 0, 0), ump::midi1(0x81, 62, if fast { 127 } else { 0 }))
			};
			let mut ev = vec![TimedUmp { frame: 0, w: on }];
			if no_breath {
				ev.push(TimedUmp { frame: 0, w: breath });
			}
			ev.push(TimedUmp { frame: 14400, w: off });
			play_ump(c, &ev, 24000 / NSC_BLOCK)
		};
		let slow = note(false, false);
		let fast = note(false, true);
		assert!(slow[..14400] == fast[..14400]);
		// Compare tails from 40 ms after release, and attacks over the first 100 ms.
		assert!(energy(&fast[16320..]) < 0.25 * energy(&slow[16320..]), "fast lift, MIDI 2.0: {midi2}");
		assert!(energy(&note(true, false)[..4800]) < 0.001 * energy(&slow[..4800]), "silent attack, MIDI 2.0: {midi2}");
	}
}

#[test]
fn every_engine_plays_a_midi_note() {
	for e in LINKED {
		let out = play(e.component(), &[(0, 0x2090_396e)], 9600 / NSC_BLOCK);
		assert!(out.iter().all(|x| x.is_finite()), "{}", e.name);
		assert!(out.iter().any(|x| x.abs() > 2.5e-4), "{}: it sounds", e.name);
	}
}

#[test]
fn no_pedal_is_no_sustain() {
	// a note with no CC64 plays as with the pedal sent up (0)
	assert_eq!(INSTRUMENT_AT_REST.sustain, 0.0);
	let note = [(0, 0x2090_396e), (24000, 0x2080_3940)];
	for e in LINKED {
		let up = [&[(0, 0x20b0_4000)][..], &note].concat();
		assert!(play(e.component(), &note, 4500) == play(e.component(), &up, 4500), "{}", e.name);
	}
}
