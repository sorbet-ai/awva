// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Reed: physically modelled single-reed woodwind, from clarinet to saxophone.
//!
//! Model (per voice):
//!
//!   breath (gamma) --> reed: mass-spring reed (displacement x, resonance >= 3.4 kHz and >= 6 f0,
//!                      lip damping q = 0.5) and Bernoulli flow
//!                        u = zeta * max(1 + x, 0) * sqrt|gamma - p| * sign(gamma - p)
//!                      solved exactly per sample for the mouthpiece pressure p = V + u
//!                      (Guillemain, Kergomard & Voinier 2005: explicit quadratic solution).
//!                      The reed beats (closes) for part of each period when blown harder.
//!
//!   bore: two waveguides meeting at the mouthpiece, like a string blown at a point
//!     main tube   (round trip D1) -> bell / tone holes: -g * 2-pole Butterworth lowpass; above its
//!                 cutoff (0.9-2.3 kHz by timbre/breath, >= 2 f0) the bore has no resonances, so the
//!                 reed can't squeak
//!     short tube  (round trip D2) -> open end: -gs * one-pole lowpass (the missing apex of a cone)
//!   D1 + D2 = one period. With D2 = D1 (beta = 1/2) the pair is exactly a cylinder: clarinet, odd
//!   harmonics. A short D2 (beta = 0.28) behaves like a truncated cone: saxophone, all harmonics.
//!   The apex lowpass (6 f0, faded in with the morph) evens out the cone's impedance peaks so the
//!   fundamental register is preferred.
//!
//!   output: wave transmitted at the bell + some internal wave (body) + a presence band (2.2-2.6 kHz)
//!   whose level grows with breath (soft = dark, loud = bright), + breath noise.
//!
//! Tuning: the loop delay is the period minus the loop filters' phase delays at f0 (computed per
//! block with polynomial sin/cos/atan) minus a measured correction table (reed dynamics and the
//! inharmonicity of the lossy apex, within ~5 cents up to ~C7 at normal pressures). The main delay
//! is read with 3rd order Lagrange interpolation, the short one linearly; both delay lengths are
//! ramped per sample inside the block, so vibrato and timbre are click free.
//!
//! Controls:
//!   pressure  breath. Below ~0.12 (clarinet) .. 0.2 (sax) the reed doesn't speak: breath noise and
//!          a whispery bore resonance. Above it the tone blooms and gets louder and brighter; pushed
//!          hard (> growl_from, a live parameter: 0.7) a growl (hummed roughness) sets in. The
//!          register stays on the fundamental over the whole pressure/timbre range (notes 36..91).
//!   pressure_rate  tonguing: a fast strike gives a pressure kick and a short tongue/breath noise burst
//!   timbre  below 0 = clarinet (cylindrical, hollow, odd harmonics, tighter embouchure),
//!          above 0 = saxophone (conical, all harmonics, buzzier, more open embouchure).
//!          High notes (above ~E5) are pulled towards the middle of the morph.
//!   pitch  including vibrato and bends
//!   shake  (accel_g > ~1.15) adds growl
//!   life   (a live parameter, 0 after init) micro-randomness, never a vibrato: every note a little
//!          different (start pitch offset that settles, brightness, tongue kick, breath noise), a
//!          tiny broadband pitch, level, brightness and breath-noise flicker, each voice its own
//! The per-sample loop has no divisions and no libm: one hardware vsqrt per sample on a Cortex-M7.
#![no_std]
// (the constants as the model was tuned: 3.1415927 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, RateTolerance};
use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoiseStep, NoteControls, ParamDesc, ParamKind, SvfCoef,
	decay48, delay_len, delay_max, input, math, r48, step48, svf_from_g, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo};

#[rustfmt::skip]
mod param_text;

/// the voices (arrays sized by it): its bulk region, 16 KB a voice, is the board's whole bulk arena
pub const MAX_VOICES: usize = 10;

// delay lines: main tube up to (1 - BETA_SAX) * period, short tube up to period / 2.
// The lowest note (MIDI 20, 26 Hz) has a period of 1881 samples at 48 kHz. Their lengths at
// 48 kHz; their memory (delay_len) and the longest delays they allow at a
// rate (delay_max: the same times, within the memory).
const MAIN48: usize = 2048;
const SHORT48: usize = 2048;
const MAIN_LEN: usize = delay_len(MAIN48);
const SHORT_LEN: usize = delay_len(SHORT48);
/// lower notes are clamped (period limited by the buffers)
const NOTE_MIN: f32 = 18.0;
const NOTE_MAX: f32 = 122.0;

// --- voice parameters (tuned on the host harness)
/// apex/period ratio at timbre -1 (cylinder)
const BETA_CLAR: f32 = 0.5;
/// at timbre 1 (cone)
const BETA_SAX: f32 = 0.28;
const ZS: f32 = 0.14;
/// pressure where gamma reaches G_TH (about where the reed speaks)
const P_TH: f32 = 0.12;
const G_TH: f32 = 0.36;
/// gamma per unit pressure above P_TH
const G_SLOPE: f32 = 0.46;
/// gamma > 1 would choke the reed
const G_MAX: f32 = 0.94;
/// short tube end reflection
const GS: f32 = 0.997;
const FR: f32 = 4000.0;
const QR: f32 = 0.5;
const FRK: f32 = 6.0;
const FC0: f32 = 1100.0;
const FC1: f32 = 1800.0;
const FCTRACK: f32 = 2.0;
/// growl_from's value after init
const GTH: f32 = 0.7;
/// life's value after init
const LIFE_DEFAULT: f32 = 0.0;
const NG: f32 = 0.02;
const NO: f32 = 0.04;
const FCS: f32 = 6.0;

