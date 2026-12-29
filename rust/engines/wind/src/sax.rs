// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The four saxophones share a single reed. All voicing coefficients are per note.

use super::{BlockCoef, Ctx, VoiceState, clampr, fmax, fmin, math, sin_turns};

/// Rise to a full growl within MIDI's pressure range. Higher thresholds still work for sensors.
pub(super) fn growl(ps: f32, from: f32) -> f32 {
	clampr((ps - from) / fmax(1.0 - from, 0.12), 0.0, 1.0)
}

/// A sung growl is a separate, wandering glottal pulse at roughly 110 Hz. It beats with the
/// reed at changing intervals up a scale. Shaking adds short interruptions of the flow.
pub(super) fn throat(s: &VoiceState, shake: f32, depth: f32, w: f32, f0: f32) -> f32 {
	// Around low A the reed and sung pitch nearly coincide. Vary the timing of the
	// glottal pulse with the roll so the rasp remains audible through that unison.
	let unison = clampr((25.0 - (f0 - 111.0).abs()) / 16.0, 0.0, 1.0);
	let glottis = sin_turns(s.gsph + 0.40 * unison * (w - 0.5) * (1.0 - shake));
	let rasp = (0.6 + 0.4 * depth) * (0.7 + 0.3 * s.gpz) * glottis * (0.72 - 0.25 * glottis);
	rasp * (1.0 - 0.78 * shake) - (0.16 + 1.21 * shake) * depth * w * w * w
}

/// As the player eases off, keep the reed vibrating while the radiated tone falls away.
/// Extra support just above the speaking threshold also helps a soft attack speak promptly.
pub(super) fn support(drive: f32, ps: f32, speak: f32, air: f32) -> f32 {
	let rise = clampr((ps - speak) * 10.0, 0.0, 1.0);
	// On a rising breath give the reed a brief push just above threshold,
	// so that a soft note speaks in time for the first bend.
	let onset = clampr((ps - air) * 22.0, 0.0, 1.0);
	let puff = 0.24 * onset * fmin(5.0 * rise, 1.0) * (1.0 - rise);
	fmin(0.94, drive + 0.06 * rise * clampr((0.56 - ps) * 3.0, 0.0, 1.0) + puff)
}

/// The bore and radiation filters lose ~12 dB across the playing range toward the bell keys.
/// Give back a few dB in the bottom two octaves. The ratio is relative to each sax's low note.
pub(super) fn bloom(ps: f32, speak: f32, ratio: f32) -> f32 {
	let register = 0.86 + 0.44 * clampr((4.0 - ratio) / 3.0, 0.0, 1.0);
	register * (0.16 + 0.84 * clampr((ps - speak) * 3.0, 0.0, 1.0))
}

/// Lip pressure settles behind the initial burst of air, rounding off the sustained tone.
/// The strength of this short relaxation follows how hard the note was tongued.
pub(super) fn relax(s: &VoiceState) -> f32 {
	clampr(24.0 * (s.bite_lag - s.bite), 0.0, 1.0)
}

