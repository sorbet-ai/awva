// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engine as it declares itself and as it plays: its declaration, the host profile, silence
//! at rest, the release, reset, determinism, independent instances, random playing, voice
//! stealing, the cost.
//!   info            the declaration is complete and consistent
//!   profile         it fits the host profile (its regions, its share of the processor)
//!   init            silent and idle with no input; the first note sounds
//!   release         silent and idle within its declared tail after the last release
//!   reset           back to silence, the preset and the live parameter values kept; afterwards it
//!                   plays exactly as a fresh engine with that preset and those values
//!   determinism     the same input gives the same output, bit for bit
//!   independence    two instances don't share state (no globals)
//!   fuzz            random playing and parameter writes, every preset: finite and bounded
//!   voice_stealing  note jumps on held voices, instant re-strikes, every voice at once
//!   cpu             a smoke check: the worst case (every voice, full pressure) runs much faster
//!                   than real time on the PC
use std::time::Instant;

use awva_component::abi::NSC_BLOCK as BLOCK;
use awva_component::conformance::Conformance;
use awva_component::dsp::input;
use awva_host::{cstr, text};

use crate::contract::play::{Keys, SR, Stats, blocks, fuzz_render, hold, phrase, play, same_bits};
use crate::contract::{Report, Subject, check};
use crate::json::g;

pub fn info(s: &Subject, r: &mut Report) {
	let d = s.desc();
	let n = s.name();
	check!(r, !n.is_empty(), "{n}: an id");
	check!(r, s.c.summary().len() > 10, "{n}: a summary");
	check!(r, d.channels == 1 || d.channels == 2, "{n}: {} channels", d.channels);
	let short = text(d.short_name).len();
	check!(r, (1..=6).contains(&short), "{n}: a short name of 1 to 6 characters, not {short}");
	check!(r, d.colour != 0 && d.colour <= 0xffffff, "{n}: a colour, 0xrrggbb, not {:#x}", d.colour); // (every engine has one)
	check!(r, d.max_voices >= 1, "{n}: max_voices {}", d.max_voices);
	check!(r, d.cost > 0.0, "{n}: a cost");
	check!(r, d.tail_seconds > 0.0 && d.tail_seconds <= 30.0, "{n}: a tail of 0 to 30 s, not {}", d.tail_seconds);
	check!(r, d.inputs & input::PRESSURE != 0, "{n}: it reads pressure");
	check!(r, d.hot_bytes > 0, "{n}: a hot region");
	check!(r, d.num_presets >= 0, "{n}: {} presets", d.num_presets);
	let last = s.c.params().last().map(|p| text(p.name));
	check!(r, last == Some("output"), "{n}: its parameters end with \"output\" (nsc.h), not {last:?}");
	let e = s.fresh(-1);
	check!(r, e.voices() == s.voices, "{n}: {} voices after init({})", e.voices(), s.voices);
	let np = d.num_presets;
	check!(r, if np > 0 { (0..np).contains(&e.preset()) } else { e.preset() == -1 }, "{n}: preset {} after init", e.preset());
	r.note(format!(
		"{n}: {np} presets, {} parameters, hot {} B, stream {} B, bulk {} B",
		s.params().len(),
		d.hot_bytes,
		d.stream_bytes,
		d.bulk_bytes
	));
}

pub fn profile(s: &Subject, r: &mut Report) {
	let (d, h) = (s.desc(), &s.profile);
	let f = h.fit(d);
	r.note(format!(
		"{} on {}: {} % of the processor, hot {} of {} B, stream {} of {} B, bulk {} of {} B",
		s.name(),
		h.name,
		g(100.0 * f.cpu, 6),
		d.hot_bytes,
		h.hot_max,
		d.stream_bytes,
		h.stream_max,
		d.bulk_bytes,
		h.bulk_max
	));
	check!(r, f.hot, "the hot region fits");
	check!(r, f.stream, "the stream region fits");
	check!(r, f.bulk, "the bulk region fits");
	check!(r, f.cpu < 1.0, "the processor's share");
}

pub fn init(s: &Subject, r: &mut Report) {
	for p in s.presets() {
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		let idle = hold(&mut e, &mut k, blocks(1.0, SR), None);
		let at = s.label(p);
		check!(r, idle.nonfinite == 0, "preset {at}: {} non-finite samples at rest", idle.nonfinite);
		check!(r, idle.peak < 2.5e-6, "preset {at}: silent at rest, not {}", g(idle.peak as f64, 6));
		check!(r, e.active_voices() == 0, "preset {at}: idle at rest, not {} voices", e.active_voices());
		k.press(0, 60.0, 0.7);
		let note = hold(&mut e, &mut k, blocks(1.0, SR), None);
		check!(r, note.nonfinite == 0, "preset {at}: {} non-finite samples in a note", note.nonfinite);
		check!(r, note.peak > 2.5e-4, "preset {at}: a note sounds, its peak {}", g(note.peak as f64, 6));
		check!(r, note.peak < s.peak_playing(), "preset {at}: a note's peak {}", g(note.peak as f64, 6));
	}
}