use math::{clamp as clampr, fmax, fmin};

// measured tuning correction: samples of extra loop delay (reed dynamics, inharmonicity of the
// lossy cone apex), for the clarinet (m = 0), middle and saxophone (m = 1) points of the morph, at
// notes 20 + 7k (k = 0..13), interpolated linearly
const CORR_CLAR: [f32; 14] = [1.02, 1.29, 1.35, 1.35, 1.34, 1.27, 1.15, 0.91, 0.83, 0.57, 0.38, 0.36, 0.41, 0.38];
const CORR_SAX: [f32; 14] = [-4.92, -2.94, -1.73, -0.89, -0.22, 0.29, 0.66, 0.96, 1.01, 0.61, 0.43, 0.33, 0.29, 0.48];
const CORR_MID: [f32; 14] = [0.33, 0.56, 0.47, 0.49, 0.46, 0.50, 0.63, 0.79, 1.00, 0.65, 0.45, 0.37, 0.44, 0.43];
fn tuning_corr(note: f32, m: f32) -> f32 {
	let k = clampr((note - 20.0) * (1.0 / 7.0), 0.0, 12.999);
	let i = (k as i32 as usize).min(12);
	let f = k - i as f32;
	let c0 = CORR_CLAR[i] + f * (CORR_CLAR[i + 1] - CORR_CLAR[i]);
	let ch = CORR_MID[i] + f * (CORR_MID[i + 1] - CORR_MID[i]);
	let c1 = CORR_SAX[i] + f * (CORR_SAX[i + 1] - CORR_SAX[i]);
	// quadratic through m = 0, 1/2, 1
	c0 + m * (4.0 * ch - 3.0 * c0 - c1) + m * m * (2.0 * c0 + 2.0 * c1 - 4.0 * ch)
}

/// cos and sin for |x| <= pi/2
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
/// atan for t >= 0, error < 1e-5 (odd minimax polynomial on [0, 1] + reflection); block rate only
fn atan_pos(t: f32) -> f32 {
	let inv = t > 1.0;
	let z = if inv { 1.0 / t } else { t };
	let z2 = z * z;
	let r = z * (0.99997726 + z2 * (-0.33262347 + z2 * (0.19354346 + z2 * (-0.11643287 + z2 * (0.05265332 + z2 * (-0.01172120))))));
	if inv { 1.5707963 - r } else { r }
}
/// atan2 from atan_pos; block rate only
fn atan2_r(y: f32, x: f32) -> f32 {
	let (ax, ay) = (x.abs(), y.abs());
	if ax + ay <= 0.0 {
		return 0.0;
	}
	let mut a = if ax >= ay { atan_pos(ay / ax) } else { 1.5707963 - atan_pos(ax / ay) };
	if x < 0.0 {
		a = 3.1415927 - a;
	}
	if y < 0.0 { -a } else { a }
}

/// breath pressure -> gamma (mouth pressure / reed closing pressure)
#[inline(always)]
fn gamma_of(p: f32) -> f32 {
	if p < P_TH { p * (G_TH / P_TH) } else { G_TH + G_SLOPE * (p - P_TH) }
}

/// a uniform number in [-1, 1) from a generator's state
#[inline(always)]
fn unit(r: u32) -> f32 {
	r as i32 as f32 * (1.0 / 2147483648.0)
}
#[inline(always)]
fn lcg(r: u32) -> u32 {
	r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	active: i32,
	/// its delay lines hold zeros (clear_lines): false from silence (reset_voice) until they are
	/// cleared, a voice a block in the background (Reed::process) or at once when it wakes
	clean: bool,
	/// consecutive quiet blocks after release
	quiet: i32,
	/// delay write index
	widx: u32,
	/// noise generator
	rng: u32,
	/// growl oscillator phase
	gph: u32,
	/// the host's count of the notes started on this voice (NoteControls::starts) as last seen: a
	/// new value is a new note
	starts: u32,
	/// smoothed pressure
	pres_s: f32,
	/// breath gamma at the end of the last block
	gam: f32,
	/// smoothed timbre
	by_s: f32,
	/// articulation envelope
	tongue: f32,
	/// smoothed growl amount
	growl: f32,
	/// delay lengths at the end of the last block
	d1: f32,
	d2: f32,
	/// bell lowpass state
	lp: f32,
	lp2: f32,
	/// presence filter state
	pr1: f32,
	pr2: f32,
	/// short tube lowpass state
	ls: f32,
	/// reed displacement x(n-1), x(n-2)
	x1: f32,
	x2: f32,
	/// p(n-1), gamma(n-1)
	pm1: f32,
	gm1: f32,
	/// noise filter states
	n1: f32,
	n1b: f32,
	n2: f32,
	/// growl noise lowpass
	gn: f32,
	/// output gain at the end of the last block
	outg: f32,
	// life: per note (start pitch offset, decaying; brightness, tongue, breath noise factors) and
	// flicker noises (pitch fast / slow, level, brightness, breath noise)
	lpo: f32,
	lbo: f32,
	ltg: f32,
	lnn: f32,
	lnf: f32,
	lns: f32,
	llv: f32,
	lbr: f32,
	lnz: f32,
	lrng: u32,
}

