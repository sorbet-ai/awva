// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The checks (mod.rs CHECKS says what each guarantees). Each plays the component at its own
//! rate (48 kHz when it takes it), with its voices (up to 10), in fresh instances.
use std::collections::BTreeSet;

use awva_component::abi::{NSC_BLOCK, NSC_MAX_HEROES, NSC_MODE_MONO, NSC_PARAM_CONTINUOUS, NSC_PARAM_TOGGLE, NscParam, NscVoice};
use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};
use awva_host::{cstr, text};

use super::play::{
	Ev, NoteIds, PEAK, Rendered, Way, chord, frames_of, lcg, note, on_time, performance, play, random_events, render, same_bits, standard,
	ump2,
};
use super::subject::{Out, Subject};
use super::{Checked, Run, Stop};
use crate::files::hash_samples;

const BLOCK: i64 = NSC_BLOCK as i64;

impl Run<'_> {
	fn voices(&self) -> i32 {
		self.c.desc().max_voices.clamp(1, 10)
	}
	/// the rate the checks play at (48 kHz if the component takes it)
	fn rate(&self) -> i32 {
		let d = self.c.desc();
		48000.clamp(d.min_rate, d.max_rate.max(d.min_rate)) // (rates the wrong way round: the descriptor check fails them)
	}
	/// every preset, or -1 for a component without presets
	fn presets(&self) -> Vec<i32> {
		let n = self.c.desc().num_presets;
		if n > 0 { (0..n).collect() } else { vec![-1] }
	}
	/// the first preset and the last
	fn ends(&self) -> [i32; 2] {
		let p = self.presets();
		[p[0], p[p.len() - 1]]
	}
	fn tail(&self) -> f64 {
		self.c.desc().tail_seconds as f64
	}
	/// the standard performance's length: its last release, the tail, half a second
	fn perf_seconds(&self) -> f64 {
		3.2 + self.tail() + 0.5
	}
	/// the component has a MIDI side (max_events > 0: process() takes MIDI, ended() its notes)
	fn midi(&self) -> bool {
		self.c.desc().max_events > 0
	}
	/// a check of the MIDI side: on a component without one, said and passed
	fn needs_midi(&mut self) -> bool {
		if !self.midi() {
			self.note(format!("{}: no MIDI side (max_events 0): nothing to check", self.c.id()));
		}
		self.midi()
	}
	/// an instance initialised at a rate with the checks' voices
	fn instance(&mut self, rate: i32) -> Result<Subject, Stop> {
		self.instance_at(rate, 0)
	}
	/// an instance initialised at a rate and a control rate with the checks' voices
	fn instance_at(&mut self, rate: i32, control_hz: i32) -> Result<Subject, Stop> {
		let mut s = Subject::new(self.c);
		let r = s.init(rate, self.voices(), control_hz);
		self.require(r == 0, format_args!("init() at {rate} Hz, control {control_hz} Hz, {} voices: {r}", self.voices()))?;
		Ok(s)
	}
	/// a fresh instance at a rate with a preset (-1: none)
	fn start(&mut self, rate: i32, preset: i32) -> Result<Subject, Stop> {
		let mut s = self.instance(rate)?;
		if preset >= 0 {
			s.set_preset(preset);
		}
		Ok(s)
	}
	fn guards(&mut self, s: &Subject, at: impl std::fmt::Display) {
		self.check(s.guards_intact(), format_args!("{at}: a byte written outside the regions"));
	}
}

