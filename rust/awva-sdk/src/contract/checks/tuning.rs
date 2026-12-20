// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! tuning: a held note's sustained pitch is its note's (12-TET, A4 = 440 Hz, or an octave of it)
//! within the engine's declared tolerance, on the notes of its declared range; for a preset
//! declared inharmonic (its tuning's partial: a bell, a glass) the declared partial's frequency, a
//! spectral peak, instead of the period (the conformance table's tuning and preset_tuning,
//! docs/conformance.md). Every preset; the notes from the range's low end every 6 semitones and
//! its high end; each pressed to 0.6 and held 1.5 s, its pitch measured over the second half.
use crate::contract::measure::{cents_from, partial_cents};
use crate::contract::play::{SR, held_note};
use crate::contract::{Report, Subject};
use crate::json::g;

pub fn run(s: &Subject, r: &mut Report) {
	for p in s.presets() {
		let t = *s.tuning(p);
		let mut notes: Vec<f32> = (0..).map(|k| t.low + 6.0 * k as f32).take_while(|&n| n < t.high).collect();
		notes.push(t.high);
		let (mut worst, mut worst_note, mut least_corr) = (0.0f32, 0.0f32, 1.0f64);
		for note in notes {
			let x = held_note(&mut s.fresh(p), note, 0.6, 1.5);
			let f = 440.0 * 2.0f64.powf((note as f64 - 69.0) / 12.0);
			let (cents, corr) = if t.partial > 0.0 {
				// an inharmonic tone: its partial at t.partial of the note, a spectral peak
				partial_cents(&x, SR, f * t.partial as f64).map_or((0.0, 0.0), |c| (c as f32, 1.0))
			} else {
				// a harmonic tone: its period
				let (c, corr) = cents_from(&x, SR, f);
				(c as f32, corr)
			};
			least_corr = least_corr.min(corr);
			if corr < 0.5 || cents.abs() > worst.abs() {
				worst = if corr < 0.5 { f32::INFINITY } else { cents };
				worst_note = note;
			}
		}
		// one verdict a preset: its worst note (a pitch to measure, within the declared cents)
		let line = format!(
			"{} preset {}: worst {} cents at note {} (declared {} c, notes {} .. {}{})",
			s.name(),
			s.label(p),
			g(worst as f64, 6),
			g(worst_note as f64, 6),
			g(t.cents as f64, 6),
			g(t.low as f64, 6),
			g(t.high as f64, 6),
			if t.partial > 0.0 { format!(", the partial at {:.6} of the note", t.partial) } else { String::new() }
		);
		r.conform("tuning", p, least_corr >= 0.5 && worst.abs() <= t.cents, || {
			format!("{line}, the least correlation {}", g(least_corr, 6))
		});
		r.note(line);
	}
}