const VOICE_ZERO: VoiceState = VoiceState {
	active: 0,
	clean: false,
	quiet: 0,
	widx: 0,
	rng: 0,
	gph: 0,
	starts: 0,
	pres_s: 0.0,
	gam: 0.0,
	by_s: 0.0,
	tongue: 0.0,
	growl: 0.0,
	d1: 0.0,
	d2: 0.0,
	lp: 0.0,
	lp2: 0.0,
	pr1: 0.0,
	pr2: 0.0,
	ls: 0.0,
	x1: 0.0,
	x2: 0.0,
	pm1: 0.0,
	gm1: 0.0,
	n1: 0.0,
	n1b: 0.0,
	n2: 0.0,
	gn: 0.0,
	outg: 0.0,
	lpo: 0.0,
	lbo: 0.0,
	ltg: 0.0,
	lnn: 0.0,
	lnf: 0.0,
	lns: 0.0,
	llv: 0.0,
	lbr: 0.0,
	lnz: 0.0,
	lrng: 0,
};

/// The delay lines, 32 KB a voice (16 KB in a board module): the bulk region the host gives the
/// engine
#[repr(C)]
pub struct BulkMemory {
	main: [[f32; MAIN_LEN]; MAX_VOICES],
	/// the short tube
	tube: [[f32; SHORT_LEN]; MAX_VOICES],
}

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Reed {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	/// the host's (init)
	bulk: *mut BulkMemory,
	sr: f32,
	st: Steps,
	/// smoothed shake amount from accel_g
	shake: f32,
	/// live parameters: the pressure where the growl sets in (full ~0.33 above), micro-randomness
	growl_from: f32,
	life: f32,
	/// master DC blocker state
	dc1: f32,
	dcx: f32,
	vs: [VoiceState; MAX_VOICES],
	mix: [f32; BLOCK],
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block unless said, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// pressure (~2.5 ms), timbre (~20 ms), the tongue's decay (~25 ms), the growl's onset
	pressure: f32,
	timbre: f32,
	tongue: f32,
	growl: f32,
	/// the shake envelope's attack and release
	shake_up: f32,
	shake_down: f32,
	/// per sample: the breath noise's band (white -> 2 x one-pole lowpass at ~3 kHz, minus a
	/// lowpass at ~500 Hz), the growl's slow noise, the output's DC blocker (~10 Hz)
	noise: NoiseStep,
	noise_lo: f32,
	growl_noise: NoiseStep,
	dc: f32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			pressure: step48(0.25, r48),
			timbre: step48(0.03, r48),
			tongue: decay48(0.96, r48),
			growl: step48(0.05, r48),
			shake_up: step48(0.2, r48),
			shake_down: step48(0.02, r48),
			noise: NoiseStep::at(0.32, 1.0, r48),
			noise_lo: step48(0.064, r48),
			growl_noise: NoiseStep::at(0.01, 1.0, r48),
			dc: decay48(0.99871, r48),
		}
	}
}

struct Shared {
	sr: f32,
	st: Steps,
	life: f32,
	growl_from: f32,
	shake: f32,
}

/// a voice from silence (the host's note count kept); its delay lines are cleared before it plays
/// (clear_lines), not here: a switch to the engine (init) or a reset would clear every voice's 16 KB
/// in one block, over a board's block budget
fn reset_voice(s: &mut VoiceState, v: usize) {
	let seed = 0x9E37_79B9u32.wrapping_mul(v as u32 + 1);
	let starts = s.starts;
	*s = VOICE_ZERO;
	s.rng = seed;
	s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
	s.ltg = 1.0;
	s.lnn = 1.0;
	s.starts = starts;
	s.d1 = 100.0;
	s.d2 = 100.0;
}

/// a voice's delay lines cleared, if they aren't yet (reset_voice leaves them)
fn clear_lines(s: &mut VoiceState, main: &mut [f32; MAIN_LEN], tube: &mut [f32; SHORT_LEN]) {
	if !s.clean {
		main.fill(0.0);
		tube.fill(0.0);
		s.clean = true;
	}
}