pub fn descriptor(r: &mut Run) -> Checked {
	let d = r.c.desc();
	r.require(!d.short_name.is_null(), "short_name: none")?;
	let short = cstr(d.short_name).map_or(0, |s| s.count_bytes());
	r.check((1..=6).contains(&short), format_args!("short_name of 1 to 6 characters: {short}"));
	for (what, s) in
		[("id", d.id), ("uid", d.uid), ("name", d.name), ("short_name", d.short_name), ("summary", d.summary), ("version", d.version)]
	{
		r.check(!text(s).is_empty(), format_args!("{what}: none, or empty"));
	}
	r.check(d.channels == 1 || d.channels == 2, format_args!("channels 1 or 2: {}", d.channels));
	r.check(d.colour != 0 && d.colour <= 0xff_ffff, format_args!("colour 0xrrggbb, never 0: {:#x}", d.colour));
	r.check(d.max_voices >= 1, format_args!("max_voices {}", d.max_voices));
	r.check(d.tail_seconds > 0.0 && d.tail_seconds <= 30.0, format_args!("tail_seconds in 0 .. 30: {}", d.tail_seconds));
	r.check(d.min_rate > 0 && d.min_rate <= d.max_rate, format_args!("rates {} .. {}", d.min_rate, d.max_rate));
	r.check(d.num_params >= 0 && d.num_presets >= 0, format_args!("{} parameters, {} presets", d.num_params, d.num_presets));
	r.check(d.num_params <= 0 || !d.params.is_null(), "parameters: NULL");
	r.check(d.num_presets <= 0 || !d.presets.is_null(), "presets: NULL");
	let mut names = BTreeSet::new();
	let mut ids = BTreeSet::new();
	for (i, p) in r.c.params().iter().enumerate() {
		r.require(!p.name.is_null(), format_args!("parameter {i}: no name"))?;
		let at = format!("parameter {i} {}", text(p.name));
		r.check(!text(p.name).is_empty(), format_args!("{at}: an empty name"));
		r.check(!p.group.is_null(), format_args!("{at}: no group"));
		r.check(names.insert(text(p.name)), format_args!("{at}: a name twice"));
		r.check(ids.insert(p.id), format_args!("{at}: an id twice"));
		r.check(p.min.is_finite() && p.max.is_finite() && p.min <= p.max, format_args!("{at}: range {} .. {}", p.min, p.max));
		r.check((NSC_PARAM_CONTINUOUS..=NSC_PARAM_TOGGLE).contains(&p.kind), format_args!("{at}: kind {}", p.kind));
		r.check(p.def >= p.min && p.def <= p.max, format_args!("{at}: default {} outside {} .. {}", p.def, p.min, p.max));
		if p.kind != NSC_PARAM_CONTINUOUS {
			r.check(
				p.min == p.min.round() && p.max == p.max.round() && p.def == p.def.round(),
				format_args!("{at}: steps, not whole: {} .. {}, default {}", p.min, p.max, p.def),
			);
		}
		r.check(r.c.param_index(p.id) == Some(i), format_args!("{at}: param_index({:#x}) {:?}", p.id, r.c.param_index(p.id)));
	}
	let unused = (0x9e37_79b9u32..).find(|u| !ids.contains(u)).expect("an unused id");
	r.check(r.c.param_index(unused).is_none(), format_args!("param_index of an unknown id ({unused:#x}) found one"));
	let heroes = |r: &mut Run, at: &str, h: &[*const std::ffi::c_char; NSC_MAX_HEROES]| {
		let given: Vec<&str> = h.iter().take_while(|n| !n.is_null()).map(|&n| text(n)).collect();
		r.check(h[given.len()..].iter().all(|n| n.is_null()), format_args!("{at}: heroes with a gap"));
		for (k, n) in given.iter().enumerate() {
			r.check(names.contains(n), format_args!("{at}: the hero {n} is no parameter"));
			r.check(!given[..k].contains(n), format_args!("{at}: the hero {n} twice"));
		}
	};
	heroes(r, "the engine", &d.heroes);
	let mut preset_names = BTreeSet::new();
	for (i, p) in r.c.presets().iter().enumerate() {
		r.require(!p.name.is_null(), format_args!("preset {i}: no name"))?;
		r.check(!text(p.name).is_empty(), format_args!("preset {i}: an empty name"));
		r.check(preset_names.insert(text(p.name)), format_args!("preset {i} {}: a name twice", text(p.name)));
		heroes(r, &format!("preset {i}"), &p.heroes);
	}
	r.note(format_args!(
		"{} ({}, {}): {} presets, {} parameters, rates {} .. {}, tail {} s, regions {} + {} + {} B",
		r.c.id(),
		text(d.uid),
		r.c.version(),
		d.num_presets,
		d.num_params,
		d.min_rate,
		d.max_rate,
		d.tail_seconds,
		d.hot_bytes,
		d.stream_bytes,
		d.bulk_bytes
	));
	Ok(())
}

pub fn rates(r: &mut Run) -> Checked {
	let d = r.c.desc();
	let (base, nv) = (r.rate(), r.voices());
	let mut s = Subject::new(r.c);
	if d.min_rate > 1 {
		r.check(s.init(d.min_rate - 1, nv, 0) == -1, format_args!("init() at {} Hz, below min_rate: not -1", d.min_rate - 1));
	}
	r.check(
		s.init(d.max_rate.saturating_add(1), nv, 0) == -1,
		format_args!("init() at {} Hz, above max_rate: not -1", d.max_rate.saturating_add(1)),
	);
	r.check(s.init(base, 0, 0) == -1, "init() with 0 voices: not -1");
	r.check(
		s.init(base, d.max_voices.saturating_add(1), 0) == -1,
		format_args!("init() with {} voices: not -1", d.max_voices.saturating_add(1)),
	);
	r.check(s.init(base, d.max_voices, 0) == 0, format_args!("init() with max_voices ({}): refused", d.max_voices));
	let standard_rates = [11025, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000];
	let rates: BTreeSet<i32> =
		[d.min_rate, d.max_rate].into_iter().chain(standard_rates.into_iter().filter(|&x| x >= d.min_rate && x <= d.max_rate)).collect();
	for rate in rates {
		let mut s = r.instance(rate)?;
		let out = play(&mut s, &chord(rate), frames_of(1.0 + r.tail() + 0.5, rate));
		let at = format!("{rate} Hz");
		r.check(out.finite(), format_args!("{at}: {} samples not finite", out.nonfinite));
		r.check(out.peak > 2.5e-4 && out.peak < PEAK, format_args!("{at}: the chord's peak {}", out.peak));
		let silent_after = (out.last_loud + 1) as f64 / rate as f64 - 1.0;
		r.check(
			silent_after <= r.tail(),
			format_args!("{at}: still sounding {silent_after:.3} s after the release, the tail is {} s", r.tail()),
		);
		r.check(s.active_voices() == 0, format_args!("{at}: {} voices active after the tail", s.active_voices()));
		r.guards(&s, &at);
	}
	Ok(())
}

