// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The minimal example engine: one sine per voice, amplitude following pressure. It shows the
//! engine contract (awva_component::engine::Engine) and the patterns that matter on the Cortex-M7:
//! - no libm and no divisions per sample: block-rate coefficients, per-sample multiply-adds;
//!   polynomial cos/sin and awva_dsp's fastpow2
//! - per-voice state in locals during the sample loop; a plain-data engine (it lives in the hot
//!   region), fixed-size arrays and iterators, so the sample loop has no bounds checks
//!
//! Held expression (live parameters, group "expression"; defaults harm 0.7, pbright 0.4, pvib 20,
//! vibhz 5.5; harm, pbright and pvib at 0: the plain sine above):
//! - harm     timbre adds harmonics: from the note's phasor (cos, sin of the phase) its 2nd to 5th
//!   harmonics by the angle-addition recursion, levels r^(n-1)/n (r = 1: a soft sawtooth), r from
//!   timbre: none at -1, harm/2 at the centre, harm at +1
//! - pbright  pressure adds to r: from a light hold (0.35) to full pressure, up to pbright
//! - pvib     the note's own vibrato from pressure: depth (cents at full pressure) with its square,
//!   at vibhz
//!
//! The harmonics fade out below the Nyquist frequency (no aliasing), and the level is scaled by
//! 1 / (1 + r / 2) so a richer wave isn't much louder.
#![no_std]
// (the C++ engine's constants as it wrote them: 3.14159265 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]

use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoteControls, ParamDesc, ParamKind, input, math,
};
use awva_component::engine::{Engine, EngineInfo};

#[rustfmt::skip]
mod param_text;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 16;
/// pressure from which pbright and pvib start (a light hold: none)
const EXPR_P0: f32 = 0.35;
/// harmonics 2 .. 5
const NH: usize = 4;

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	/// rotating phasor: the output is s
	c: f32,
	s: f32,
	/// smoothed amplitude
	amp: f32,
	/// expression: smoothed timbre and pressure, the vibrato's phase (turns)
	ty: f32,
	ps: f32,
	vph: f32,
	/// the harmonics' levels and the level's scale at the end of the last block
	h: [f32; NH],
	norm: f32,
}

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Sine {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	sr: f32,
	/// one-pole smoothing per sample
	amp_coef: f32,
	/// live parameters (expression), in their order
	p: [f32; 4],
	vs: [VoiceState; MAX_VOICES],
}

const HARM: usize = 0;
const PBRIGHT: usize = 1;
const PVIB: usize = 2;
const VIBHZ: usize = 3;

/// cos and sin for |x| <= pi/2 (Taylor to x^8 / x^9, error below 4e-6)
#[inline(always)]
fn cos_poly(x: f32) -> f32 {
	let x2 = x * x;
	1.0 + x2 * (-0.5 + x2 * (1.0 / 24.0 + x2 * (-1.0 / 720.0 + x2 * (1.0 / 40320.0))))
}
#[inline(always)]
fn sin_poly(x: f32) -> f32 {
	let x2 = x * x;
	x * (1.0 + x2 * (-1.0 / 6.0 + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362880.0)))))
}
/// sin(2 pi p) for p in [0, 1)
#[inline(always)]
#[allow(clippy::excessive_precision)]
fn sin_turn(p: f32) -> f32 {
	let mut x = 6.2831853 * p - 3.1415927;
	if x > 1.5707963 {
		x = 3.1415927 - x;
	} else if x < -1.5707963 {
		x = -3.1415927 - x;
	}
	-sin_poly(x)
}
#[inline(always)]
fn clampr(x: f32, lo: f32, hi: f32) -> f32 {
	if x < lo {
		lo
	} else if x > hi {
		hi
	} else {
		x
	}
}
/// the phasor's rotation per sample for a pitch (semitones): up to SR/4
#[inline(always)]
#[allow(clippy::excessive_precision)]
fn omega(pitch: f32, sr: f32) -> f32 {
	let w = 2.0 * 3.14159265 * 8.1757989 * math::fastpow2(pitch * (1.0 / 12.0)) / sr;
	if w < 1.5707963 { w } else { 1.5707963 }
}

impl VoiceState {
	fn reset_expr(&mut self) {
		self.ty = 0.0;
		self.ps = 0.0;
		self.vph = 0.0;
		self.h = [0.0; NH];
		self.norm = 1.0;
	}
}

const fn p(name: &'static core::ffi::CStr, min: f32, max: f32, def: f32, text: awva_component::dsp::ParamText) -> ParamDesc {
	ParamDesc { name, group: c"expression", min, max, kind: ParamKind::Continuous, def, text }
}

