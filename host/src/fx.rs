// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The master effects after the engine (awva-fx: the board's own), as every host plays them: the
//! engine's block (mono, on both channels) in, stereo out (the effect flushes subnormals itself,
//! as the component does). Their parameters are the board's (its parameter target 1): the same names,
//! ranges and defaults, so a sound is the same on the board, in the app and in a DAW.
//!
//! A host keeps the values it shows itself (values(), set()): the audio thread's Fx applies the
//! ones that changed before its next block (sync), so no other thread reads the effect.
use awva_component::abi::{NSC_BLOCK, NscParam, fnv1a};

use awva_fx::{Bulk, Stream};
use std::mem::MaybeUninit;

/// the effects' parameters
pub const COUNT: usize = awva_fx::NPARAM;

/// their descriptions (nsc_param: a label and a hover text, no icon)
pub fn params() -> &'static [NscParam] {
	&awva_fx::PARAMS
}

/// a parameter's index by its name
pub fn named(name: &str) -> Option<usize> {
	params().iter().position(|p| crate::text(p.name) == name)
}

/// the parameters a host shows first (awva-fx's heroes: the reverb's and the delay's levels)
pub fn heroes() -> impl Iterator<Item = usize> {
	awva_fx::HEROES.iter().filter_map(|n| n.to_str().ok().and_then(named))
}

/// a parameter's id among a host's others: FNV-1a of "fx." and its name (an engine's are its
/// names' own, so they never meet one: the plugins' tests check); nothing allocated
pub fn id(i: usize) -> u32 {
	let mut h = fnv1a(b"fx.");
	for &b in crate::text(params()[i].name).as_bytes() {
		h = (h ^ b as u32).wrapping_mul(16777619);
	}
	h
}

/// a parameter's index by its id
pub fn index_of(id: u32) -> Option<usize> {
	(0..COUNT).find(|&i| self::id(i) == id)
}

/// the value a write leaves (the effect's write rule); None: none (NaN, no parameter i)
pub use awva_fx::stored_value;

/// the sample rates the effects run at: a component's (nsc.h: min_rate .. max_rate within them)
pub use awva_fx::RATES;

/// every parameter's default
pub fn defaults() -> [f32; COUNT] {
	core::array::from_fn(|i| params()[i].def)
}

/// where a tail ends: 120 dB under full scale (below any playback chain's noise)
pub const TAIL: f32 = 1e-6;

/// how long the effects ring after their input stops at these values, s: until their output is
/// under TAIL (what a host's tail extension reports; the plugin says when it changes). The plate's
/// decay is its time to 60 dB, so two of them, with its pre-delay; the echoes until fb^n is that
/// far down, or under the delay line's step, where they end; and 0.5 s for the rest (the
/// filters, the DC blocker, the limiter's look-ahead)
pub fn tail_seconds(v: &[f32; COUNT]) -> f32 {
	let at = |n: &str| named(n).map_or(0.0, |i| v[i]);
	let mut t = 0.5f32;
	if at("bypass") >= 0.5 {
		return t;
	}
	if at("rvmix") > 0.0 {
		t += 2.0 * at("rvdecay") + at("rvpre") * 0.001;
	}
	if at("dlmix") > 0.0 {
		let fb = at("dlfb").max(1e-3);
		// Each trip writes fb² back to the line. The second tap can still play
		// through fb on the last trip, even when that write truncates to zero.
		let trips = (TAIL.max(awva_fx::DELAY_FLOOR).ln() / (2.0 * fb.ln())).ceil();
		t += 2.0 * at("dltime") * 0.001 * trips;
	}
	t
}

/// The effects and their regions, owned: the audio thread's
pub struct Fx {
	fx: Box<awva_fx::Fx>,
	_stream: Box<MaybeUninit<Stream>>, // (the regions it works in, as long as it lives)
	_bulk: Box<MaybeUninit<Bulk>>,
	applied: [f32; COUNT],
}

/// at 48 kHz (a host sets its rate with init)
impl Default for Fx {
	fn default() -> Self {
		Fx::new(48000).expect("48 kHz is in every component's range")
	}
}