pub fn init(r: &mut Run) -> Checked {
	let rate = r.rate();
	for p in r.presets() {
		let mut s = r.start(rate, p)?;
		let idle = play(&mut s, &[], frames_of(0.5, rate));
		r.check(
			idle.finite() && idle.peak < 1e-5,
			format_args!("preset {p}: with no input, peak {} ({} not finite)", idle.peak, idle.nonfinite),
		);
		r.check(s.active_voices() == 0, format_args!("preset {p}: {} voices active with no input", s.active_voices()));
		let on = Ev { frame: 0, w0: ump2(0x9, 0, 60), w1: 0xb000 << 16, note_id: -1 };
		let n = play(&mut s, &[on], frames_of(1.0, rate));
		r.check(
			n.finite() && n.peak > 1e-3 && n.peak < PEAK,
			format_args!("preset {p}: a note's peak {} ({} not finite)", n.peak, n.nonfinite),
		);
	}
	Ok(())
}

pub fn reset(r: &mut Run) -> Checked {
	let rate = r.rate();
	let perf = standard(rate);
	let frames = frames_of(r.perf_seconds(), rate);
	for p in r.ends() {
		let mut s = r.start(rate, p)?;
		// live edits: every parameter to a point between its value and its maximum
		let mut want = Vec::new();
		for (i, q) in (0..).zip(r.c.params()) {
			let v = s.param(i);
			s.set_param(i, v + 0.37 * (q.max - v));
			want.push(s.param(i));
		}
		let _ = play(&mut s, &perf, frames_of(1.0, rate));
		s.reset();
		r.check(s.active_voices() == 0, format_args!("preset {p}: {} voices active after reset()", s.active_voices()));
		r.check(s.preset() == p, format_args!("preset {p}: reset() changed the preset to {}", s.preset()));
		for ((i, &w), q) in (0..).zip(&want).zip(r.c.params()) {
			r.check(s.param(i) == w, format_args!("preset {p}: reset() changed {} from {w} to {}", text(q.name), s.param(i)));
		}
		let quiet = play(&mut s, &[], frames_of(0.2, rate));
		r.check(quiet.peak < 1e-5, format_args!("preset {p}: after reset() a peak of {}", quiet.peak));
		let a = play(&mut s, &perf, frames);
		// (as a fresh instance with those values loaded at once: nothing sounded since the reset,
		// so nothing glides)
		let mut f = r.start(rate, p)?;
		let np = want.len() as i32 - 1; // (the engine's: "output", the last, is the component's)
		r.require(f.load_values(&want, np) == 1, format_args!("preset {p}: load_values() of the edited values refused"))?;
		f.set_param(np, want[np as usize]);
		let _ = play(&mut f, &[], frames_of(0.2, rate));
		let b = play(&mut f, &perf, frames);
		r.check(same_bits(&a.out, &b.out), format_args!("preset {p}: after reset() not as a fresh instance"));
		r.guards(&s, format_args!("preset {p}"));
	}
	Ok(())
}

pub fn parameters(r: &mut Run) -> Checked {
	let mut s = r.instance(r.rate())?;
	let n = r.c.desc().num_params;
	for (i, p) in (0..).zip(r.c.params()) {
		let at = text(p.name);
		let v0 = s.param(i);
		r.check(v0.to_bits() == p.def.to_bits(), format_args!("{at}: {v0} after init(), declared {}", p.def));
		r.check(s.set_param(i, f32::NAN) == 0 && s.param(i) == v0, format_args!("{at}: NaN taken"));
		for (v, want) in [(p.max + 1000.0, p.max), (p.min - 1000.0, p.min), (f32::INFINITY, p.max), (f32::NEG_INFINITY, p.min)] {
			let taken = s.set_param(i, v);
			r.check(taken == 1 && s.param(i) == want, format_args!("{at}: {v} written ({taken}) reads {}, not {want}", s.param(i)));
		}
		if p.kind != NSC_PARAM_CONTINUOUS && p.max - p.min >= 1.0 {
			let taken = s.set_param(i, p.min + 0.6);
			r.check(
				taken == 1 && s.param(i) == p.min + 1.0,
				format_args!("{at}: {} written ({taken}) reads {}, not rounded", p.min + 0.6, s.param(i)),
			);
		}
		s.set_param(i, v0);
		r.check(s.param(i) == v0, format_args!("{at}: {v0} written back reads {}", s.param(i)));
	}
	r.check(s.set_param(n, 0.0) == 0, format_args!("set_param({n}), past the last: taken"));
	r.check(s.set_param(-1, 0.0) == 0, "set_param(-1): taken");
	for p in r.presets() {
		if p >= 0 {
			s.set_preset(p);
		}
		for (i, q) in (0..).zip(r.c.params()) {
			let v = s.param(i);
			r.check(v >= q.min && v <= q.max, format_args!("preset {p}: {} = {v} outside {} .. {}", text(q.name), q.min, q.max));
		}
	}
	Ok(())
}

