// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The host's denormal guard (NSC_MODE_KEEP_DENORMALS 0: the component runs process() with
//! subnormals flushed, nsc/no_denormals.h) and the engine's tail (docs/conformance.md). On a PC a
//! decaying state in the subnormal range costs tens of cycles an operation, so an engine left in a
//! subnormal tail spends many times its silent cost on nothing anyone hears.
//!   ftz_guard  with the guard: finite, silent after the release, and 24-bit PCM the same as without
//!   denormals  with the guard: after the tail no subnormal sample and nothing above -132 dBFS
//!              (whether it is exactly 0 is reported). Without it (the host's own mode, IEEE) the
//!              subnormal samples after the tail and their cost are reported, not failed: the guard
//!              is the agreed design.
use std::time::Instant;

use awva_component::abi::NSC_BLOCK as BLOCK;
use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};

use crate::contract::measure::{pcm24, subnormal};
use crate::contract::play::{INAUDIBLE, Keys, SILENT, SR, blocks, gate_of, phrase};
use crate::contract::{Report, Subject, check};
use crate::json::g;

/// the C++ suite's 14-digit pi: its phrase, sample for sample
#[allow(clippy::approx_constant)]
const PI_14: f64 = 3.141_592_653_589_79;

/// Notes being played (strikes, slurs, pressures to 1.5, timbre, shake, pedal, staccato) for 4 s,
/// then everything released (8 s, or the declared tail and a second), where decaying states reach
/// the subnormal range; the samples, and how many of them are the playing's
fn guard_render(s: &Subject, preset: i32, flushed: bool) -> (Vec<f32>, usize) {
	let mut e = s.fresh_at(preset, SR, flushed);
	let nv = e.voices() as usize;
	let mut vc = vec![NOTE_AT_REST; nv];
	let mut g = INSTRUMENT_AT_REST;
	let (mut target, mut rate) = (vec![0.0f32; nv], vec![0.0f32; nv]);
	let mut rng = 0x9e37_79b9_u32.wrapping_add((preset + 1) as u32);
	let mut u = || {
		rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		(rng >> 8) as f32 * (1.0 / 16_777_216.0)
	};
	let playing = blocks(4.0, SR);
	let total = playing + blocks(8.0f64.max(s.desc().tail_seconds as f64 + 1.0), SR);
	let mut out = Vec::with_capacity(total as usize * BLOCK);
	for b in 0..total {
		let t = b as f64 * BLOCK as f64 / SR as f64;
		for i in 0..nv {
			let (c, tg, rt) = (&mut vc[i], &mut target[i], &mut rate[i]);
			if b < playing {
				if u() < 0.02 || b == 0 {
					// a new event on this voice
					let x = u();
					if x < 0.15 {
						*tg = 0.0;
					} else {
						if c.pressure == 0.0 || x < 0.5 {
							c.pitch = 24.0 + 84.0 * u();
						}
						*tg = 1.5 * u();
					}
					*rt = if u() < 0.4 { 10.0 } else { 0.002 + 0.2 * u() }; // a strike in one block, or a slope
				}
				if b > playing - blocks(0.6, SR) && b % 8 == 0 {
					*tg = if *tg > 0.0 { 0.0 } else { 1.0 }; // staccato
				}
				u(); // (the draw a second per-note controller took: the same phrase as before)
				c.timbre = (c.timbre + 0.2 * (u() - 0.5)).clamp(-1.0, 1.0);
			} else {
				*tg = 0.0;
				*rt = 0.01;
			}
			let (before, d) = (c.pressure, *tg - c.pressure);
			c.pressure = 0.0f32.max(if d.abs() <= *rt { *tg } else { c.pressure + if d > 0.0 { *rt } else { -*rt } });
			c.pressure_rate = ((c.pressure - before) * (SR as f32 / BLOCK as f32) * 0.0125).clamp(-1.0, 1.0);
			gate_of(c);
		}
		if b < playing {
			let sn = (2.0 * PI_14 * 6.0 * t).sin();
			g.motion.accel_g = (if t > 2.0 { 1.0 + 1.5 * sn * sn } else { 1.0 }) as f32;
			g.sustain = (0.5 + 0.5 * (0.7 * t).sin()) as f32;
		} else {
			g = INSTRUMENT_AT_REST;
		}
		out.extend_from_slice(e.block(&vc, &g));
	}
	(out, playing as usize * BLOCK)
}

