// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! rates: at every rate the component takes (nsc_desc min_rate .. max_rate) among the standard
//! ones, every preset is finite, bounded, sounds, is silent within its tail, and holds its pitch at
//! 48 kHz within rate_cents (3 by default) or, at a rate with a tolerance (rate_tolerances: a known
//! fault, measured, with its reason), within that rate's bound (docs/conformance.md).
use awva_component::abi::NSC_BLOCK as BLOCK;
use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};

use crate::contract::measure::pitch_hz;
use crate::contract::play::{SILENT, gate_of};
use crate::contract::{Report, Subject, check};
use crate::json::g;

const RATES: [i32; 8] = [11025, 22050, 44100, 48000, 48828, 88200, 96000, 192000];

/// note 69 held at 0.6 for 1 s (the keys glide as Keys does, in seconds), then released
struct RateRun {
	/// the samples of 0.5 .. 1.0 s, for the pitch
	held: Vec<f32>,
	peak: f32,
	nonfinite: usize,
	/// seconds from the release to its last loud sample
	silent_after: f32,
}

fn run_at(s: &Subject, rate: i32, preset: i32) -> RateRun {
	let mut e = s.fresh_at(preset, rate, false);
	let mut vc = vec![NOTE_AT_REST; e.voices() as usize];
	let g = INSTRUMENT_AT_REST;
	let dt = BLOCK as f32 / rate as f32; // a block, s
	let held_blocks = (1.0 / dt) as i32;
	let total = ((1.0 + s.desc().tail_seconds + 0.5) / dt) as i32;
	let mut r = RateRun { held: Vec::new(), peak: 0.0, nonfinite: 0, silent_after: 0.0 };
	vc[0].pitch = 69.0;
	for b in 0..total {
		let c = &mut vc[0];
		let target = if b < held_blocks { 0.6 } else { 0.0 };
		let step = dt / 0.02; // 1 per 20 ms
		let np = if c.pressure < target { target.min(c.pressure + step) } else { target.max(c.pressure - step) };
		c.pressure_rate = ((np - c.pressure) / dt * 0.0125).clamp(-1.0, 1.0);
		c.pressure = np;
		vc.iter_mut().for_each(gate_of);
		let out = e.block(&vc, &g);
		for &x in out {
			if !x.is_finite() {
				r.nonfinite += 1;
			} else {
				r.peak = r.peak.max(x.abs());
				if x.abs() > SILENT && b >= held_blocks {
					r.silent_after = (b + 1 - held_blocks) as f32 * dt;
				}
			}
		}
		if b >= held_blocks / 2 && b < held_blocks {
			r.held.extend_from_slice(out);
		}
	}
	r
}

pub fn rates(s: &Subject, r: &mut Report) {
	let (d, c) = (s.desc(), s.conformance);
	let taken = |rate: i32| (d.min_rate..=d.max_rate).contains(&rate);
	let mut worst = [0.0f32; RATES.len()]; // cents from 48 kHz, every preset's worst (the log's table)
	let mut unpitched = [false; RATES.len()];
	for p in s.presets() {
		let f48 = pitch_hz(&run_at(s, 48000, p).held, 48000);
		for (i, &rate) in RATES.iter().enumerate().filter(|&(_, &rate)| taken(rate)) {
			let x = c.rate_tolerance(rate);
			let may_not_sound = x.is_some_and(|x| x.may_not_sound);
			let at = format!("preset {} at {rate} Hz", s.label(p));
			let run = run_at(s, rate, p);
			check!(r, run.nonfinite == 0, "{at}: {} non-finite samples", run.nonfinite);
			if !may_not_sound {
				check!(r, run.peak > 2.5e-4, "{at}: it sounds, its peak {}", g(run.peak as f64, 6));
			}
			check!(r, run.peak < s.peak_playing(), "{at}: the peak {}", g(run.peak as f64, 6));
			check!(r, run.silent_after <= d.tail_seconds, "{at}: silent {} s after the release", g(run.silent_after as f64, 6));
			if f48 > 0.0 {
				// a periodic note at 48 kHz: the same pitch within rate_cents (or the rate's tolerance)
				let f = pitch_hz(&run.held, rate);
				if f <= 0.0 {
					unpitched[i] = true;
					if !may_not_sound {
						check!(r, f > 0.0, "{at}: a pitch (at 48 kHz {} Hz)", g(f48 as f64, 6));
					}
					continue;
				}
				let cents = (1200.0 * (f / f48).log2()).abs();
				worst[i] = worst[i].max(cents);
				let bound = x.map_or(c.rate_cents, |x| x.cents);
				check!(
					r,
					cents < bound,
					"{at}: {} Hz, {} cents from 48 kHz's {} Hz (bound {})",
					g(f as f64, 6),
					g(cents as f64, 6),
					g(f48 as f64, 6),
					g(bound as f64, 6)
				);
			}
		}
	}
	let table: String = RATES
		.iter()
		.enumerate()
		.map(|(i, &rate)| {
			if !taken(rate) {
				format!(" {rate}:(refused)")
			} else {
				format!(" {rate}:{}{:.1}", if unpitched[i] { "(no pitch) " } else { "" }, worst[i])
			}
		})
		.collect();
	r.note(format!("{}: cents from 48 kHz, every preset's worst:{table}", s.name()));
}