/// one voice's block into mix
#[allow(clippy::too_many_arguments)]
fn process_voice(
	s: &mut VoiceState,
	c: &NoteControls,
	e: &Shared,
	v: usize,
	mb: &mut [f32; MAIN_LEN],
	sb: &mut [f32; SHORT_LEN],
	mix: &mut [f32; BLOCK],
) {
	let mut pres = clampr(c.pressure, 0.0, 1.5);
	if pres.is_nan() {
		pres = 0.0;
	}
	let mut vp = clampr(c.pressure_rate - 0.02, 0.0, 1.0);
	if vp.is_nan() {
		vp = 0.0;
	}
	let vplev = vp / (0.3 + vp);

	let mut wake = false;
	if s.active == 0 {
		if pres <= 0.0 {
			s.starts = c.starts; // (silent: the host's count adopted, no new note)
			return;
		}
		s.active = 1;
		s.quiet = 0;
		wake = true;
	}
	clear_lines(s, mb, sb); // (a voice from silence: its lines before it plays)
	let mut note = c.pitch;
	if note.is_nan() {
		note = 60.0;
	}
	note = clampr(note, NOTE_MIN, NOTE_MAX);
	// a new note (NoteControls::starts): the pitch moving, however far, is the same note bent
	let new_note = c.starts != s.starts;
	s.starts = c.starts;

	// life (micro-randomness, never a vibrato): every note draws its own small offsets (start pitch
	// +-3 cents x life, settling in ~0.1 s; brightness +-8%, tongue kick +-25%, breath noise +-30%);
	// one-pole noise flicker of unit spread: pitch (~10 ms and ~300 ms, ~2 cents rms at life 1),
	// level (~120 ms, ~0.4 dB), brightness (~80 ms), breath noise (~50 ms). Off (life 0): the voice
	// as without it.
	let life = clampr(e.life, 0.0, 1.0);
	let life_on = life > 0.0;
	let (mut l_br, mut l_lv, mut l_nz, mut l_tg) = (1.0f32, 1.0f32, 1.0f32, 1.0f32);
	if life_on {
		let mut r = s.lrng;
		let mut rnd = || {
			r = lcg(r);
			unit(r)
		};
		if new_note || wake {
			s.lpo = 3.0 * rnd();
			s.lbo = 0.08 * rnd();
			s.ltg = 1.0 + 0.25 * rnd();
			s.lnn = 1.0 + 0.3 * rnd();
		}
		let dt = BLOCK as f32 / e.sr;
		s.lpo *= 1.0 - dt * 10.0;
		let mut flick = |x: &mut f32, tc: f32| {
			let k = fmin(dt / tc, 1.0);
			*x = clampr(*x + k * (1.732 * math::sqrt(2.0 / k) * rnd() - *x), -3.0, 3.0);
		};
		flick(&mut s.lnf, 0.01);
		flick(&mut s.lns, 0.3);
		flick(&mut s.llv, 0.12);
		flick(&mut s.lbr, 0.08);
		flick(&mut s.lnz, 0.05);
		s.lrng = r;
		note += 0.01 * life * (s.lpo + 1.6 * s.lnf + 1.2 * s.lns);
		l_br = 1.0 + life * (s.lbo + 0.04 * s.lbr);
		l_lv = 1.0 + 0.05 * life * s.llv;
		l_nz = fmax(1.0 + life * (s.lnn - 1.0 + 0.35 * s.lnz), 0.0);
		l_tg = 1.0 + life * (s.ltg - 1.0);
	}

	// ---- block-rate controls
	let sr = e.sr;
	s.pres_s += e.st.pressure * (pres - s.pres_s); // ~2.5 ms
	if s.pres_s < 1e-6 {
		s.pres_s = 0.0; // no denormals in the decays
	}
	let ps = s.pres_s;
	s.by_s += e.st.timbre * (clampr(c.timbre, -1.0, 1.0) - s.by_s); // ~20 ms
	s.tongue = fmax(s.tongue * e.st.tongue, vplev); // ~25 ms decay
	if s.tongue < 1e-6 {
		s.tongue = 0.0;
	}
	let tg = s.tongue;

	// morph 0 clarinet .. 1 sax. Above ~E5 the cone model overblows easily (real saxophones end
	// around there too), so high notes are pulled towards the middle of the morph
	let m = (0.5 + 0.5 * s.by_s) * (1.0 - 0.5 * clampr((note - 76.0) * (1.0 / 16.0), 0.0, 1.0));
	// period in samples and the fundamental's angular frequency
	let p_ = (sr * (1.0 / 440.0)) * math::exp2((69.0 - note) * (1.0 / 12.0));
	let f0 = sr / p_;
	let w0 = 6.2831853 / p_;

	// bell / tone hole lattice: 2-pole Butterworth lowpass in the main loop (above the cutoff the
	// bore has no resonances, so the reed can't squeak there); the cutoff tracks pitch for high notes
	let mut fc = (FC0 + (FC1 - FC0) * m) * (0.85 + 0.3 * ps);
	if life_on {
		fc *= l_br;
	}
	fc = fmax(fc, FCTRACK * f0);
	let kk = math::tan0(fmin(fc * 3.1415927 / sr, 1.2));
	let bnorm = 1.0 / (1.0 + 1.4142136 * kk + kk * kk);
	let bb0 = kk * kk * bnorm;
	let ba1 = 2.0 * (kk * kk - 1.0) * bnorm;
	let ba2 = (1.0 - 1.4142136 * kk + kk * kk) * bnorm;
	// its phase delay at f0: numerator (1 + z^-1)^2 is 1 sample, plus the denominator's phase
	let (sw, cw) = (sin_poly(w0), cos_poly(w0));
	let (c2w, s2w) = (2.0 * cw * cw - 1.0, 2.0 * sw * cw);
	let tau = 1.0 + atan2_r(-(ba1 * sw + ba2 * s2w), 1.0 + ba1 * cw + ba2 * c2w) / w0;

	// reed: mass-spring, centered finite differences (stable for omega*T < 2)
	let zeta = 0.30 + ZS * m;
	let fr = fmax(FR - 600.0 * m, FRK * f0);
	let wr = fmin(fr * 6.2831853 / sr, 1.4);
	let qr = QR;
	let (a_, b_) = (1.0 / (wr * wr), qr / (2.0 * wr));
	let ia0 = 1.0 / (a_ + b_);
	let (rb, r1, r2) = (ia0, (2.0 * a_ - 1.0) * ia0, -(a_ - b_) * ia0);

	// delay lengths: D1 + D2 + tau + correction = P
	let beta = BETA_CLAR + (BETA_SAX - BETA_CLAR) * m;
	// short tube (cone apex) reflection lowpass: makes the impedance peaks of the higher modes even,
	// so the fundamental is preferred; off for the clarinet (keeps the odd harmonics)
	let cps = clampr((m - 0.2) * 2.5, 0.0, 1.0) * math::exp2(-FCS * f0 * (6.2831853 * 1.442695) / sr);
	let cbs = 1.0 - cps;
	let taus = atan_pos(cps * sw / (1.0 - cps * cw)) / w0;
	let x48 = sr / 48000.0;
	let d2_t = clampr(beta * p_ - taus, 1.0, delay_max(SHORT48, 2, x48));
	let corr = tuning_corr(note, m) * x48; // (in samples at 48 kHz, of a delay that is a time)
	let d1_t = clampr(p_ - d2_t - taus - tau - corr, 2.0, delay_max(MAIN48, 5, x48));
	if new_note || wake {
		// new note: no delay glide
		s.d1 = d1_t;
		s.d2 = d2_t;
	}
	// end reflections. At tiny amplitudes the Bernoulli reed is an open end (p = 0), so after release
	// the tubes would ring on their own end losses for seconds: when the breath is gone, add a loss
	// that makes them die out in ~0.1 s (T60), whatever the tube length
	let rel = clampr(1.0 - ps * 20.0, 0.0, 1.0) * (9.97 / 0.1) / e.sr;
	let g = 0.985 * math::exp2(-rel * d1_t);
	let gs = GS * math::exp2(-rel * d2_t);
	let (d1s, d2s) = (s.d1, s.d2);
	let (dd1, dd2) = ((d1_t - d1s) * (1.0 / BLOCK as f32), (d2_t - d2s) * (1.0 / BLOCK as f32));

	// breath gamma with tongue kick, interpolated over the block
	let gam_t = fmin(gamma_of(ps) * (1.0 + (if life_on { 0.35 * l_tg } else { 0.35 }) * tg), G_MAX);
	let gam0 = s.gam;
	let dgam = (gam_t - gam0) * (1.0 / BLOCK as f32);
	// breath noise: relative noise on gamma (turbulence, more when soft) and audible breath
	// (band-limited noise, 500 Hz .. 3 kHz). The audible breath rises with the square of the pressure
	// up to about the speaking threshold, then fades as the reed takes over; the tongue adds a short
	// burst at note onsets.
	let namt = NG * (0.5 + (1.0 - clampr(ps, 0.0, 1.0))) + 0.15 * tg;
	let nr = clampr(ps * (1.0 / 0.15), 0.0, 1.0);
	let mut nout = NO * nr * nr * (1.0 - 0.85 * clampr((ps - 0.1) * 4.0, 0.0, 1.0)) + 0.06 * tg;
	if life_on {
		nout *= l_nz;
	}
	// growl: pushed hard, or shaking
	let gr_t = clampr((ps - e.growl_from) * 3.0, 0.0, 1.0) + e.shake;
	s.growl += e.st.growl * (fmin(gr_t, 1.2) - s.growl);
	if s.growl < 1e-6 {
		s.growl = 0.0;
	}
	let gdep = 0.45 * s.growl;
	let gf = clampr(0.5 * f0 + 3.0, 25.0, 140.0);
	let ginc = (gf * (4294967296.0 / e.sr)) as u32;
	// output gain: more dynamic range than the physical amplitude alone
	let mut outg_t = 1.2 * (0.30 + 0.70 * clampr(ps, 0.0, 1.2));
	if life_on {
		outg_t *= l_lv;
	}
	// presence band: k * bandpass, Q 0.9, around 2.2 (clarinet) .. 2.6 kHz (sax)
	let prc: SvfCoef = svf_from_g(math::tan0((2200.0 + 400.0 * m) * 3.1415927 / sr), 0.9);
	// soft = darker (more internal wave), loud = brighter (more presence)
	let psc = clampr(ps, 0.0, 1.3);
	let kpr = (2.0 + 2.0 * m) * (0.1 + 0.9 * psc * psc) * prc.k;
	let kbi = (0.5 - 0.3 * m) * (1.8 - psc);
	let outg0 = s.outg;
	let doutg = (outg_t - outg0) * (1.0 / BLOCK as f32);

	// ---- per-sample loop
	const MM: u32 = (MAIN_LEN - 1) as u32;
	const SM: u32 = (SHORT_LEN - 1) as u32;
	let (mut widx, mut rng, mut gph) = (s.widx, s.rng, s.gph);
	let (mut pr1, mut pr2) = (s.pr1, s.pr2);
	let (mut lp, mut lp2, mut ls, mut x1, mut x2, mut pm1, mut gm1) = (s.lp, s.lp2, s.ls, s.x1, s.x2, s.pm1, s.gm1);
	let (mut n1, mut n1b, mut n2, mut gn) = (s.n1, s.n1b, s.n2, s.gn);
	let (nk, nk_lo, gnk) = (e.st.noise, e.st.noise_lo, e.st.growl_noise);
	let (mut d1, mut d2, mut gam, mut og) = (d1s, d2s, gam0, outg0);
	let mut peak = 0.0f32;
	for o in mix.iter_mut() {
		d1 += dd1;
		d2 += dd2;
		gam += dgam;
		og += doutg;
		// noise: white -> band 500 Hz .. 3 kHz
		rng = lcg(rng);
		let wn = unit(rng);
		nk.tick(&mut n1, wn); // 2 x one-pole lowpass at ~3 kHz
		n1b += nk.k * (n1 - n1b);
		n2 += nk_lo * (n1b - n2); // minus a lowpass at ~500 Hz
		let nz = n1b - n2;
		// growl modulator: parabolic sine (the hum) plus a little slow noise
		gph = gph.wrapping_add(ginc);
		let gs_ = unit(gph);
		let gsin = 4.0 * gs_ * (1.0 - gs_.abs());
		gnk.tick(&mut gn, wn);
		let gmod = gsin + 2.0 * gn;
		let gamn = gam * (1.0 + namt * nz + gdep * gmod);

		// main tube: Lagrange-3 read at delay d1 (taps i0+1 .. i0+4 samples back)
		let i0 = d1 as i32 - 1;
		let d = d1 - i0 as f32; // in [1, 2)
		let (dm1, dm2, dm3) = (d - 1.0, d - 2.0, d - 3.0);
		let (p01, p23) = (d * dm1, dm2 * dm3);
		let h0 = -(dm1 * p23) * (1.0 / 6.0);
		let h1 = (d * p23) * 0.5;
		let h2 = -(p01 * dm3) * 0.5;
		let h3 = (p01 * dm2) * (1.0 / 6.0);
		let b0 = widx.wrapping_sub(i0 as u32);
		let bi = h0 * mb[(b0 & MM) as usize]
			+ h1 * mb[(b0.wrapping_sub(1) & MM) as usize]
			+ h2 * mb[(b0.wrapping_sub(2) & MM) as usize]
			+ h3 * mb[(b0.wrapping_sub(3) & MM) as usize];
		// bell reflection
		let yl = bb0 * bi + lp;
		lp = 2.0 * bb0 * bi - ba1 * yl + lp2;
		lp2 = bb0 * bi - ba2 * yl;
		let am = -g * yl;
		// short tube: linear read at delay d2 (>= 1)
		let j0 = d2 as i32;
		let fr2 = d2 - j0 as f32;
		let c0 = widx.wrapping_sub(j0 as u32);
		let (s0, s1) = (sb[(c0 & SM) as usize], sb[(c0.wrapping_sub(1) & SM) as usize]);
		ls += cbs * (s0 + fr2 * (s1 - s0) - ls);
		let bm = -gs * ls;
		let vv = am + bm;

		// reed displacement from the previous pressure difference
		let x = rb * (pm1 - gm1) + r1 * x1 + r2 * x2;
		x2 = x1;
		x1 = x;
		let w = zeta * fmax(1.0 + x, 0.0);
		let xx = gamn - vv;
		let ax = xx.abs();
		let uabs = 0.5 * w * (math::sqrt(w * w + 4.0 * ax) - w);
		let u = if xx >= 0.0 { uabs } else { -uabs };
		let p = vv + u;
		pm1 = p;
		gm1 = gamn;

		mb[(widx & MM) as usize] = bm + u; // a+ = p - a-
		sb[(widx & SM) as usize] = am + u; // b+ = p - b-
		widx = widx.wrapping_add(1);

		// output: bell transmission (bright) plus some internal wave (body), a presence band
		// (radiation / bell brightness, grows with breath) and breath noise
		let tx = bi + am;
		let (v1, _) = svf_tick(tx, &mut pr1, &mut pr2, &prc);
		let y = og * (tx + kbi * bi + kpr * v1 + nout * nz);
		*o += y;
		peak = fmax(peak, y.abs());
	}
	s.widx = widx;
	s.rng = rng;
	s.gph = gph;
	s.pr1 = pr1;
	s.pr2 = pr2;
	s.lp = lp;
	s.lp2 = lp2;
	s.ls = ls;
	s.x1 = x1;
	s.x2 = x2;
	s.pm1 = pm1;
	s.gm1 = gm1;
	s.n1 = n1;
	s.n1b = n1b;
	s.n2 = n2;
	s.gn = gn;
	s.d1 = d1_t;
	s.d2 = d2_t;
	s.gam = gam_t;
	s.outg = outg_t;

	// safety: reset a voice whose state went non-finite or absurd (also catches NaN)
	if !(lp.abs() + x1.abs() + pm1.abs() + peak < 1000.0) {
		reset_voice(s, v);
		return;
	}
	// go idle once released and quiet for longer than a period
	if pres <= 0.0 && peak < 2e-5 {
		s.quiet += 1;
		if s.quiet > (p_ * (1.0 / BLOCK as f32)) as i32 + 3 {
			s.active = 0;
		}
	} else {
		s.quiet = 0;
	}
}

