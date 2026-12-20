// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! repress (docs/conformance.md): a note pressed again while its voice still sounds its release
//! (the same note played again, or a key path that gives a slur the voice the note had) is a new
//! press. It speaks as a fresh press does, with its strike, its rise and its attack, over the tail.
//! Every preset, on the middle of its tuning range, soft (a press to 0.25 over 80 ms) and firm (to
//! 0.6 over 12 ms). The note is held 0.5 s, released, and pressed again 60 or 150 ms later on the
//! same voice, which is still sounding. The re-pressed note must come within 12 dB of the fresh
//! note's sustain (its mean level from 100 to 300 ms after the press) at most 50 ms later than the
//! fresh note does. A tail still that loud counts as having arrived; a chorus or a slow beat
//! between detuned reeds (whose phase the tail keeps) doesn't matter, only the arrival.
use awva_component::abi::NSC_BLOCK as BLOCK;

use crate::contract::play::{Keys, SR, blocks, gate_of, play};
use crate::contract::{Report, Subject};
use crate::json::g;

const HOLD: f64 = 0.5; // s, the first press
const LOOK: f64 = 0.3; // s, the onset compared
const SUS_FROM: f64 = 0.1; // s, the fresh note's sustain from here to LOOK
const DROP_DB: f32 = 12.0; // (a slow beat between detuned reeds can null 8 dB)
const LATE_MS: f32 = 50.0;
const WIN: usize = SR as usize / 200; // 5 ms

/// 5 ms power of x from sample a, one value per window, n windows
fn power(x: &[f32], a: usize, n: usize) -> Vec<f64> {
	let mut e = vec![0.0f64; n];
	for (w, ew) in e.iter_mut().enumerate() {
		let s = a + w * WIN;
		if s + WIN > x.len() {
			break;
		}
		*ew = x[s..s + WIN].iter().fold(0.0f64, |acc, &v| acc + v as f64 * v as f64) / WIN as f64;
	}
	e
}

/// a press of voice 0 to level over rise seconds from block b0 (to 0: a release over 15 ms), the
/// pressure rate as Keys gives it
struct Press {
	b0: i32,
	level: f32,
	rise: f32,
}

impl Press {
	fn apply(&self, k: &mut Keys, b: i32, from: f32) {
		let t = (b - self.b0 + 1) as f32 * BLOCK as f32 / SR as f32;
		let c = &mut k.vc[0];
		let span = if self.level > from { self.rise } else { 0.015 };
		let p = from + (self.level - from) * (t / span).min(1.0);
		c.pressure_rate = ((p - c.pressure) * (SR as f32 / BLOCK as f32) * 0.0125).clamp(-1.0, 1.0);
		c.pressure = p;
		k.target[0] = p;
		gate_of(c);
	}
}

#[derive(Clone, Copy)]
struct Repress {
	/// the voice still active at the second press
	sounding: bool,
	/// when the fresh note comes within DROP_DB of its sustain
	fresh_ms: f32,
	/// when the re-pressed one does (LOOK: never)
	again_ms: f32,
	/// the re-pressed note's level over the fresh sustain's window, re the fresh
	again_db: f32,
}

impl Repress {
	fn late_ms(&self) -> f32 {
		self.again_ms - self.fresh_ms
	}
}

fn repress(s: &Subject, p: i32, note: f32, level: f32, rise: f32, gap: f64) -> Repress {
	let nw = (LOOK * SR as f64) as usize / WIN;
	let (b_rel, b_again, n_look) = (blocks(HOLD, SR), blocks(HOLD + gap, SR), blocks(LOOK + 0.05, SR));
	// the fresh note: pressed from silence
	let mut fresh = Vec::new();
	{
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		k.vc[0].pitch = note;
		let on = Press { b0: 0, level, rise };
		play(&mut e, &mut k, n_look, Some(&mut fresh), |b, k, _| on.apply(k, b, 0.0));
	}
	// the same note held, released, pressed again in its tail
	let mut again = Vec::new();
	let sounding;
	{
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		k.vc[0].pitch = note;
		let (on, off, on2) = (Press { b0: 0, level, rise }, Press { b0: b_rel, level: 0.0, rise: 0.0 }, Press { b0: b_again, level, rise });
		play(&mut e, &mut k, b_again, Some(&mut again), |b, k, _| if b < b_rel { on.apply(k, b, 0.0) } else { off.apply(k, b, level) });
		sounding = e.active_voices() > 0;
		play(&mut e, &mut k, n_look, Some(&mut again), |b, k, _| on2.apply(k, b + b_again, 0.0));
	}
	let ef = power(&fresh, 0, nw);
	let ea = power(&again, b_again as usize * BLOCK, nw);
	let w0 = (SUS_FROM * 200.0) as usize;
	let (sf, sa) = (ef[w0..].iter().fold(0.0f64, |a, &x| a + x), ea[w0..].iter().fold(0.0f64, |a, &x| a + x));
	let thr = sf / (nw - w0) as f64 * 10.0f64.powf(-DROP_DB as f64 / 10.0);
	let arrival = |e: &[f64]| (e.iter().take_while(|&&x| x < thr).count() * 5) as f32;
	Repress { sounding, fresh_ms: arrival(&ef), again_ms: arrival(&ea), again_db: (10.0 * ((sa + 1e-30) / (sf + 1e-30)).log10()) as f32 }
}

/// a press, soft or firm, and the gap before it comes again
struct Case {
	how: &'static str,
	level: f32,
	rise: f32,
	gap: f64,
}

pub fn run(s: &Subject, r: &mut Report) {
	const CASES: [Case; 4] = [
		Case { how: "soft", level: 0.25, rise: 0.08, gap: 0.06 },
		Case { how: "soft", level: 0.25, rise: 0.08, gap: 0.15 },
		Case { how: "firm", level: 0.6, rise: 0.012, gap: 0.06 },
		Case { how: "firm", level: 0.6, rise: 0.012, gap: 0.15 },
	];
	for p in s.presets() {
		let t = s.tuning(p);
		let note = (0.5 * (t.low + t.high)).round();
		let mut worst: Option<(Repress, &Case)> = None;
		for c in &CASES {
			let q = repress(s, p, note, c.level, c.rise, c.gap);
			if worst.is_none_or(|(w, _)| q.late_ms() > w.late_ms()) {
				worst = Some((q, c));
			}
		}
		let (q, c) = worst.expect("cases");
		let how =
			format!("{}, again after {} ms{}", c.how, (c.gap * 1000.0) as i32, if q.sounding { " (sounding)" } else { " (idle before)" });
		let line = format!(
			"{} preset {}: note {}, worst {how}: arrives {} ms later than the fresh press ({} against {} ms), its sustain {} dB re the fresh",
			s.name(),
			s.label(p),
			g(note as f64, 6),
			g(q.late_ms() as f64, 6),
			g(q.again_ms as f64, 6),
			g(q.fresh_ms as f64, 6),
			g(q.again_db as f64, 6)
		);
		r.note(&line);
		r.conform("repress", p, q.late_ms() <= LATE_MS, || line.clone());
	}
}