pub fn presets(r: &mut Run) -> Checked {
	let np = r.c.desc().num_presets;
	let rate = r.rate();
	let mut s = r.instance(rate)?;
	if np == 0 {
		r.check(s.preset() == -1, format_args!("no presets, preset() {}", s.preset()));
		return Ok(());
	}
	r.check((0..np).contains(&s.preset()), format_args!("preset() after init(): {}", s.preset()));
	for i in 0..np {
		s.set_preset(i);
		r.check(s.preset() == i, format_args!("set_preset({i}), preset() {}", s.preset()));
	}
	let every = frames_of(0.1, rate) / BLOCK;
	let mut next = 0;
	let out = render(&mut s, &standard(rate), frames_of(r.perf_seconds(), rate), BLOCK, None, |s, b| {
		if b % every == 0 {
			s.set_preset(next % np);
			next += 1;
		}
	});
	r.check(out.finite() && out.peak < PEAK, format_args!("switching presets: peak {}, {} samples not finite", out.peak, out.nonfinite));
	r.guards(&s, "switching presets");
	Ok(())
}

pub fn determinism(r: &mut Run) -> Checked {
	let rate = r.rate();
	let (perf, other) = (standard(rate), random_events(7, rate, 3.0));
	let frames = frames_of(r.perf_seconds(), rate);
	for p in r.ends() {
		let first = play(&mut r.start(rate, p)?, &perf, frames).out;
		let second = play(&mut r.start(rate, p)?, &perf, frames).out;
		let alone_b = play(&mut r.start(rate, p)?, &other, frames).out;
		r.check(same_bits(&first, &second), format_args!("preset {p}: the same events, other samples"));
		// two at once, block by block: each as alone
		let (mut a, mut b) = (r.start(rate, p)?, r.start(rate, p)?);
		let (mut wa, mut wb) = (Way::new(&a), Way::new(&b));
		let (mut both_a, mut both_b) = (Vec::new(), Vec::new());
		let (mut ka, mut kb) = (0, 0);
		for b0 in (0..frames).step_by(NSC_BLOCK) {
			both_a.extend_from_slice(&wa.block(&mut a, b0, &on_time(&perf, &mut ka, b0, b0 + BLOCK)).buf);
			both_b.extend_from_slice(&wb.block(&mut b, b0, &on_time(&other, &mut kb, b0, b0 + BLOCK)).buf);
		}
		r.check(
			same_bits(&first, &both_a) && same_bits(&alone_b, &both_b),
			format_args!("preset {p}: two instances played together differ from each alone"),
		);
	}
	Ok(())
}

pub fn blocks(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let last = r.ends()[1];
	for rate in [44100, 48000] {
		if rate < r.c.desc().min_rate || rate > r.c.desc().max_rate {
			continue;
		}
		let perf = standard(rate);
		let frames = frames_of(r.perf_seconds(), rate);
		let on_time = play(&mut r.start(rate, last)?, &perf, frames).out;
		for host in [1, 7, 33, 256, 0] {
			let late = render(&mut r.start(rate, last)?, &perf, frames, host, None, |_, _| {}).out;
			r.check(same_bits(&late, &on_time), format_args!("{rate} Hz, host blocks of {host} (0: random): not the on-time samples"));
		}
	}
	// a negative frame in the very first block: frame 0 (nothing before the start)
	let rate = r.rate();
	let (mut a, mut b) = (r.instance(rate)?, r.instance(rate)?);
	let (mut oa, mut ob) = (Out::new(a.channels(), NSC_BLOCK), Out::new(b.channels(), NSC_BLOCK));
	let on = |frame| [Ev { frame, w0: ump2(0x9, 0, 60), w1: 0xc000_0000, note_id: -1 }.at(0)];
	let (at_0, before_0) = (on(0), on(-BLOCK));
	let (mut x, mut y) = (Vec::new(), Vec::new());
	for k in 0..200 {
		a.process(NSC_BLOCK, if k == 0 { &at_0 } else { &[] }, &mut oa);
		b.process(NSC_BLOCK, if k == 0 { &before_0 } else { &[] }, &mut ob);
		x.extend_from_slice(&oa.buf);
		y.extend_from_slice(&ob.buf);
	}
	r.check(same_bits(&x, &y), "a Note On at frame -32 of the first block: not as at frame 0");
	Ok(())
}

pub fn frames(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	for rate in [44100, 48000] {
		if rate < r.c.desc().min_rate || rate > r.c.desc().max_rate {
			continue;
		}
		let perf = performance(rate, &mut 1);
		let frames = 4 * rate as i64;
		for hz in [0, 500] {
			let run = |r: &mut Run, call: i64| -> Result<Vec<f32>, Stop> {
				let mut s = r.instance_at(rate, hz)?;
				let nc = s.channels();
				let mut out = vec![0.0; nc * frames as usize];
				let mut o = Out::new(nc, 1024);
				let (mut k, mut at, mut rng) = (0, 0i64, 777u32);
				while at < frames {
					rng = lcg(rng);
					let n = if call > 0 { call } else { 1 + (rng >> 8) as i64 % 1024 }.min(frames - at);
					s.process(n as usize, &on_time(&perf, &mut k, at, at + n), &mut o);
					for c in 0..nc {
						let to = c * frames as usize + at as usize;
						out[to..to + n as usize].copy_from_slice(o.channel(c, n as usize));
					}
					at += n;
				}
				Ok(out)
			};
			let reference = run(r, BLOCK)?;
			for call in [1, 33, 256, 480, 0] {
				let x = run(r, call)?;
				r.check(
					same_bits(&x, &reference),
					format_args!("{rate} Hz, control {hz} Hz: calls of {call} frames (0: random), not the 32-frame calls' samples"),
				);
			}
		}
	}
	Ok(())
}

