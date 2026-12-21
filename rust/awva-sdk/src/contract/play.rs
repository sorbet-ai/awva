// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! How the checks play an engine: an instance under test, the keys (pressures gliding as a player's
//! do), the phrase, random playing and parameter writes, and what a render measures on the way.
//! The arithmetic is the C++ suite's, operation for operation (f32 where it was float, f64 where it
//! was double): the same keys give the same samples, so the suite's numbers carry over.
use std::f64::consts::PI;
use std::ops::{Deref, DerefMut};

use awva_component::abi::{NSC_BLOCK as BLOCK, NSC_MODE_KEEP_DENORMALS, NscGlobals, NscParam, NscVoice};
use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};
use awva_host::{Component, Instance};

pub const SR: i32 = 48000;
/// the render checks' silence (the output's scale: engine.h OUTPUT_SCALE)
pub const SILENT: f32 = 2.5e-5;
/// -132 dBFS (full scale 1)
pub const INAUDIBLE: f32 = 2.5e-7;

/// the blocks of s seconds at a rate
pub fn blocks(s: f64, rate: i32) -> i32 {
	(s * rate as f64 / BLOCK as f64) as i32
}

/// An instance under test: the component's process_voices, one block a call
pub struct Under {
	inst: Instance,
	buf: [[f32; BLOCK]; 2],
}

impl Deref for Under {
	type Target = Instance;
	fn deref(&self) -> &Instance {
		&self.inst
	}
}

impl DerefMut for Under {
	fn deref_mut(&mut self) -> &mut Instance {
		&mut self.inst
	}
}

impl Under {
	/// c at a rate it takes with voices, in the host's floating-point mode (subnormals kept), or
	/// flushed as a plugin's process() runs
	pub fn new(c: Component, rate: i32, voices: i32, flushed: bool) -> Under {
		let mut inst = Instance::new(c, rate, voices).unwrap_or_else(|why| {
			panic!("{} refuses {rate} Hz with {voices} voices (the suite gives only what it declares): {why}", c.id())
		});
		inst.mode(NSC_MODE_KEEP_DENORMALS, !flushed as i32);
		Under { inst, buf: [[0.0; BLOCK]; 2] }
	}
	/// the next block from these controls: its first channel
	pub fn block(&mut self, vc: &[NscVoice], g: &NscGlobals) -> &[f32; BLOCK] {
		self.inst.process_voices(vc, g, &mut self.buf);
		&self.buf[0]
	}
}

/// a voice's gate from its pressure (the scripted players' rule: held while pressed, a press a new
/// note: NscVoice::starts)
pub fn gate_of(c: &mut NscVoice) {
	let gate = (c.pressure > 0.0) as u8;
	if gate > c.gate {
		c.starts = c.starts.wrapping_add(1);
	}
	c.gate = gate;
}

/// The keys: pressure glides to its target at 1 per 20 ms, pressure_rate is its speed as the
/// harness performances compute it, the gate follows: every engine sees a real strike and release.
pub struct Keys {
	pub vc: Vec<NscVoice>,
	pub target: Vec<f32>,
	pub g: NscGlobals,
	pub rate: i32,
}

impl Keys {
	pub fn new(voices: i32, rate: i32) -> Keys {
		let n = voices as usize;
		Keys { vc: vec![NOTE_AT_REST; n], target: vec![0.0; n], g: INSTRUMENT_AT_REST, rate }
	}
	/// a new note on voice v (a voice still held starts it at once; else its press does: gate_of)
	pub fn press(&mut self, v: usize, note: f32, pres: f32) {
		let c = &mut self.vc[v];
		if c.gate != 0 {
			c.starts = c.starts.wrapping_add(1);
		}
		c.pitch = note;
		self.target[v] = pres;
	}
	pub fn release(&mut self, v: usize) {
		self.target[v] = 0.0;
	}
	pub fn release_all(&mut self) {
		self.target.fill(0.0);
	}
	/// one block: 1 per 20 ms (at 48 kHz 1/30 a block), pressure_rate in units per 80 s (as the
	/// performances)
	pub fn step(&mut self) {
		let speed = (BLOCK as f64 / (0.02 * self.rate as f64)) as f32;
		let blocks_per_s = self.rate as f32 / BLOCK as f32;
		for (c, &t) in self.vc.iter_mut().zip(&self.target) {
			let p = c.pressure;
			let np = if p < t { t.min(p + speed) } else { t.max(p - speed) };
			c.pressure_rate = ((np - p) * blocks_per_s * 0.0125).clamp(-1.0, 1.0);
			c.pressure = np;
			gate_of(c);
		}
	}
}