pub fn release(s: &Subject, r: &mut Report) {
	let tail = s.desc().tail_seconds;
	let mut worst = 0.0f32;
	for p in s.presets() {
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		let st = play(&mut e, &mut k, blocks(1.5 + tail as f64 + 0.5, SR), None, |b, k, _| phrase(k, b, 0.0));
		let at = s.label(p);
		check!(r, st.nonfinite == 0, "preset {at}: {} non-finite samples", st.nonfinite);
		let silent_after = st.silent_after(1.5);
		worst = worst.max(silent_after);
		check!(
			r,
			silent_after <= tail,
			"preset {at}: silent {} s after the last release (declared {} s)",
			g(silent_after as f64, 6),
			g(tail as f64, 6)
		);
		check!(r, e.active_voices() == 0, "preset {at}: {} voices active after the tail", e.active_voices());
	}
	r.note(format!("{}: silent {} s after the last release (declared {} s)", s.name(), g(worst as f64, 6), g(tail as f64, 6)));
}

pub fn reset(s: &Subject, r: &mut Report) {
	let params = s.params();
	for p in s.presets() {
		let at = s.label(p);
		let mut e = s.fresh(p);
		// live edits: every parameter to a point between its value and its maximum
		let mut want = Vec::new();
		for (i, d) in params.iter().enumerate() {
			let v = e.param(i);
			e.set_param(i, v + 0.37 * (d.max - v));
			want.push(e.param(i));
		}
		let mut k = Keys::new(e.voices(), SR);
		play(&mut e, &mut k, blocks(0.5, SR), None, |b, k, _| phrase(k, b, 0.0));
		e.reset();
		check!(r, e.preset() == p, "preset {at}: the preset after reset, not {}", e.preset());
		for (i, d) in params.iter().enumerate() {
			check!(r, e.param(i) == want[i], "preset {at}: {} after reset: {} (set {})", text(d.name), e.param(i), want[i]);
		}
		let mut rest = Keys::new(e.voices(), SR);
		let quiet = hold(&mut e, &mut rest, blocks(0.2, SR), None);
		check!(r, quiet.peak < 2.5e-6, "preset {at}: silent after reset, not {}", g(quiet.peak as f64, 6));
		check!(r, e.active_voices() == 0, "preset {at}: idle after reset, not {} voices", e.active_voices());
		// and from here exactly as a fresh engine with that preset and those values loaded at once
		// (no glide: nothing sounded since the reset; made after this one is done: the independence
		// of instances is a check of its own)
		let (mut a, mut b) = (Vec::new(), Vec::new());
		let mut k1 = Keys::new(e.voices(), SR);
		play(&mut e, &mut k1, blocks(2.0, SR), Some(&mut a), |n, k, _| phrase(k, n, 0.0));
		let mut f = s.fresh(p);
		check!(r, f.load_values(&want), "preset {at}: load_values() of the edited values refused");
		let mut k2 = Keys::new(f.voices(), SR);
		hold(&mut f, &mut k2, blocks(0.2, SR), None);
		play(&mut f, &mut k2, blocks(2.0, SR), Some(&mut b), |n, k, _| phrase(k, n, 0.0));
		check!(r, same_bits(&a, &b), "preset {at}: after reset as a fresh engine, bit for bit");
	}
}

pub fn determinism(s: &Subject, r: &mut Report) {
	for p in s.presets() {
		// (one after the other: two at once is the independence check)
		let once = || fuzz_render(&mut s.fresh(p), s.params(), 11u32.wrapping_add(p as u32), blocks(2.0, SR)).0;
		let first = once();
		check!(r, same_bits(&first, &once()), "preset {}: the same input, the same output", s.label(p));
	}
}

pub fn independence(s: &Subject, r: &mut Report) {
	let p = *s.presets().last().expect("a preset or none");
	let alone = |transpose: f32| {
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		let mut out = Vec::new();
		play(&mut e, &mut k, blocks(2.0, SR), Some(&mut out), |b, k, _| phrase(k, b, transpose));
		out
	};
	let (alone_a, alone_b) = (alone(0.0), alone(5.0));
	// interleaved, block by block
	let (mut c, mut d) = (s.fresh(p), s.fresh(p));
	let (mut kc, mut kd) = (Keys::new(c.voices(), SR), Keys::new(d.voices(), SR));
	let (mut both_c, mut both_d) = (Vec::new(), Vec::new());
	for n in 0..blocks(2.0, SR) {
		play(&mut c, &mut kc, 1, Some(&mut both_c), |_, k, _| phrase(k, n, 0.0));
		play(&mut d, &mut kd, 1, Some(&mut both_d), |_, k, _| phrase(k, n, 5.0));
	}
	check!(r, same_bits(&alone_a, &both_c), "the first instance as alone");
	check!(r, same_bits(&alone_b, &both_d), "the second instance as alone");
}