const fn p(name: &'static core::ffi::CStr, min: f32, max: f32, def: f32, text: awva_component::dsp::ParamText) -> ParamDesc {
	ParamDesc { name, group: c"expr", min, max, kind: ParamKind::Continuous, def, text }
}

/// the rates whose pitch is further from 48 kHz than the default 3 cents, each a known fault with
/// its bound (a cent or two above every preset's worst, measured 2026-12-20; the tuning
/// correction, in samples at 48 kHz, now scaled to the rate, took 22050 to 192000 Hz within 1 cent)
const RATE_FAULT: &core::ffi::CStr = c"not diagnosed yet";
const fn rt(rate: i32, cents: f32) -> RateTolerance {
	RateTolerance { rate, cents, may_not_sound: false, why: RATE_FAULT }
}

impl Reed {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters are the
	/// sound's, kept)
	fn silence(&mut self) {
		self.g = INSTRUMENT_AT_REST;
		self.shake = 0.0;
		self.dc1 = 0.0;
		self.dcx = 0.0;
		self.mix = [0.0; BLOCK];
		for (v, (s, c)) in self.vs.iter_mut().zip(self.vc.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			s.starts = 0;
			reset_voice(s, v);
		}
	}
}

// SAFETY: plain data (numbers, arrays and structs of them, a raw pointer): zeroed memory is a value
unsafe impl Engine for Reed {
	const INFO: EngineInfo = EngineInfo {
		name: c"reed",
		title: Some(c"Reed"),
		short_name: c"reed",
		summary: c"single reed: clarinet to saxophone, one model, timbre morphs the bore",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::ACCEL,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 2.0,
		cost: 62.5,
		led: 0x203000,
		mono: MonoFamily::Finger,
		heroes: [Some(c"growl_from"), Some(c"life"), None, None, None, None, None, None],
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] =
		&[p(c"growl_from", 0.5, 1.5, GTH, param_text::GROWL_FROM), p(c"life", 0.0, 1.0, LIFE_DEFAULT, param_text::LIFE)];
	const CONFORMANCE: Conformance = Conformance {
		rate_tolerances: &[
			rt(11025, 7.0), // 5.4
		],
		..Conformance::DEFAULT
	};
	// (init() leaves the delay lines to the blocks after it: a voice's are cleared before it plays,
	// one silent voice's a block; so the bulk region's bytes after init are what they were, and the
	// sound is as over zeros)
	type Stream = ();
	type Bulk = BulkMemory;