/// the standard performance three times over with every Note On's id, `before(block)` acting on
/// the instance, and a burst of more notes than the component tracks (max_note_ids); then released
/// and drained until the tail has long passed
fn note_ids_through(r: &Run, s: &mut Subject, before: impl FnMut(&mut Subject, i64)) -> NoteIds {
	let rate = r.rate();
	let mut next = 0;
	let mut all: Vec<Ev> = Vec::new();
	for round in 0..3 {
		let shift = frames_of(1.7 * round as f64, rate); // (overlapping rounds: more notes than voices)
		all.extend(performance(rate, &mut next).into_iter().map(|e| Ev { frame: e.frame + shift, ..e }));
	}
	for i in 0..r.c.desc().max_note_ids.saturating_add(20) {
		let (ch, key) = ((i % 16) as u32, (30 + i / 16) as u32);
		all.push(Ev { frame: frames_of(5.5, rate) + 3 * i as i64, w0: ump2(0x9, ch, key), w1: 0x8000 << 16, note_id: next });
		all.push(Ev { frame: frames_of(6.5, rate) + 5 * i as i64, w0: ump2(0x8, ch, key), w1: 0x8000 << 16, note_id: -1 });
		next += 1;
	}
	all.sort_by_key(|e| e.frame);
	let mut ids = NoteIds::new(next as usize);
	let _ = render(s, &all, frames_of(7.0 + r.tail() + 1.0, rate), BLOCK, Some(&mut ids), before);
	ids.drain(s);
	ids
}

pub fn note_ids(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let mut s = r.instance(r.rate())?;
	let ids = note_ids_through(r, &mut s, |_, _| {});
	r.conform(ids.each_once(), format_args!("ids not back exactly once: {}", ids.describe()));
	Ok(())
}

pub fn note_ids_presets(r: &mut Run) -> Checked {
	let np = r.c.desc().num_presets;
	if !r.needs_midi() || np == 0 {
		return Ok(());
	}
	let mut s = r.instance(r.rate())?;
	let every = frames_of(0.37, r.rate()) / BLOCK;
	let mut next = 0;
	let ids = note_ids_through(r, &mut s, |s, b| {
		if b % every == 0 {
			s.set_preset(next % np);
			next += 1;
		}
	});
	r.conform(ids.each_once(), format_args!("ids not back exactly once with the presets changing: {}", ids.describe()));
	Ok(())
}

pub fn note_ids_reset(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let mut s = r.instance(r.rate())?;
	let (at, again) = (frames_of(1.0, r.rate()) / BLOCK, frames_of(6.0, r.rate()) / BLOCK);
	let ids = note_ids_through(r, &mut s, |s, b| {
		if b == at || b == again {
			s.reset();
		}
	});
	r.conform(ids.each_once(), format_args!("ids not back exactly once through reset(): {}", ids.describe()));
	Ok(())
}

pub fn note_ids_queue(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let rate = r.rate();
	// (MIDI taken at 500 Hz: a block's events wait for a step, the next block's come before it)
	let mut s = r.instance_at(rate, 500)?;
	let q = r.c.desc().max_events.min(1024); // (keys i / 16 < 128)
	let more = q / 2;
	let mut ids = NoteIds::new((q + more) as usize);
	let mut o = Out::new(s.channels(), NSC_BLOCK);
	let mut block = |s: &mut Subject, ev: &[Ev], ids: &mut NoteIds| {
		s.process(NSC_BLOCK, &ev.iter().map(|e| e.at(0)).collect::<Vec<_>>(), &mut o);
		ids.drain(s);
	};
	block(&mut s, &(0..q).map(|i| note(31, true, i, i)).collect::<Vec<_>>(), &mut ids);
	block(&mut s, &(q..q + more).map(|i| note(31, true, i, i)).collect::<Vec<_>>(), &mut ids);
	for _ in 2..8 {
		block(&mut s, &[], &mut ids);
	}
	block(&mut s, &(0..q).map(|i| note(0, false, i, -1)).collect::<Vec<_>>(), &mut ids);
	for _ in 0..frames_of(r.tail() + 1.0, rate) / BLOCK {
		block(&mut s, &[], &mut ids);
	}
	r.conform(
		ids.each_once(),
		format_args!("{q} Note Ons waiting for a step and {more} more: ids not back exactly once: {}", ids.describe()),
	);
	Ok(())
}