pub fn fuzz(s: &Subject, r: &mut Report) {
	let c = s.conformance;
	if c.fuzz_peak != Conformance::DEFAULT.fuzz_peak {
		// a declared bound: measured, with its reason
		let why = cstr(c.fuzz_peak_why);
		check!(r, why.is_some(), "{} declares fuzz_peak {} without a why", s.name(), g(c.fuzz_peak as f64, 6));
		r.note(format!(
			"{}: fuzz_peak {} ({})",
			s.name(),
			g(c.fuzz_peak as f64, 6),
			why.map_or("no reason given".into(), |w| w.to_string_lossy())
		));
	}
	for p in s.presets() {
		let (_, st) = fuzz_render(&mut s.fresh(p), s.params(), 1u32.wrapping_add((p + 1) as u32), blocks(4.0, SR));
		check!(r, st.nonfinite == 0, "preset {}: {} non-finite samples", s.label(p), st.nonfinite);
		check!(
			r,
			st.peak <= s.peak_fuzz(),
			"preset {}: the peak {} (fuzz_peak {})",
			s.label(p),
			g(st.peak as f64, 6),
			g(s.peak_fuzz() as f64, 6)
		);
	}
}

pub fn voice_stealing(s: &Subject, r: &mut Report) {
	let tail = s.desc().tail_seconds;
	for p in s.presets() {
		let mut e = s.fresh(p);
		let nv = e.voices() as usize;
		let mut k = Keys::new(nv as i32, SR);
		let st: Stats = play(&mut e, &mut k, blocks(4.0 + tail as f64 + 0.5, SR), None, |b, k, _| {
			let t = b as f64 * BLOCK as f64 / SR as f64;
			if t < 1.0 {
				// a held voice jumps every 0.1 s across the range, never released
				if b % blocks(0.1, SR) == 0 {
					k.press(0, (20 + (b / blocks(0.1, SR) * 37) % 91) as f32, 0.7);
				}
			} else if t < 2.0 {
				// every voice: 30 ms notes, re-struck one block after the release at a new pitch
				k.release(0);
				let phase = b % blocks(0.03, SR);
				for v in 0..nv {
					let c = &mut k.vc[v];
					if phase == 0 {
						c.pressure = 0.0; // released at once
						c.pressure_rate = -0.8;
						k.target[v] = 0.0;
					} else if phase == 1 {
						c.pitch = (30 + (v as i32 * 7 + b) % 70) as f32;
						c.pressure = 0.9; // struck at once
						c.pressure_rate = 1.0;
						k.target[v] = 0.9;
					}
				}
			} else if t < 4.0 {
				// every voice at full pressure, a cluster, then all released
				if b == blocks(2.0, SR) {
					for v in 0..nv {
						k.press(v, (40 + 5 * v) as f32, 1.2);
					}
				}
				if b == blocks(3.5, SR) {
					k.release_all();
				}
			}
		});
		let at = s.label(p);
		check!(r, st.nonfinite == 0, "preset {at}: {} non-finite samples", st.nonfinite);
		check!(r, st.peak <= s.peak_playing(), "preset {at}: the peak {}", g(st.peak as f64, 6));
		let silent_after = st.silent_after(3.5);
		check!(
			r,
			silent_after <= tail + 0.1,
			"preset {at}: silent {} s after the release (declared {} s)",
			g(silent_after as f64, 6),
			g(tail as f64, 6)
		);
		check!(r, e.active_voices() == 0, "preset {at}: {} voices active after the tail", e.active_voices());
	}
}

pub fn cpu(s: &Subject, r: &mut Report) {
	let mut e = s.fresh(*s.presets().last().expect("a preset or none"));
	let nv = e.voices();
	let mut k = Keys::new(nv, SR);
	for v in 0..nv as usize {
		k.press(v, (36 + 4 * v) as f32, 1.0);
	}
	let t0 = Instant::now();
	let st = play(&mut e, &mut k, blocks(2.0, SR), None, |b, k, _| phrase(k, b % blocks(1.4, SR), 0.0));
	let rt = t0.elapsed().as_secs_f64() / 2.0;
	r.note(format!(
		"{}: {nv} voices at full pressure: {} % of real time on this PC (declared: {} instructions a voice and frame on the reference)",
		s.name(),
		g(100.0 * rt, 6),
		g(s.desc().cost as f64, 6)
	));
	check!(r, st.nonfinite == 0, "{} non-finite samples", st.nonfinite);
	check!(r, rt < 0.5, "{} % of real time", g(100.0 * rt, 6));
}