	// (the regions are the host's, valid until the next init: the Engine contract)
	#[allow(clippy::not_unsafe_ptr_arg_deref)]
	fn init(&mut self, _stream: *mut (), bulk: *mut BulkMemory, sample_rate: i32, voices: usize) {
		self.bulk = bulk;
		self.sr = sample_rate as f32;
		self.st = Steps::at(r48(self.sr));
		self.nvoices = voices;
		self.growl_from = GTH;
		self.life = LIFE_DEFAULT;
		self.silence();
	}

	fn reset(&mut self) {
		self.silence();
	}

	fn process(&mut self, vc: &[NoteControls], g: &InstrumentControls, output: &mut [f32; BLOCK]) {
		self.g = *g;
		let nv = self.nvoices;
		self.vc[..nv].copy_from_slice(&vc[..nv]); // (vc has voices() controls: the Engine contract)
		// shake: accelerometer magnitude above rest, smoothed per block
		let sh = clampr((self.g.motion.accel_g - 1.15) * 0.8, 0.0, 1.0);
		self.shake += (if sh > self.shake { self.st.shake_up } else { self.st.shake_down }) * (sh - self.shake);
		if self.shake.is_nan() {
			self.shake = 0.0;
		}
		self.mix = [0.0; BLOCK];
		let e = Shared { sr: self.sr, st: self.st, life: self.life, growl_from: self.growl_from, shake: self.shake };
		// SAFETY: the host's bulk region (init)
		let b = unsafe { &mut *self.bulk };
		let nv = self.nvoices;
		for (v, ((s, c), (main, tube))) in
			self.vs[..nv].iter_mut().zip(&self.vc[..nv]).zip(b.main.iter_mut().zip(b.tube.iter_mut())).enumerate()
		{
			process_voice(s, c, &e, v, main, tube, &mut self.mix);
		}
		// one silent voice's lines cleared a block (reset_voice leaves them), so a voice that wakes
		// finds them clear and no block clears them all
		if let Some(v) = self.vs[..nv].iter().position(|s| !s.clean) {
			clear_lines(&mut self.vs[v], &mut b.main[v], &mut b.tube[v]);
		}
		// master: DC blocker (~10 Hz) and a soft safety limiter
		let (mut s1, mut xp, dc) = (self.dc1, self.dcx, self.st.dc);
		for (o, &m) in output.iter_mut().zip(&self.mix) {
			let x = if m.abs() < 1e4 { m } else { 0.0 }; // also catches NaN
			s1 = dc * s1 + x - xp;
			xp = x;
			// soft limit above 4 (asymptote 8), then a hard safety clamp
			let a = s1.abs();
			let lim = if a > 4.0 { 4.0 + (a - 4.0) / (1.0 + 0.25 * (a - 4.0)) } else { a };
			*o = clampr(if s1 < 0.0 { -lim } else { lim }, -8.0, 8.0);
		}
		if !(s1.abs() < 1e6) || s1.abs() + xp.abs() < 1e-9 {
			// NaN guard; exact 0 when silent
			s1 = 0.0;
			xp = 0.0;
		}
		self.dc1 = s1;
		self.dcx = xp;
	}