pub fn ended(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let rate = r.rate();
	let mut s = r.instance(rate)?;
	let mut o = Out::new(s.channels(), NSC_BLOCK);
	let mut ids = NoteIds::new(1100); // (101 .. 103, then 200 .. 1099)
	let mut blocks = |s: &mut Subject, n: i64, ev: &[Ev], ids: &mut NoteIds| -> usize {
		let mut got = 0;
		for b in 0..n {
			let e: Vec<_> = if b == 0 { ev.iter().map(|e| e.at(0)).collect() } else { Vec::new() };
			s.process(NSC_BLOCK, &e, &mut o);
			got += ids.drain(s);
		}
		got
	};
	// two notes held: neither comes back
	let held = blocks(&mut s, 100, &[note(0, true, 60 * 16, 101), note(5, true, 64 * 16 + 1, 102)], &mut ids);
	r.check(held == 0, format_args!("{held} ids back while their keys are held"));
	// the first released: back within its tail (or once the engine is idle), the other not
	let tail_blocks = frames_of(r.tail() + 0.1, rate) / BLOCK;
	let _ = blocks(&mut s, 1, &[note(0, false, 60 * 16, -1)], &mut ids);
	let mut after = 0;
	while ids.back(101) == 0 && after < tail_blocks {
		let _ = blocks(&mut s, 1, &[], &mut ids);
		after += 1;
	}
	r.check(
		ids.back(101) == 1,
		format_args!("a released note's id back {} times within the tail ({} s), not once", ids.back(101), r.tail()),
	);
	r.check(ids.back(102) == 0, "a held note's id came back with another's release");
	// another Note On on the held note's key takes it: its id back at once
	let _ = blocks(&mut s, 10, &[note(0, true, 64 * 16 + 1, 103)], &mut ids);
	r.check(ids.back(102) == 1, "a note whose key another Note On took: its id not back within 10 blocks");
	// more notes held than the component holds (max_notes) or tracks (max_note_ids): the oldest end
	let d = r.c.desc();
	let many = (d.max_notes.max(d.max_note_ids) + 1).min(d.max_events).min(900);
	let early = blocks(&mut s, 2, &(0..many).map(|i| note(i as i64 % BLOCK, true, i, 200 + i)).collect::<Vec<_>>(), &mut ids);
	r.check(
		early > 0,
		format_args!(
			"{many} notes held, more than are held ({}) or tracked ({}): no id back before a release",
			d.max_notes, d.max_note_ids
		),
	);
	Ok(())
}

pub fn output(r: &mut Run) -> Checked {
	let Some(out) = r.c.param_named("output") else {
		r.note(format_args!("{}: no parameter \"output\"", r.c.id()));
		return Ok(());
	};
	let (rate, out) = (r.rate(), out as i32);
	let perf = standard(rate);
	let with = |r: &mut Run, level: f32, touched: bool| -> Result<Vec<f32>, Stop> {
		let mut s = r.instance(rate)?;
		if touched {
			s.set_param(out, 0.73); // (and back: an untouched level)
		}
		s.set_param(out, level);
		Ok(play(&mut s, &perf, frames_of(3.0, rate)).out)
	};
	let one = with(r, 1.0, false)?;
	r.check(r.c.params()[out as usize].def == 1.0, format_args!("output's default {}", r.c.params()[out as usize].def));
	let again = with(r, 1.0, true)?;
	r.check(same_bits(&again, &one), "output written to 0.73 and back to 1: not the untouched samples");
	let (half, twice) = (with(r, 0.5, false)?, with(r, 2.0, false)?);
	let exact = one.iter().zip(&half).zip(&twice).all(|((&x, &h), &t)| h == x * 0.5 && t == x * 2.0);
	r.check(exact, "output at 0.5 and 2: not exactly half and double");
	r.check(one.iter().any(|&x| x != 0.0), "the standard performance: silence");
	Ok(())
}

pub fn silence(r: &mut Run) -> Checked {
	let rate = r.rate();
	let perf = standard(rate);
	let (from, frames) = (frames_of(3.2 + r.tail(), rate), frames_of(3.2 + r.tail() + 0.5, rate));
	let presets = r.presets();
	let mut not_zero = 0;
	for &p in &presets {
		let mut s = r.start(rate, p)?;
		let out = play(&mut s, &perf, frames);
		let after = &out.out[(from / BLOCK) as usize * NSC_BLOCK * s.channels()..];
		let nonzero = after.iter().filter(|&&x| x != 0.0).count();
		let subnormal = after.iter().filter(|&&x| x != 0.0 && x.abs() < f32::MIN_POSITIVE).count();
		let worst = after.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
		r.conform(subnormal == 0, format_args!("preset {p}: {subnormal} subnormal samples after the tail"));
		r.conform(worst < 1e-6, format_args!("preset {p}: {worst} after the tail, above -120 dBFS"));
		not_zero += (nonzero > 0) as usize;
	}
	r.note(format_args!("{}: {not_zero} of {} presets leave samples after the tail that are not exactly 0", r.c.id(), presets.len()));
	Ok(())
}

/// one random parameter value: mostly in range, often the extremes, sometimes far outside or NaN
fn random_value(u: u32, p: &NscParam) -> f32 {
	let span = p.max - p.min;
	match u % 7 {
		0 => p.min,
		1 => p.max,
		2 => p.min - 10.0 * span - 1.0,
		3 => p.max + 10.0 * span + 1.0,
		4 => f32::NAN,
		_ => p.min + (u >> 8) as f32 * (1.0 / 16_777_216.0) * span,
	}
}