pub fn ftz_guard(s: &Subject, r: &mut Report) {
	for p in s.presets() {
		let at = s.label(p);
		let ((ieee, playing), (ftz, _)) = (guard_render(s, p, false), guard_render(s, p, true));
		if !check!(r, ieee.len() == ftz.len(), "preset {at}: the same length") {
			continue;
		}
		let quiet = playing + blocks(s.desc().tail_seconds as f64 + 0.2, SR) as usize * BLOCK; // (the release takes up to 0.1 s)
		let (mut nonfinite, mut loud_after, mut pcm, mut changed, mut max_diff) = (0, 0, 0, 0, 0.0f64);
		for (i, (&a, &b)) in ieee.iter().zip(&ftz).enumerate() {
			nonfinite += !b.is_finite() as usize;
			loud_after += (i >= quiet && b.abs() > SILENT) as usize;
			pcm += (pcm24(a) != pcm24(b)) as usize;
			if a.to_bits() != b.to_bits() {
				changed += 1;
				max_diff = max_diff.max((a as f64 - b as f64).abs());
			}
		}
		if changed > 0 {
			r.note(format!("{} preset {p}: {changed} samples changed, the largest by {}", s.name(), g(max_diff, 6)));
		}
		check!(r, nonfinite == 0, "preset {at}: {nonfinite} non-finite samples under the guard");
		r.conform("silence", p, loud_after == 0, || format!("preset {at}: {loud_after} samples above {SILENT} after the declared tail")); // silent once the tail has passed
		check!(r, pcm == 0, "preset {at}: {pcm} samples differ in 24-bit PCM"); // 24-bit PCM: byte for byte
	}
}

/// the phrase's tail: the second after the declared tail
struct Tail {
	/// samples not 0, subnormal; the largest
	nonzero: usize,
	subnormal: usize,
	worst: f32,
	/// a block after the tail against a held block (time)
	cost: f64,
}

/// the phrase (released at 1.5 s), then the tail and 1 s more: the last second
fn after_tail(s: &Subject, p: i32, flushed: bool) -> Tail {
	let tail = s.desc().tail_seconds as f64;
	let mut e = s.fresh_at(p, SR, flushed);
	let mut k = Keys::new(e.voices(), SR);
	let (from, n) = (blocks(1.5 + tail, SR), blocks(1.5 + tail + 1.0, SR));
	let mut t = Tail { nonzero: 0, subnormal: 0, worst: 0.0, cost: 0.0 };
	let (mut held, mut after, mut nheld) = (0.0f64, 0.0f64, 0);
	for b in 0..n {
		k.step();
		phrase(&mut k, b, 0.0);
		let t0 = Instant::now();
		let out = *e.block(&k.vc, &k.g);
		let ns = t0.elapsed().as_nanos() as f64;
		if b >= blocks(0.5, SR) && b < blocks(1.4, SR) {
			held += ns;
			nheld += 1;
		}
		if b < from {
			continue;
		}
		after += ns;
		for x in out {
			t.nonzero += (x != 0.0) as usize;
			t.subnormal += subnormal(x) as usize;
			t.worst = t.worst.max(x.abs());
		}
	}
	t.cost = if held > 0.0 { (after / (n - from) as f64) / (held / nheld as f64) } else { 0.0 };
	t
}

pub fn denormals(s: &Subject, r: &mut Report) {
	let presets = s.presets();
	let raw: Vec<Tail> = presets.iter().map(|&p| after_tail(s, p, false)).collect();
	let stuck = raw.iter().filter(|t| t.subnormal > 0).count();
	let most = raw.iter().map(|t| t.subnormal).max().unwrap_or(0);
	let cost = raw.iter().map(|t| t.cost).fold(0.0, f64::max);
	r.note(format!(
		"{} raw [denormals.raw]: {stuck} of {} presets end in a subnormal tail (up to {most} subnormal samples a second); a block after the tail costs up to {} x a held block",
		s.name(),
		presets.len(),
		g(cost, 6)
	));
	if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
		r.note("the guard flushes nothing on this CPU: the guarded check is skipped");
		return;
	}
	let mut not_zero = 0;
	for &p in &presets {
		let t = after_tail(s, p, true);
		let quiet = t.subnormal == 0 && t.worst < INAUDIBLE;
		r.conform("denormals", p, quiet, || {
			format!(
				"preset {}: after the tail {} subnormal samples, the largest {} ({} not 0)",
				s.label(p),
				t.subnormal,
				g(t.worst as f64, 6),
				t.nonzero
			)
		});
		not_zero += (t.nonzero > 0) as usize;
	}
	r.note(format!(
		"{} guarded: {not_zero} of {} presets leave tiny normal samples after the tail (not exactly 0)",
		s.name(),
		presets.len()
	));
}