/// What a render shows
#[derive(Clone, Copy, Default)]
pub struct Stats {
	pub peak: f32,
	pub nonfinite: usize,
	/// the last block with a sample above SILENT (-1: none)
	pub last_loud: i32,
	pub blocks: i32,
}

impl Stats {
	/// seconds from `from` to the end of the last loud block (the release's)
	pub fn silent_after(&self, from: f32) -> f32 {
		(self.last_loud + 1) as f32 * BLOCK as f32 / SR as f32 - from
	}
}

/// n blocks of the keys (each block: keys.step(), then before(b, keys, engine) may change
/// anything), the samples appended to keep
pub fn play(
	e: &mut Under,
	k: &mut Keys,
	n: i32,
	mut keep: Option<&mut Vec<f32>>,
	mut before: impl FnMut(i32, &mut Keys, &mut Under),
) -> Stats {
	let mut s = Stats { last_loud: -1, ..Stats::default() };
	for b in 0..n {
		k.step();
		before(b, k, e);
		let out = e.block(&k.vc, &k.g);
		for &x in out {
			if !x.is_finite() {
				s.nonfinite += 1;
			} else {
				s.peak = s.peak.max(x.abs());
				if x.abs() > SILENT {
					s.last_loud = s.blocks;
				}
			}
		}
		if let Some(keep) = keep.as_deref_mut() {
			keep.extend_from_slice(out);
		}
		s.blocks += 1;
	}
	s
}

/// n blocks of the keys as they are
pub fn hold(e: &mut Under, k: &mut Keys, n: i32, keep: Option<&mut Vec<f32>>) -> Stats {
	play(e, k, n, keep, |_, _, _| {})
}

/// The phrase at block b: a three note chord with vibrato and timbre, a melody on top, all
/// released at 1.5 s
pub fn phrase(k: &mut Keys, b: i32, transpose: f32) {
	let t = b as f64 * BLOCK as f64 / k.rate as f64;
	let nv = k.vc.len();
	if b == 0 {
		k.press(0, 48.0 + transpose, 0.6);
		if nv > 1 {
			k.press(1, 55.0 + transpose, 0.7);
		}
		if nv > 2 {
			k.press(2, 64.0 + transpose, 0.5);
		}
	}
	if nv > 3 {
		let step = (t / 0.25) as i32;
		if t < 1.5 && b == blocks(step as f64 * 0.25, k.rate) {
			k.press(3, (67 + 2 * (step % 4)) as f32 + transpose, 0.8);
		}
		if t < 1.5 && b == blocks(step as f64 * 0.25 + 0.18, k.rate) {
			k.release(3);
		}
	}
	for (v, c) in k.vc.iter_mut().take(3).enumerate() {
		c.timbre = (0.6 * (2.0 * PI * 0.7 * t + v as f64).sin()) as f32;
	}
	if b == blocks(1.5, k.rate) {
		k.release_all();
	}
}

/// The suite's random numbers (a 32-bit LCG)
pub struct Rng(pub u32);

impl Rng {
	/// the next number, in [0, 1)
	pub fn unit(&mut self) -> f32 {
		self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		(self.0 >> 8) as f32 * (1.0 / 16_777_216.0)
	}
	pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
		lo + self.unit() * (hi - lo)
	}
}