impl Sine {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters are the
	/// sound's, kept)
	fn silence(&mut self) {
		self.g = INSTRUMENT_AT_REST;
		for v in 0..self.nvoices {
			self.vc[v] = NOTE_AT_REST;
			let st = &mut self.vs[v];
			st.c = 1.0;
			st.s = 0.0;
			st.amp = 0.0;
			st.reset_expr();
		}
	}
}

// SAFETY: plain data (numbers and arrays of them): zeroed memory is a value
unsafe impl Engine for Sine {
	const INFO: EngineInfo = EngineInfo {
		name: c"sine",
		title: Some(c"Sine"),
		short_name: c"sine",
		summary:
			c"the minimal example engine: one sine per voice, level from pressure; timbre and pressure add harmonics, pressure a vibrato",
		inputs: input::PRESSURE | input::TIMBRE,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 1.0,
		// (the C++ engine's, 5200 a block / 320; the Rust module measured 4788 a block on QEMU, 15.0)
		cost: 16.25,
		led: 0x202030,
		mono: MonoFamily::Glide, // (it slides)
		heroes: [Some(c"harm"), Some(c"pbright"), Some(c"pvib"), Some(c"vibhz"), None, None, None, None],
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &[
		p(c"harm", 0.0, 1.0, 0.7, param_text::HARM),
		p(c"pbright", 0.0, 1.0, 0.4, param_text::PBRIGHT),
		p(c"pvib", 0.0, 50.0, 20.0, param_text::PVIB),
		p(c"vibhz", 1.0, 12.0, 5.5, param_text::VIBHZ),
	];
	type Stream = ();
	type Bulk = ();

	fn init(&mut self, _stream: *mut (), _bulk: *mut (), sample_rate: i32, voices: usize) {
		self.sr = sample_rate as f32;
		self.amp_coef = 1.0 / (1.0 + 0.005 * self.sr); // one-pole, about 5 ms
		self.nvoices = voices;
		// the expression's defaults (each at 0: the plain sine)
		for (i, d) in Self::PARAMS.iter().enumerate() {
			self.p[i] = d.def;
		}
		self.silence();
	}

	fn reset(&mut self) {
		self.silence();
	}

	fn process(&mut self, vc: &[NoteControls], g: &InstrumentControls, output: &mut [f32; BLOCK]) {
		self.g = *g;
		let nv = self.nvoices;
		self.vc[..nv].copy_from_slice(&vc[..nv]); // (vc has voices() controls: the Engine contract)
		output.fill(0.0);
		let harm = clampr(self.p[HARM], 0.0, 1.0);
		let pbright = clampr(self.p[PBRIGHT], 0.0, 1.0);
		let pvib = clampr(self.p[PVIB], 0.0, 50.0);
		let vibhz = clampr(self.p[VIBHZ], 1.0, 12.0);
		let expr = harm > 0.0 || pbright > 0.0 || pvib > 0.0;
		let (sr, k) = (self.sr, self.amp_coef);
		for (c, st) in self.vc[..nv].iter().zip(self.vs[..nv].iter_mut()) {
			let target = if c.pressure > 0.0 { c.pressure } else { 0.0 };
			if target == 0.0 && st.amp < 1e-6 {
				// silent voice: skip
				if expr {
					st.reset_expr();
				}
				continue;
			}
			if !expr {
				// block-rate rotation coefficients for the note's frequency
				let w = omega(c.pitch, sr);
				let (cw, sw) = (cos_poly(w), sin_poly(w));
				let (mut cc, mut ss, mut amp) = (st.c, st.s, st.amp);
				for o in output.iter_mut() {
					let nc = cc * cw - ss * sw;
					ss = cc * sw + ss * cw;
					cc = nc;
					amp += k * (target - amp);
					*o += ss * amp;
				}
				// renormalize the phasor once per block against rounding drift
				let g = 1.5 - 0.5 * (cc * cc + ss * ss);
				st.c = cc * g;
				st.s = ss * g;
				st.amp = amp;
				continue;
			}

			// --- expression (block rate): smoothed timbre and pressure, the vibrato, the harmonics
			let fresh = st.amp < 1e-6; // a new note: no glide from the last one's values
			let by = clampr(c.timbre, -1.0, 1.0);
			st.ty = if fresh { by } else { st.ty + 0.15 * (by - st.ty) };
			st.ps = if fresh { target } else { st.ps + 0.15 * (target - st.ps) };
			let xp = clampr((st.ps - EXPR_P0) * (1.0 / (1.0 - EXPR_P0)), 0.0, 1.0);
			let block_dt = BLOCK as f32 / sr;
			st.vph += vibhz * block_dt;
			if st.vph >= 1.0 {
				st.vph -= 1.0;
			}
			let cents = pvib * xp * xp * sin_turn(st.vph);
			let w = omega(c.pitch + 0.01 * cents, sr);
			let (cw, sw) = (cos_poly(w), sin_poly(w));
			// richness r: timbre (none at -1, harm at +1), plus pressure
			let r = clampr(harm * 0.5 * (st.ty + 1.0) + pbright * xp, 0.0, 1.0);
			let mut h1 = [0.0f32; NH];
			let mut rn = r;
			for (q, h) in h1.iter_mut().enumerate() {
				let n = (q + 2) as f32;
				// fade the harmonic out between 0.7 and 0.9 of the Nyquist frequency
				#[allow(clippy::excessive_precision)]
				let band = clampr((0.9 * 3.14159265 - n * w) * (1.0 / (0.2 * 3.14159265)), 0.0, 1.0);
				*h = rn / n * band;
				rn *= r;
			}
			let norm1 = 1.0 / (1.0 + 0.5 * r);
			if fresh {
				st.h = h1;
				st.norm = norm1;
			}
			let ib = 1.0 / BLOCK as f32;
			let [mut h2, mut h3, mut h4, mut h5] = st.h;
			let mut nm = st.norm;
			let (d2, d3, d4, d5) = ((h1[0] - h2) * ib, (h1[1] - h3) * ib, (h1[2] - h4) * ib, (h1[3] - h5) * ib);
			let dn = (norm1 - nm) * ib;
			let (mut cc, mut ss, mut amp) = (st.c, st.s, st.amp);
			for o in output.iter_mut() {
				let nc = cc * cw - ss * sw;
				ss = cc * sw + ss * cw;
				cc = nc;
				amp += k * (target - amp);
				h2 += d2;
				h3 += d3;
				h4 += d4;
				h5 += d5;
				nm += dn;
				// the harmonics by angle addition: sin/cos of 2x, 3x, 4x, 5x from those of x
				let (c2, s2) = (cc * cc - ss * ss, 2.0 * ss * cc);
				let (c3, s3) = (c2 * cc - s2 * ss, s2 * cc + c2 * ss);
				let (c4, s4) = (c3 * cc - s3 * ss, s3 * cc + c3 * ss);
				let s5 = s4 * cc + c4 * ss;
				*o += (ss + h2 * s2 + h3 * s3 + h4 * s4 + h5 * s5) * (nm * amp);
			}
			st.h = h1;
			st.norm = norm1;
			let g = 1.5 - 0.5 * (cc * cc + ss * ss);
			st.c = cc * g;
			st.s = ss * g;
			st.amp = amp;
		}
	}

	fn active_voices(&self) -> i32 {
		let nv = self.nvoices;
		self.vs[..nv].iter().zip(&self.vc[..nv]).filter(|(s, c)| s.amp > 1e-6 || c.pressure > 0.0).count() as i32
	}
	fn voices(&self) -> usize {
		self.nvoices
	}
	fn param(&self, i: usize) -> f32 {
		self.p.get(i).copied().unwrap_or(0.0)
	}
	fn param_mut(&mut self, i: usize) -> &mut f32 {
		&mut self.p[i]
	}
}

awva_component::nsc_tables!(Sine, "sine");
awva_component::nsc_component!(Sine, awva_sine_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Sine, awva_sine_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Sine, awva_sine_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Sine, awva_sine_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_sine_embedded
}

/// a panic on the board traps (udf): the firmware's fault record disables the module
#[cfg(feature = "module")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	// SAFETY: the permanently undefined instruction
	#[cfg(target_arch = "arm")]
	unsafe {
		core::arch::asm!("udf #0", options(noreturn))
	}
	#[cfg(not(target_arch = "arm"))]
	loop {}
}

#[cfg(test)]
mod tests {
	#[test]
	fn presets_and_reset() {
		awva_component::check::presets_and_reset::<super::Sine>();
	}

	#[test]
	fn low_rates_hold() {
		awva_component::check::low_rates_hold(&super::awva_sine_embedded);
	}

	#[test]
	fn low_notes_hold_their_pitch() {
		awva_component::check::low_notes_hold_their_pitch(&super::awva_sine_embedded);
	}
}