impl Fx {
	/// from silence at a rate, every parameter at its default; None: a rate the effects don't run
	/// at (RATES)
	pub fn new(rate: i32) -> Option<Fx> {
		let (mut fx, mut stream, mut bulk) = (Box::<awva_fx::Fx>::new_uninit(), Box::new_uninit(), Box::new_uninit());
		// SAFETY: the regions are this value's, as long as the effect (init writes all three)
		unsafe { awva_fx::Fx::init(fx.as_mut_ptr(), stream.as_mut_ptr(), bulk.as_mut_ptr(), rate) }.then(|| Fx {
			// SAFETY: init wrote it
			fx: unsafe { fx.assume_init() },
			_stream: stream,
			_bulk: bulk,
			applied: defaults(),
		})
	}
	/// from silence at a rate, the values kept; false: a rate the effects don't run at (RATES),
	/// nothing changed
	#[must_use]
	pub fn init(&mut self, rate: i32) -> bool {
		self.fx.set_rate(rate)
	}
	/// back to silence, the values kept
	pub fn reset(&mut self) {
		self.fx.reset();
	}
	/// the values that changed since the last call written into the effect (each glides there, as
	/// the board's writes do)
	pub fn sync(&mut self, values: &[f32; COUNT]) {
		for (i, (&v, a)) in values.iter().zip(self.applied.iter_mut()).enumerate() {
			if v.to_bits() != a.to_bits() {
				self.fx.set_param(i, v);
				*a = v;
			}
		}
	}
	/// how long a sound can stay inside the effects without reaching their output, frames: a host
	/// that sleeps on quiet output waits this long on top (awva_fx::Fx::hold_frames)
	pub fn hold_frames(&self) -> u32 {
		self.fx.hold_frames()
	}
	/// one block: the engine's (its first channel) through the effects into both channels
	pub fn process(&mut self, out: &mut [[f32; NSC_BLOCK]; 2]) {
		let input = out[0];
		let [l, r] = out;
		self.fx.process(&input, l, r);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ids_names_and_the_write_rule() {
		assert_eq!(params().len(), COUNT);
		for i in 0..COUNT {
			assert_eq!(index_of(id(i)), Some(i));
			assert_eq!(id(i), fnv1a(format!("fx.{}", crate::text(params()[i].name)).as_bytes()));
			assert_eq!(named(crate::text(params()[i].name)), Some(i));
		}
		let rv = named("rvmix").expect("rvmix");
		assert_eq!(heroes().collect::<Vec<_>>(), [rv, named("dlmix").expect("dlmix")]);
		assert_eq!(stored_value(rv, 7.0), Some(1.0));
		assert_eq!(stored_value(rv, f32::NAN), None);
	}

	/// the tail reported is where the output really falls under TAIL (-120 dB): never before it,
	/// and not far after (a plate starts under full scale, so two decays overshoot by a part of one)
	#[test]
	fn the_tail_is_where_the_output_falls_under_120_db() {
		let last_tap = &[("chmix", 0.0), ("rvmix", 0.0), ("dlmix", 1.0), ("dltime", 650.0), ("dltone", 1.0), ("dlfb", 0.036)];
		for set in
			[&[][..], &[("rvdecay", 5.0), ("rvpre", 150.0)], &[("rvmix", 0.0), ("dlmix", 0.5), ("dltime", 650.0), ("dlfb", 0.7)], last_tap]
		{
			let mut v = defaults();
			for &(n, x) in set {
				v[named(n).expect("a parameter")] = x;
			}
			let mut f = Fx::default();
			f.sync(&v);
			let (rate, said) = (48000.0, tail_seconds(&v));
			let (mut last, mut frame) = (0usize, 0usize);
			let mut r = 1u32;
			let input = 4800; // 0.1 s of noise, then silence
			while frame < ((said.min(60.0) + 2.0) * rate) as usize + input {
				let mut b = [[0.0f32; NSC_BLOCK]; 2];
				for (i, x) in b[0].iter_mut().enumerate() {
					r = r.wrapping_mul(1664525).wrapping_add(1013904223);
					if frame < input {
						*x = if set == last_tap {
							0.5 * (std::f32::consts::TAU * ((frame + i) % 48) as f32 / 48.0).sin()
						} else {
							0.5 * ((r >> 8) as f32 / 8388608.0 - 1.0)
						};
					}
				}
				f.process(&mut b);
				for n in 0..NSC_BLOCK {
					if b[0][n].abs() >= TAIL || b[1][n].abs() >= TAIL {
						last = frame + n;
					}
				}
				frame += NSC_BLOCK;
			}
			let rang = (last.saturating_sub(input)) as f32 / rate;
			assert!(rang <= said && said <= 1.4 * rang + 1.0, "{set:?}: it rang {rang} s, the tail says {said} s");
		}
	}

	#[test]
	fn a_value_set_plays_and_defaults_are_the_boards() {
		let (mut a, mut b) = (Fx::default(), Fx::default());
		let mut v = defaults();
		v[named("rvmix").expect("rvmix")] = 0.0;
		b.sync(&v);
		let (mut ba, mut bb) = ([[0.0; NSC_BLOCK]; 2], [[0.0; NSC_BLOCK]; 2]);
		let mut differ = false;
		for k in 0..200 {
			let x = if k < 50 { 0.5 } else { 0.0 };
			ba[0] = [x; NSC_BLOCK];
			bb[0] = [x; NSC_BLOCK];
			a.process(&mut ba);
			b.process(&mut bb);
			differ |= ba != bb;
		}
		assert!(differ, "the reverb's level changes the sound");
	}
}