/// random playing: presses and releases, glides, timbre, strikes, pedal and motion, extremes
/// included
pub fn fuzz_controls(r: &mut Rng, k: &mut Keys) {
	for (c, t) in k.vc.iter_mut().zip(k.target.iter_mut()) {
		let u = r.unit();
		if u < 0.03 {
			// press / release (instantly: the pressure jumps)
			let on = c.pressure <= 0.0;
			*t = if on { r.range(0.05, 1.3) } else { 0.0 };
			c.pressure = *t;
			c.pressure_rate = if on { r.range(0.0, 1.0) } else { -r.range(0.0, 1.0) };
			if on {
				c.pitch = r.range(10.0, 120.0);
			}
		} else if c.pressure > 0.0 {
			*t = (c.pressure + r.range(-0.05, 0.05)).clamp(0.01, 1.5);
			c.pressure = *t;
			c.pressure_rate = r.range(-0.2, 0.2);
			c.pitch += r.range(-0.1, 0.1);
			r.unit(); // (the draw a second per-note controller took: the same phrases as before)
			c.timbre = r.range(-1.0, 1.0);
		} else {
			c.pressure_rate = 0.0;
		}
		gate_of(c);
	}
	if r.unit() < 0.02 {
		k.g.motion.accel_g = r.range(0.0, 3.5);
		for _ in 0..3 {
			r.unit(); // (the draws the acceleration's axes took: the same phrases as before)
		}
		for s in &mut k.g.motion.spin {
			*s = r.range(-1.0, 1.0);
		}
		k.g.sustain = r.range(0.0, 1.0);
	}
}

/// one random parameter value: mostly in range, often the extremes, sometimes far outside or
/// NaN or infinite
pub fn fuzz_value(r: &mut Rng, d: &NscParam) -> f32 {
	let (u, span) = (r.unit(), d.max - d.min);
	if u < 0.55 {
		r.range(d.min, d.max)
	} else if u < 0.70 {
		d.min
	} else if u < 0.85 {
		d.max
	} else if u < 0.92 {
		if r.unit() < 0.5 { d.min - 10.0 * span - 1.0 } else { d.max + 10.0 * span + 1.0 }
	} else if u < 0.96 {
		f32::NAN
	} else if r.unit() < 0.5 {
		f32::INFINITY
	} else {
		f32::NEG_INFINITY
	}
}

/// a random parameter of np (0: none) and a random value for it
pub fn fuzz_param(r: &mut Rng, params: &[NscParam]) -> Option<(usize, f32)> {
	let np = params.len() as i32;
	if np == 0 {
		return None;
	}
	let i = ((r.unit() * np as f32) as i32 % np) as usize;
	Some((i, fuzz_value(r, &params[i])))
}

/// a random performance with parameter writes, n blocks; the same seed plays the same
pub fn fuzz_render(e: &mut Under, params: &[NscParam], seed: u32, n: i32) -> (Vec<f32>, Stats) {
	let mut k = Keys::new(e.voices(), SR);
	let mut r = Rng(seed);
	let mut out = Vec::new();
	let s = play(e, &mut k, n, Some(&mut out), |_, k, e| {
		fuzz_controls(&mut r, k);
		if !params.is_empty() {
			for _ in 0..1 + (r.unit() * 4.0) as i32 {
				let (i, v) = fuzz_param(&mut r, params).expect("parameters");
				e.set_param(i, v);
			}
		}
	});
	(out, s)
}

/// the same samples, bit for bit
pub fn same_bits(a: &[f32], b: &[f32]) -> bool {
	a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// a held note: pressed to pres (the keys' glide), held for seconds; the samples of its second half
pub fn held_note(e: &mut Under, note: f32, pres: f32, seconds: f64) -> Vec<f32> {
	let mut k = Keys::new(e.voices(), SR);
	k.press(0, note, pres);
	let n = blocks(seconds, SR);
	let mut out = Vec::new();
	hold(e, &mut k, n, Some(&mut out));
	out.split_off((n / 2) as usize * BLOCK)
}