	fn active_voices(&self) -> i32 {
		let nv = self.nvoices;
		self.vs[..nv].iter().map(|s| s.active).sum()
	}
	fn voices(&self) -> usize {
		self.nvoices
	}
	fn param(&self, i: usize) -> f32 {
		match i {
			0 => self.growl_from,
			1 => self.life,
			_ => 0.0,
		}
	}
	fn param_mut(&mut self, i: usize) -> &mut f32 {
		match i {
			0 => &mut self.growl_from,
			_ => &mut self.life,
		}
	}
}

awva_component::nsc_tables!(Reed, "reed");
awva_component::nsc_component!(Reed, awva_reed_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Reed, awva_reed_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Reed, awva_reed_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Reed, awva_reed_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_reed_embedded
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
	extern crate std;
	use super::*;

	/// the output's DC blocker has the same corner (~10 Hz) at every rate (the per-sample and
	/// per-block steps given at 48 kHz: step48)
	#[test]
	fn the_dc_blocker_has_its_corner_at_every_rate() {
		let corner = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the bulk region
			let mut e: std::boxed::Box<Reed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			e.dc1 = 1.0; // (a step held in the blocker: it decays at its pole)
			let mut out = [0.0f32; BLOCK];
			let blocks = 8;
			for _ in 0..blocks {
				e.process(&[NOTE_AT_REST], &INSTRUMENT_AT_REST, &mut out);
			}
			let n = (blocks * BLOCK) as f32;
			-e.dc1.ln() * rate as f32 / n / (2.0 * core::f32::consts::PI)
		};
		let f48 = corner(48000);
		assert!((f48 - 9.9).abs() < 0.1, "{f48}");
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let f = corner(rate);
			assert!((f / f48 - 1.0).abs() < 0.02, "{rate} Hz: {f} Hz against {f48} Hz");
		}
	}

	/// a new note is the host's count (NoteControls::starts), never the pitch: a held note bent
	/// several semitones a block keeps its life (its per-note offsets drawn once), and a new note a
	/// quarter tone from a ringing one draws its own
	#[test]
	fn a_new_note_is_the_hosts_count_not_the_pitch() {
		// SAFETY: plain data, zeroed is a value (the Engine contract); the bulk region
		let mut e: std::boxed::Box<Reed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		e.life = 1.0;
		let mut out = [0.0f32; BLOCK];
		let mut c = NoteControls { pitch: 60.0, pressure: 0.6, starts: 1, ..NOTE_AT_REST };
		for _ in 0..40 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		let drawn = |e: &Reed| (e.vs[0].lbo, e.vs[0].ltg, e.vs[0].lnn);
		let first = drawn(&e);
		// a fast slide: 3 semitones a block, up an octave and back, the same note
		for k in 1..=8 {
			c.pitch = 60.0 + 3.0 * (if k <= 4 { k } else { 8 - k }) as f32;
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			assert_eq!(drawn(&e), first, "block {k} of the slide");
		}
		// released, still ringing: a new note a quarter tone up
		c.pressure = 0.0;
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_eq!(e.vs[0].active, 1);
		c = NoteControls { pitch: 60.5, pressure: 0.6, starts: 2, ..NOTE_AT_REST };
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_ne!(drawn(&e), first, "the new note drew its own");
	}

	/// A switch to the engine clears no delay line in init (the board's block budget): a voice clears
	/// its own when it wakes, and the blocks after init one silent voice's each; so the engine plays
	/// the same bits over a bulk region another engine left (bytes of 0x5a, a NaN's) as over zeros,
	/// ten notes at once in the first block too
	#[test]
	fn init_leaves_the_lines_to_the_blocks_and_plays_as_over_zeros() {
		for preset in 0..1 {
			let play = |fill: u8| {
				// SAFETY: plain data, zeroed is a value (the Engine contract); the bulk region of any bytes
				let mut e: std::boxed::Box<Reed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				// SAFETY: plain f32 data: any bytes are a value
				unsafe { core::ptr::write_bytes(&mut *bulk as *mut BulkMemory, fill, 1) };
				e.init(core::ptr::null_mut(), &mut *bulk, 48000, MAX_VOICES);
				assert!(e.vs.iter().all(|s| !s.clean), "init clears no line");
				let mut vc = [NOTE_AT_REST; MAX_VOICES];
				let mut out = std::vec::Vec::new();
				for b in 0..200 {
					for (v, c) in vc.iter_mut().enumerate() {
						// (every voice from the first block; voice 9 only from block 30, after the background clears)
						let on = if v == 9 { b >= 30 } else { b < 120 };
						(c.pitch, c.velocity, c.gate, c.starts) = (48.0 + 3.0 * v as f32, 0.7, on as u8, 1);
						let p = if on { 0.7 } else { 0.0 };
						(c.pressure_rate, c.pressure) = (p - c.pressure, p);
					}
					let mut o = [0.0f32; BLOCK];
					e.process(&vc, &INSTRUMENT_AT_REST, &mut o);
					out.extend(o.iter().map(|x| x.to_bits()));
				}
				assert!(e.vs.iter().all(|s| s.clean), "every line cleared within the blocks");
				out
			};
			let zero = play(0);
			assert!(zero.iter().any(|&x| f32::from_bits(x) != 0.0), "preset {preset}: it sounds");
			assert!(play(0x5a) == zero && play(0xff) == zero, "preset {preset}: not as over zeros");
		}
	}
}
