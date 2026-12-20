// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! soak: the long run, only when asked for (ctest -L soak; not in CI's default run): every preset,
//! in three phases:
//!   chaos   random playing (notes in and out of range, instant strikes, pressure to 1.5, timbre,
//!           shake, pedal) with random parameter writes, AWVA_SOAK_SECONDS long (default 60)
//!   held    the preset's values back, every voice at full pressure on fixed notes with slow
//!           timbre sweeps, 10 s
//!   decay   everything released, the tail and 2 s more
//! Checked: finite and bounded throughout, silent and idle after the decay. Reported per phase: the
//! peak, subnormal samples, the cost of a block (a subnormal tail shows as a decay costing more
//! than the chaos).
use std::time::Instant;

use awva_component::abi::NSC_BLOCK as BLOCK;
use awva_component::dsp::INSTRUMENT_AT_REST;

use crate::contract::measure::subnormal;
use crate::contract::play::{Keys, Rng, SILENT, SR, blocks, fuzz_controls, fuzz_param};
use crate::contract::{Report, Subject, check};
use crate::json::g;

/// AWVA_SOAK_SECONDS, else 60
fn soak_seconds() -> f64 {
	std::env::var("AWVA_SOAK_SECONDS").ok().and_then(|s| s.parse::<f64>().ok()).filter(|&v| v > 0.0).unwrap_or(60.0)
}

#[derive(Default)]
struct Phase {
	nonfinite: usize,
	subnormals: usize,
	blocks: usize,
	peak: f32,
	ns: f64,
}

pub fn run(s: &Subject, r: &mut Report) {
	let chaos = soak_seconds();
	let params = s.params();
	for p in s.presets() {
		let at = s.label(p);
		let mut e = s.fresh(p);
		let preset_values = e.values()[..params.len()].to_vec();
		let mut k = Keys::new(e.voices(), SR);
		let mut rng = Rng(0x50a1_u32.wrapping_add((p + 1) as u32));
		let mut ph: [Phase; 3] = Default::default();
		let n = [blocks(chaos, SR), blocks(10.0, SR), blocks(s.desc().tail_seconds as f64 + 2.0, SR)];
		let mut last_loud = -1;
		for f in 0..3 {
			if f == 1 {
				// (the preset's values back: the tail is declared for them)
				for (i, &v) in preset_values.iter().enumerate() {
					e.set_param(i, v);
				}
				for v in 0..k.vc.len() {
					k.press(v, (36 + 5 * v) as f32, 1.0);
				}
				k.g = INSTRUMENT_AT_REST;
			}
			if f == 2 {
				k.release_all();
			}
			for b in 0..n[f] {
				k.step();
				if f == 0 {
					fuzz_controls(&mut rng, &mut k);
					if !params.is_empty()
						&& rng.unit() < 0.05
						&& let Some((i, v)) = fuzz_param(&mut rng, params)
					{
						e.set_param(i, v);
					}
				} else if f == 1 {
					let t = b as f64 * BLOCK as f64 / SR as f64;
					for (v, c) in k.vc.iter_mut().enumerate() {
						c.timbre = (0.8 * (0.3 * t + v as f64).sin()) as f32;
					}
				}
				let t0 = Instant::now();
				let out = *e.block(&k.vc, &k.g);
				ph[f].ns += t0.elapsed().as_nanos() as f64;
				ph[f].blocks += 1;
				for x in out {
					if !x.is_finite() {
						ph[f].nonfinite += 1;
					} else {
						ph[f].peak = ph[f].peak.max(x.abs());
					}
					ph[f].subnormals += subnormal(x) as usize;
					if f == 2 && x.abs() > SILENT {
						last_loud = b;
					}
				}
			}
		}
		for (name, x) in ["chaos", "held", "decay"].into_iter().zip(&ph) {
			r.note(format!(
				"{} preset {at} {name}: {} blocks, peak {}, subnormal samples {}, {} ns a block",
				s.name(),
				x.blocks,
				g(x.peak as f64, 6),
				x.subnormals,
				g(x.ns / x.blocks.max(1) as f64, 6)
			));
			check!(r, x.nonfinite == 0, "preset {at} {name}: {} non-finite samples", x.nonfinite);
			check!(r, x.peak <= s.peak_fuzz(), "preset {at} {name}: the peak {}", g(x.peak as f64, 6));
		}
		let silent_after = (last_loud + 1) as f64 * BLOCK as f64 / SR as f64;
		check!(r, silent_after <= s.desc().tail_seconds as f64, "preset {at}: silent {} s after the release", g(silent_after, 6));
		check!(r, e.active_voices() == 0, "preset {at}: {} voices active after the decay", e.active_voices());
	}
}