pub fn memory(r: &mut Run) -> Checked {
	let d = r.c.desc();
	for rate in [d.min_rate, r.rate(), d.max_rate] {
		let mut s = r.instance(rate)?;
		let mut seed = 99u32;
		let ps = r.c.params();
		let out = render(&mut s, &random_events(rate as u32, rate, 4.0), frames_of(4.5, rate), 0, None, |s, b| {
			seed = lcg(seed);
			if d.num_params > 0 && seed.is_multiple_of(4) {
				let i = (seed >> 8) % d.num_params as u32;
				s.set_param(i as i32, random_value(seed.wrapping_mul(2_654_435_761), &ps[i as usize]));
			}
			if d.num_presets > 0 && b % 400 == 0 {
				s.set_preset(((seed >> 4) % d.num_presets as u32) as i32);
			}
		});
		// (extreme parameters may be loud: only blow-ups fail)
		r.check(out.finite() && out.peak < 2.0 * PEAK, format_args!("{rate} Hz: peak {}, {} samples not finite", out.peak, out.nonfinite));
		r.guards(&s, format_args!("{rate} Hz"));
	}
	Ok(())
}

pub fn voices(r: &mut Run) -> Checked {
	let rate = r.rate();
	let run = |r: &mut Run, press: bool| -> Result<Vec<f32>, Stop> {
		let mut s = r.instance(rate)?;
		let mut v = vec![NscVoice { pitch: 69.0, ..NOTE_AT_REST }; r.voices() as usize];
		let g = INSTRUMENT_AT_REST;
		let mut o = Out::new(s.channels(), NSC_BLOCK);
		let mut all = Vec::new();
		for _ in 0..frames_of(1.0, rate) / BLOCK {
			if press {
				// a key pressed over 20 ms, held
				let c = &mut v[0];
				let np = (c.pressure + 0.05).min(0.7);
				let starts = c.starts.wrapping_add((c.gate == 0) as u32); // (the press: a new note)
				*c = NscVoice { pitch: 60.0, pressure: np, pressure_rate: np - c.pressure, gate: 1, velocity: 0.5, starts, ..*c };
			}
			s.process_voices(&v, &g, &mut o);
			all.extend_from_slice(&o.buf);
		}
		r.guards(&s, if press { "a pressed voice" } else { "at rest" });
		Ok(all)
	};
	let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
	let (rest, pressed) = (run(r, false)?, run(r, true)?);
	r.check(peak(&rest) < 1e-5, format_args!("at rest: peak {}", peak(&rest)));
	r.check(peak(&pressed) > 1e-3 && peak(&pressed).is_finite(), format_args!("a pressed voice: peak {}", peak(&pressed)));
	let again = run(r, true)?;
	r.check(same_bits(&pressed, &again), "the same controls, other samples");
	Ok(())
}

/// what a preset's sound is held to: 2 s of the standard performance
fn sound(s: &mut Subject, rate: i32) -> Rendered {
	play(s, &standard(rate), frames_of(2.0, rate))
}

pub fn load_values(r: &mut Run) -> Checked {
	let rate = r.rate();
	let n = r.c.desc().num_params - 1; // (without "output")
	if n < 0 {
		r.note(format_args!("{}: no parameters", r.c.id()));
		return Ok(());
	}
	let mut s = r.instance(rate)?;
	let before = s.values();
	let values = vec![0.0; n as usize + 1];
	for count in [n + 1, n - 1].into_iter().filter(|&k| k >= 0) {
		r.check(s.load_values(&values, count) == 0, format_args!("load_values() of {count} values, not {n}: taken"));
	}
	r.check(same_bits(&s.values(), &before), "load_values() refused: the values changed");
	for p in r.presets() {
		let a = r.start(rate, p)?;
		let v = a.values();
		let mut b = r.instance(rate)?;
		r.require(b.load_values(&v, n) == 1, format_args!("preset {p}: load_values() of its {n} values refused"))?;
		r.check(same_bits(&b.values(), &v), format_args!("preset {p}: load_values() reads back other values"));
		if r.midi() {
			// (a component with preset files: its own file of the same values loads as they do)
			let mut c = r.instance(rate)?;
			let (len, file) = a.save_preset("t", 1 << 16);
			r.require(len > 0 && c.load_preset(Some(&file[..len as usize])).0 == 1, format_args!("preset {p}: its file doesn't load"))?;
			r.check(same_bits(&b.values(), &c.values()), format_args!("preset {p}: load_values() and load_preset() give other values"));
			let (x, y) = (sound(&mut b, rate), sound(&mut c, rate));
			r.check(same_bits(&x.out, &y.out), format_args!("preset {p}: load_values() and load_preset() sound different"));
		}
	}
	Ok(())
}