/// At low breath and negative timbre, the lip damps the buzz and air leaks around the reed.
/// Roll off the radiated wave, not the loop, so a timbre slide leaves the playing length alone.
pub(super) fn voicing(b: &mut BlockCoef, s: &VoiceState, e: &Ctx, sub: f32, edge: f32, ratio: f32) {
	let p = fmin(1.0, s.ps);
	let bite = fmin(1.0, 4.8 * s.bite);
	let breath = fmax(s.air - s.ps, 0.0);
	let puff = fmax(s.ps - s.air, 0.0);
	// Jaw and lip pressure wander with the player's slow intonation and faster changes in air.
	let drift = e.q[super::LIFE] * (0.085 * s.lbr + 0.29 * s.lns);
	let edge = clampr(edge + drift - 0.66 * relax(s), -1.0, 1.0);
	let open = clampr(0.11 + 0.65 * p + 0.4 * edge - 0.28 * sub + 0.45 * bite, 0.0, 1.0);
	let cutoff = 680.0 + 9000.0 * open * open;
	b.cover = math::exp2(-cutoff * (6.2831853 * 1.442695) * e.inv_sr);
	b.bo *= 1.5 + 2.6 * sub + 0.5 * (1.0 - p);
	b.bo += e.q[super::BREATH] * ((0.021 + 0.043 * sub) * breath + 0.017 * puff);
	b.kb *= 1.0 + 0.7 * edge + bite;
	let upper = clampr((ratio - 2.5) * 0.42, 0.0, 1.0);
	b.apex_wave = -0.45 + 0.64 * bite + 0.28 * puff + upper * p * 0.88 + 0.55 * drift;
	b.reed_flow = -0.42 - 0.38 * bite - 0.45 * sub + 0.52 * drift;
	b.body *= 1.0 - 0.22 * upper * p;
	b.turb *= 1.0 + 1.35 * bite;
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::super::*;
	use std::boxed::Box;

	#[test]
	fn soft_notes_speak_before_an_early_bend() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: Box<Wind> = unsafe { Box::new_zeroed().assume_init() };
		let mut stream: Box<StreamMemory> = unsafe { Box::new_zeroed().assume_init() };
		let mut bulk: Box<BulkMemory> = unsafe { Box::new_zeroed().assume_init() };
		for preset in 2..=5 {
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(preset);
			let pitch = e.low_note + 9.0;
			let mut c = NoteControls { pitch, pressure_rate: 0.22, starts: 1, gate: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut samples = std::vec::Vec::new();
			for i in 0..210 {
				c.pressure = 0.13 * fmin(1.0, 0.33 + i as f32 / 63.0);
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate *= 0.6;
				if i >= 90 {
					samples.extend_from_slice(&out);
				}
			}
			// The reed should have established a tone at 60â€“140 ms, above the breath noise.
			let period = (48000.0 / (440.0 * math::exp2((pitch - 69.0) / 12.0)) + 0.5) as usize;
			let error = |lag| samples.iter().zip(&samples[lag..]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
			let energy = samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32;
			assert!(energy > 3e-6 && error(period) < 0.5 * error(period / 2), "preset {preset}, energy {energy}");
		}
	}

	/// At equal pressure a hard tongue must be audible in the first 50 ms, but once the lip
	/// recovers it should not keep the held note louder.
	#[test]
	fn tenor_tonguing_accents_the_attack_only() {
		let energy = |strike| {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: Box<Wind> = unsafe { Box::new_zeroed().assume_init() };
			let mut stream: Box<StreamMemory> = unsafe { Box::new_zeroed().assume_init() };
			let mut bulk: Box<BulkMemory> = unsafe { Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(4);
			let mut c = NoteControls { pitch: 57.0, pressure: 0.625, pressure_rate: strike, starts: 1, gate: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut attack = 0.0;
			let mut held = 0.0;
			for i in 0..1500 {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				let power = out.iter().map(|x| x * x).sum::<f32>();
				if i < 75 {
					attack += power;
				} else if i >= 1200 {
					held += power;
				}
			}
			(attack, held)
		};
		let (soft, a) = energy(0.25);
		let (hard, b) = energy(0.82);
		assert!(hard > 1.5 * soft, "attack energies: {soft} to {hard}");
		assert!((a - b).abs() < 0.12 * a, "held energies: {a} to {b}");
	}

	/// Two keys on separate voices. Pushing one through the MIDI pressure range excites its
	/// throat without disturbing its neighbour. Both respond to a shake.
	#[test]
	fn growl_follows_individual_pressure_but_motion_is_shared() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: Box<Wind> = unsafe { Box::new_zeroed().assume_init() };
		let mut stream: Box<StreamMemory> = unsafe { Box::new_zeroed().assume_init() };
		let mut bulk: Box<BulkMemory> = unsafe { Box::new_zeroed().assume_init() };
		for preset in 2..=5 {
			e.init(&mut *stream, &mut *bulk, 48000, 2);
			e.set_preset(preset);
			let low = NoteControls { pitch: e.low_note + 12.0, pressure: 0.6, starts: 1, gate: 1, ..NOTE_AT_REST };
			let high = NoteControls { pressure: 1.0, pitch: low.pitch + 7.0, ..low };
			let mut out = [0.0; BLOCK];
			let mut motion = INSTRUMENT_AT_REST;
			let mut dip = 1.0f32;
			for _ in 0..400 {
				e.process(&[low, high], &motion, &mut out);
				dip = dip.min(e.vs[1].gm);
				assert_eq!(e.vs[0].gm, 1.0);
			}
			assert!(dip < 0.8, "preset {preset}, shallow growl: {dip}");
			motion.motion.accel_g = 2.5;
			dip = 1.0;
			for _ in 0..400 {
				e.process(&[low, high], &motion, &mut out);
				dip = dip.min(e.vs[0].gm);
			}
			assert!(dip < 0.8, "preset {preset}, shallow flutter: {dip}");
		}
	}
}