pub fn preset_files(r: &mut Run) -> Checked {
	if !r.needs_midi() {
		return Ok(());
	}
	let rate = r.rate();
	for p in [-1].into_iter().chain(0..r.c.desc().num_presets) {
		let at = if p < 0 { "the defaults".to_string() } else { format!("preset {p}") };
		let mut a = r.start(rate, p)?;
		let (n, file) = a.save_preset("t", 1 << 16);
		r.require(n > 0, format_args!("{at}: save_preset() wrote nothing into 64 KB"))?;
		let text = &file[..n as usize];
		r.check(
			file[n as usize] == 0 && !text.contains(&0),
			format_args!("{at}: save_preset()'s {n} bytes, not a NUL-terminated text of them"),
		);
		r.check(a.save_preset("t", n as usize).0 == 0, format_args!("{at}: save_preset() into {n} bytes, no room for its NUL: not 0"));
		r.check(a.save_preset("t", n as usize + 1).0 == n, format_args!("{at}: save_preset() into exactly its room: not its length"));
		let mut b = r.instance(rate)?;
		let (loaded, rep) = b.load_preset(Some(text));
		r.require(loaded == 1 && rep.loaded == 1, format_args!("{at}: its own file refused: {}", text_of(rep.error)))?;
		r.check(
			rep.exact == 1 && rep.clamped + rep.skipped + rep.missing == 0 && rep.error.is_null(),
			format_args!("{at}: its own file not exact (clamped {}, skipped {}, missing {})", rep.clamped, rep.skipped, rep.missing),
		);
		r.check(b.preset() == -1, format_args!("{at}: a file loaded, preset() {}", b.preset()));
		r.check(same_bits(&a.values(), &b.values()), format_args!("{at}: its file loads other values"));
		let (_, again) = b.save_preset("t", 1 << 16);
		r.check(again == file, format_args!("{at}: saved again after loading, another file"));
		let (x, y) = (sound(&mut a, rate), sound(&mut b, rate));
		r.check(same_bits(&x.out, &y.out), format_args!("{at}: its file loaded sounds different"));
	}
	// refused, nothing changed: another engine's preset, text that isn't a preset, none
	let mut s = r.start(rate, r.ends()[1])?;
	let before = s.values();
	let other =
		format!("{{\"format\": \"awva-preset/1\", \"engine\": {{\"id\": \"{}_other\"}}, \"title\": \"t\", \"params\": {{}}}}", r.c.id());
	let (k, rep) = s.load_preset(Some(other.as_bytes()));
	r.check(
		k == 0 && rep.loaded == 0 && text_of(rep.error) == "another engine's preset",
		format_args!("another engine's preset: {k}, \"{}\"", text_of(rep.error)),
	);
	let (k, rep) = s.load_preset(Some(br#"{"format": "awva-preset/1", "params": {"x": }"#));
	r.check(k == 0 && rep.loaded == 0 && !rep.error.is_null(), format_args!("text that isn't a preset: {k}, \"{}\"", text_of(rep.error)));
	r.check(s.load_preset(None).0 == 0, "no text (NULL, 0): taken");
	r.check(same_bits(&s.values(), &before), "a refused preset changed the values");
	Ok(())
}

fn text_of(s: *const std::ffi::c_char) -> &'static str {
	if s.is_null() { "(none)" } else { text(s) }
}

pub fn embedded(r: &mut Run) -> Checked {
	if r.midi() {
		r.note(format_args!("{}: a MIDI side (max_events {}): not an embedded host's component", r.c.id(), r.c.desc().max_events));
		return Ok(());
	}
	let d = r.c.desc();
	r.check(
		d.max_note_ids == 0 && d.max_notes == 0,
		format_args!("no MIDI side, yet {} note ids and {} notes", d.max_note_ids, d.max_notes),
	);
	let mut s = r.instance(r.rate())?;
	r.check(s.mode(NSC_MODE_MONO, 1) == 0, "no MIDI side, yet mono (NSC_MODE_MONO) taken");
	for frames in [1, 32, 480] {
		let mut o = Out::new(s.channels(), frames);
		o.buf.fill(1.0);
		s.process(frames, &[note(0, true, 60 * 16, 7).at(0)], &mut o);
		r.check(o.buf.iter().all(|&x| x == 0.0), format_args!("process() of {frames} frames: not silence"));
	}
	let mut ids = [0i32; 4];
	r.check(s.ended(&mut ids) == 0 && s.active_voices() == 0, "process() of a Note On: a voice active, or an id ended");
	let (k, rep) = s.load_preset(Some(b"{}"));
	r.check(k == 0 && !rep.error.is_null(), format_args!("a preset as text: {k}, not refused with an error"));
	r.check(s.save_preset("t", 1 << 16).0 == 0, "a preset saved as text");
	Ok(())
}

pub fn hash(r: &mut Run) -> Checked {
	let rate = r.rate();
	let mut s = r.instance(rate)?;
	let out = play(&mut s, &standard(rate), frames_of(r.perf_seconds(), rate));
	let h = format!("{:016x}", hash_samples(&out.out));
	r.note(format_args!("{} at {rate} Hz, {} voices, its default preset: hash {h}", r.c.id(), r.voices()));
	if let Some(want) = r.expect() {
		let want = want.to_string();
		r.check(want == h, format_args!("hash {h}, expected {want}"));
	}
	Ok(())
}
