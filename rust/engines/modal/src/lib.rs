// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Modal voice: tuned percussion (vibraphone, marimba, glockenspiel, church bell, kalimba, wine glass).
//!
//! Every voice is a bank of up to NMODES damped resonators, one per partial of the instrument:
//!   z[n+1] = r*e^(jw) * z[n] (+ b*noise[n] when rubbed),  output Im(z)
//! in coupled form re' = c*re - s*im, im' = s*re + c*im (c = r cos w, s = r sin w). The rotation w
//! is set by the note alone and the decay only changes r, so partial frequencies never move except
//! with the note itself (vibrato / bend). The pole radius is exactly sqrt(c^2 + s^2): stable for
//! any r < 1, and the frequency is accurate in float down to the lowest notes.
//!
//! Partial ratios, levels and decay times follow published measurements of the real instruments
//! (Rossing, "Science of Percussion Instruments"; Fletcher & Rossing; church bell partials after
//! Hibberts / Perrin): each model lists per partial its frequency ratio, strike level, how much
//! that level grows with mallet hardness, and its T60 at middle C. Higher notes decay faster
//! (T60 scales with f^-alpha).
//!
//! Playing:
//! - strike (fast pressure rise, pressure_rate): loudness; a harder strike is also a little
//!   brighter (upper partials grow modestly with mallet hardness). The timbre at the moment of the
//!   strike makes the mallet a bit softer (below 0) or harder (above 0). Nothing changes pitch.
//! - holding: the note rings with its natural decay. Lifting the key engages the damper gradually
//!   (fully at release); the pedal is the sustain pedal (lifts the damper).
//! - vibraphone: pressing harder than a normal hold, or rotating the instrument (gyro), adds the
//!   motor tremolo. Wine glass: held pressure rubs the rim (sustained singing tone, level follows
//!   pressure); the other presets ignore pressure after the strike, unless `bow` is on: then
//!   pressing harder than a normal hold (0.55) bows the bar's fundamental, per note: it sustains,
//!   and swells back up gently towards `bow` x half a medium strike at full pressure (a bowed
//!   vibraphone or marimba); a hold without a strike bows it from silence. The strike itself is
//!   unchanged.
//!
//! Safety: per-voice NaN/energy guard and reset, decay changes smoothed (no envelope kinks), master
//! one-block lookahead limiter at 4 and a final clamp at 7.5. No libm (polynomial exp2/sin/cos).
#![no_std]
// (the constants as the model was tuned: 3.1415927 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, PresetTuning, Tuning};
use awva_component::dsp::{
	BLOCK, BandTop, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoteControls, ParamDesc, ParamKind, ParamText, input,
	math::{self, clamp as clampr, fmax, fmin},
	r48, step48,
};
use awva_component::engine::{Engine, EngineInfo, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
const NMODES: usize = 12;
/// + 4 dummy (always zero) slots to pad the mode list
const NSLOT: usize = NMODES + 4;

// ---------------------------------------------------------------------------------------------
// The instrument models: the partials, their tuning and decays; the parameter model picks one

#[derive(Clone, Copy)]
struct Partial {
	/// frequency / note frequency
	ratio: f32,
	/// strike level at full hardness
	amp: f32,
	/// level scales with hardness^hexp (0: independent of the mallet)
	hexp: f32,
	/// decay time (s) at note 60
	t60: f32,
	/// rubbed level (wine glass only)
	bow: f32,
}
struct Model {
	/// number of partials
	n: usize,
	p: [Partial; NMODES],
}

const fn pt(ratio: f32, amp: f32, hexp: f32, t60: f32, bow: f32) -> Partial {
	Partial { ratio, amp, hexp, t60, bow }
}
const fn model<const K: usize>(p: [Partial; K]) -> Model {
	let mut r = [pt(0.0, 0.0, 0.0, 0.0, 0.0); NMODES];
	let mut i = 0;
	while i < K {
		r[i] = p[i];
		i += 1;
	}
	Model { n: K, p: r }
}

const NUM_MODELS: usize = 6;
static MODELS: [Model; NUM_MODELS] = [
	// vibraphone: aluminium bar tuned 1 : 4 : 10, resonator tube; weak torsional and higher bending modes
	model([
		pt(1.000, 1.00, 0.0, 9.0, 0.0),
		pt(4.000, 0.32, 1.2, 2.2, 0.0),
		pt(10.00, 0.11, 2.0, 0.7, 0.0),
		pt(2.760, 0.025, 1.5, 0.5, 0.0),
		pt(6.250, 0.025, 2.0, 0.30, 0.0),
		pt(13.50, 0.02, 2.5, 0.15, 0.0),
		pt(17.80, 0.03, 2.5, 0.15, 0.0),
	]),
	// marimba: rosewood bar tuned 1 : 3.96 : 9.86 (Rossing, E3 bar), resonator; short woody torsional modes
	model([
		pt(1.000, 1.00, 0.0, 1.6, 0.0),
		pt(3.960, 0.38, 1.3, 0.35, 0.0),
		pt(9.860, 0.13, 2.0, 0.10, 0.0),
		pt(2.800, 0.06, 1.5, 0.06, 0.0),
		pt(5.600, 0.05, 1.8, 0.04, 0.0),
		pt(7.300, 0.04, 2.0, 0.03, 0.0),
		pt(12.30, 0.03, 2.5, 0.025, 0.0),
		pt(15.90, 0.04, 2.5, 0.03, 0.0),
	]),
	// glockenspiel: steel bar, free-free bending modes 1 : 2.71 : 5.15 : 8.43 (Rossing, glockenspiel)
	model([
		pt(1.000, 1.00, 0.0, 6.0, 0.0),
		pt(2.710, 0.42, 1.2, 1.2, 0.0),
		pt(5.150, 0.20, 1.8, 0.5, 0.0),
		pt(8.430, 0.09, 2.2, 0.25, 0.0),
		pt(12.60, 0.05, 2.5, 0.12, 0.0),
		pt(3.600, 0.04, 1.5, 0.20, 0.0),
		pt(7.100, 0.03, 2.0, 0.10, 0.0),
	]),
	// tuned church bell, prime = note: hum 0.5, tierce 1.183 (minor third), quint 1.506,
	// nominal 2.0, deciem 2.514, undeciem 2.662, duodeciem 3.011, upper octave 4.166 ...
	model([
		pt(1.000, 0.55, 0.3, 9.0, 0.0),
		pt(0.500, 0.45, 0.0, 14.0, 0.0),
		pt(1.183, 0.60, 0.4, 8.0, 0.0),
		pt(1.506, 0.25, 0.6, 5.0, 0.0),
		pt(2.000, 1.00, 0.8, 6.0, 0.0),
		pt(2.514, 0.35, 1.2, 3.5, 0.0),
		pt(2.662, 0.25, 1.3, 3.0, 0.0),
		pt(3.011, 0.30, 1.5, 2.5, 0.0),
		pt(4.166, 0.20, 1.8, 1.6, 0.0),
		pt(5.433, 0.12, 2.2, 1.0, 0.0),
		pt(6.796, 0.08, 2.5, 0.7, 0.0),
	]),
	// kalimba: steel tine clamped at one end: 1 : 6.27 : 17.55, plus short box/knock modes
	model([
		pt(1.000, 1.00, 0.0, 3.5, 0.0),
		pt(6.270, 0.20, 1.5, 0.25, 0.0),
		pt(17.55, 0.06, 2.5, 0.06, 0.0),
		pt(3.100, 0.04, 1.5, 0.05, 0.0),
		pt(10.30, 0.03, 2.0, 0.04, 0.0),
	]),
	// wine glass, (m,0) modes 1 : 2.32 : 4.25 : 6.63 : 9.4; rubbing the rim drives the (2,0) mode
	model([
		pt(1.000, 1.00, 0.0, 12.0, 1.0),
		pt(2.320, 0.35, 1.0, 5.0, 0.12),
		pt(4.250, 0.15, 1.8, 2.5, 0.03),
		pt(6.630, 0.07, 2.2, 1.2, 0.0),
		pt(9.400, 0.04, 2.5, 0.7, 0.0),
	]),
];

/// the factory presets (presets/modal: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

// ---------------------------------------------------------------------------------------------
// Tuning constants

/// partials fade in above 16..24 Hz
const F_LO0: f32 = 16.0;
const F_LO1: f32 = 24.0;
/// and out between 14 and 20 kHz (at 48 kHz; BandTop brings them under a lower rate's max_hz)
const F_HI0: f32 = 14000.0;
const F_HI1: f32 = 20000.0;
/// strike strength below this ends a strike
const STRIKE_REARM: f32 = 0.02;
/// amplitude of a full strike (times preset and partial levels)
const STRIKE_LEVEL: f32 = 1.6;
/// damper decay rate (1/s, T60 0.15 s), times the damper parameter
const DAMP_SIGMA: f32 = 46.0;
/// slowest natural decay (T60 69 s): poles stay inside the unit circle
const SIGMA_MIN: f32 = 0.1;
/// max negative damping of the rub (1/s)
const BOW_GROW: f32 = 40.0;
/// max extra damping by the rub above target, per unit pressure
const BOW_DAMP: f32 = 6.0;
/// soft cap on a voice's mode energy (sum |z|^2)
const ENERGY_CAP: f32 = 9.0;
/// above this (or NaN) the voice is reset
const ENERGY_BAD: f32 = 1e4;
/// released voice below this goes idle
const GATE_ENERGY: f32 = 1e-10;
// expression: the bow (held pressure on a struck bar). Its amount is the pressure from BOWX_P0 (a
// normal hold: none) to 1; it drives the fundamental only, never damps it (unlike the wine glass's rub)
const BOWX_P0: f32 = 0.55;
/// target amplitude at bow 1, full pressure: half a medium strike
const BOWX_LVL: f32 = 0.5;
/// its growth rate (1/s, about 70 dB/s at most) below the target
const BOWX_GROW: f32 = 8.0;
/// the bow hair: noise for an rms of this share of the target
const BOWX_NOISE: f32 = 0.05;
/// master limiter threshold
const LIMIT: f32 = 4.0;
/// final safety clamp
const CLIP: f32 = 7.5;

// ---------------------------------------------------------------------------------------------
// Live parameters. A preset sets all of them; writes can arrive between any two blocks. None of
// them moves a partial frequency: mallet and tone values act at the next strike, decay/damper
// values change decay rates (smoothed), tremolo and rub change amplitudes only.

/// level: strike level (preset level matching)
const LEVEL: usize = 0;
/// mallet: pressure_rate where a strike starts
const THRESH: usize = 1;
/// mallet: pressure_rate above thresh for a full strike (sensitivity)
const SPAN: usize = 2;
/// mallet: hardness of the softest strike
const HARD: usize = 3;
/// mallet: hardness added by strike strength
const HARDVEL: usize = 4;
/// mallet: hardness change per unit of timbre (at the strike)
const TILT: usize = 5;
/// mallet: fraction of the ringing a full strike stops
const MUTE: usize = 6;
/// tone: level of all partials but the first, relative to the preset
const UPPER: usize = 7;
/// decay: T60 scale
const DECAY: usize = 8;
/// decay: T60 ~ f^-keytrack over the keyboard
const KEYTRACK: usize = 9;
/// decay: extra damping of upper partials, per unit of frequency ratio
const HFDAMP: usize = 10;
/// damper: strength on release (1 = vibraphone damper bar)
const DAMPER: usize = 11;
/// damper: key pressure above which the damper is fully lifted
const LIFT: usize = 12;
/// damper: how far the pedal lifts the damper (1 = fully)
const PEDAL: usize = 13;
/// trem: motor tremolo on/off (vibraphone)
const TREM: usize = 14;
/// trem: motor speed (Hz) without gyro
const TREMRATE: usize = 15;
/// trem: maximum amplitude modulation depth
const TREMDEPTH: usize = 16;
/// trem: key pressure where the pressure tremolo starts
const TREMTHR: usize = 17;
/// rub: rubbed level per unit pressure (wine glass; 0 = off)
const RUB: usize = 18;
/// rub: noise share of the rubbed excitation
const RUBNOISE: usize = 19;
/// model: the instrument (MODELS: its partials and decays)
const MODEL: usize = 20;
/// expression: held pressure bows the fundamental of a struck bar (0 = off)
const BOW: usize = 21;
const NUM_PARAMS: usize = 22;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, kind: ParamKind, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind, def: 0.0, text }
}
const C: ParamKind = ParamKind::Continuous;
/// the parameters (their defaults: the default preset's, below)
const DESCS: [ParamDesc; NUM_PARAMS] = [
	d(c"level", c"level", 0.1, 3.0, C, param_text::LEVEL),
	d(c"thresh", c"mallet", 0.005, 0.2, C, param_text::THRESH),
	d(c"span", c"mallet", 0.2, 1.5, C, param_text::SPAN),
	d(c"hard", c"mallet", 0.2, 1.2, C, param_text::HARD),
	d(c"hardvel", c"mallet", 0.0, 1.0, C, param_text::HARDVEL),
	d(c"tilt", c"mallet", 0.0, 0.5, C, param_text::TILT),
	d(c"mute", c"mallet", 0.0, 1.0, C, param_text::MUTE),
	d(c"upper", c"tone", 0.0, 2.0, C, param_text::UPPER),
	d(c"decay", c"decay", 0.1, 4.0, C, param_text::DECAY),
	d(c"keytrack", c"decay", 0.0, 1.5, C, param_text::KEYTRACK),
	d(c"hfdamp", c"decay", 0.0, 1.0, C, param_text::HFDAMP),
	d(c"damper", c"damper", 0.0, 2.0, C, param_text::DAMPER),
	d(c"lift", c"damper", 0.02, 0.5, C, param_text::LIFT),
	d(c"pedal", c"damper", 0.0, 1.0, C, param_text::PEDAL),
	d(c"trem", c"trem", 0.0, 1.0, ParamKind::Toggle, param_text::TREM),
	d(c"tremrate", c"trem", 1.0, 10.0, C, param_text::TREMRATE),
	d(c"tremdepth", c"trem", 0.0, 1.0, C, param_text::TREMDEPTH),
	d(c"tremthr", c"trem", 0.2, 1.2, C, param_text::TREMTHR),
	d(c"rub", c"rub", 0.0, 1.0, C, param_text::RUB),
	d(c"rubnoise", c"rub", 0.0, 0.3, C, param_text::RUBNOISE),
	d(c"model", c"model", 0.0, 5.0, ParamKind::Steps, param_text::MODEL),
	d(c"bow", c"expression", 0.0, 1.0, C, param_text::BOW),
];
/// every factory preset's values, read from its file at compile time
static FACTORY: [[f32; NUM_PARAMS]; NUM_PRESETS] = FACTORY_VALUES;
const FACTORY_VALUES: [[f32; NUM_PARAMS]; NUM_PRESETS] =
	awva_component::factory::factories::<NUM_PARAMS, NUM_PRESETS>(&presets::FILES, &presets::NAMES, &DESCS);
const PARAMS: [ParamDesc; NUM_PARAMS] = awva_component::factory::with_defaults(DESCS, &FACTORY_VALUES[DEFAULT_PRESET]);
const PRESETS: [PresetInfo; NUM_PRESETS] = {
	let mut r = [PresetInfo { name: c"", heroes: None }; NUM_PRESETS];
	let mut i = 0;
	while i < NUM_PRESETS {
		r[i].name = presets::NAMES[i];
		i += 1;
	}
	r
};

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	/// mode states (slots NMODES.. are always 0)
	re: [f32; NSLOT],
	im: [f32; NSLOT],
	/// smoothed per-sample decay of each mode
	a: [f32; NMODES],
	// mode list of the current block: active slots (padded to a multiple of 4) and coefficients
	lc: [f32; NSLOT],
	ls: [f32; NSLOT],
	lb: [f32; NSLOT],
	lidx: [u8; NSLOT],
	nact: i32,
	/// slots active in the last block
	on_mask: u32,
	/// the host's count of notes started on the voice, as of the last block (NoteControls::starts)
	starts: u32,
	/// strike strength already delivered in the current strike
	sdone: f32,
	/// pressure before the current rise
	pbase: f32,
	/// smoothed tremolo depth (vibraphone)
	trem: f32,
	/// tremolo gain at the end of the last block
	tgain: f32,
	rng: u32,
	active: i32,
	/// fade out over the next block and reset (preset change)
	fade: i32,
}

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Modal {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// the model (MODELS)
	pr: usize,
	sr: f32,
	inv_sr: f32,
	/// 2 pi / sr
	w_hz: f32,
	/// the partials' fade at the top (F_HI0, F_HI1 under the rate's max_hz)
	top: BandTop,
	/// live parameters
	prm: [f32; NUM_PARAMS],
	/// derived from prm
	inv_span: f32,
	inv_lift: f32,
	/// decay rates (1/s) of the preset's partials at note 60
	sig_ref: [f32; NMODES],
	/// smoothed gyro tremolo depth
	gyro: f32,
	st: Steps,
	trem_phase: f32,
	lim_gain: f32,
	peak_prev: f32,
	mix: [f32; BLOCK],
	/// limiter lookahead
	delay: [f32; BLOCK],
	/// rub noise
	x: [f32; BLOCK],
	/// voice output
	out: [f32; BLOCK],
	vs: [VoiceState; MAX_VOICES],
}

// ---------------------------------------------------------------------------------------------
// Helpers (no libm)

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
fn sin_turn(p: f32) -> f32 {
	let mut x = 6.2831853 * p - 3.1415927; // [-pi, pi), sin(x + pi) = -sin(x)
	if x > 1.5707963 {
		x = 3.1415927 - x;
	} else if x < -1.5707963 {
		x = -3.1415927 - x;
	}
	-sin_poly(x)
}
/// 1/sqrt(x) for x > 0, relative error ~5e-6
#[inline(always)]
fn rsqrt_fast(x: f32) -> f32 {
	let mut y = f32::from_bits(0x5f37_5a86u32.wrapping_sub(x.to_bits() >> 1));
	y = y * (1.5 - 0.5 * x * y * y);
	y = y * (1.5 - 0.5 * x * y * y);
	y
}

fn reset_voice(s: &mut VoiceState) {
	s.re = [0.0; NSLOT];
	s.im = [0.0; NSLOT];
	s.a = [0.0; NMODES];
	s.nact = 0;
	s.on_mask = 0;
	s.sdone = 0.0;
	s.trem = 0.0;
	s.tgain = 1.0;
	s.fade = 0;
}

/// Run the mode list over the block into out (overwritten). Four modes per pass keep their states
/// and coefficients in registers; the modes are independent chains the in-order core can interleave.
#[inline(always)]
fn run_modes<const INPUT: bool>(s: &mut VoiceState, x: &[f32; BLOCK], out: &mut [f32; BLOCK]) {
	*out = [0.0; BLOCK];
	let nact = s.nact.clamp(0, NSLOT as i32) as usize;
	let mut m = 0;
	while m + 3 < nact {
		let ix = |k: usize| s.lidx[k] as usize & (NSLOT - 1);
		let (i0, i1, i2, i3) = (ix(m), ix(m + 1), ix(m + 2), ix(m + 3));
		let (mut r0, mut q0, mut r1, mut q1) = (s.re[i0], s.im[i0], s.re[i1], s.im[i1]);
		let (mut r2, mut q2, mut r3, mut q3) = (s.re[i2], s.im[i2], s.re[i3], s.im[i3]);
		let (c0, c1, c2, c3) = (s.lc[m], s.lc[m + 1], s.lc[m + 2], s.lc[m + 3]);
		let (s0, s1, s2, s3) = (s.ls[m], s.ls[m + 1], s.ls[m + 2], s.ls[m + 3]);
		let (b0, b1, b2, b3) = (s.lb[m], s.lb[m + 1], s.lb[m + 2], s.lb[m + 3]);
		for (o, &xn) in out.iter_mut().zip(x) {
			let (t0, t1, t2, t3) = if INPUT {
				(c0 * r0 - s0 * q0 + b0 * xn, c1 * r1 - s1 * q1 + b1 * xn, c2 * r2 - s2 * q2 + b2 * xn, c3 * r3 - s3 * q3 + b3 * xn)
			} else {
				(c0 * r0 - s0 * q0, c1 * r1 - s1 * q1, c2 * r2 - s2 * q2, c3 * r3 - s3 * q3)
			};
			q0 = s0 * r0 + c0 * q0;
			q1 = s1 * r1 + c1 * q1;
			q2 = s2 * r2 + c2 * q2;
			q3 = s3 * r3 + c3 * q3;
			r0 = t0;
			r1 = t1;
			r2 = t2;
			r3 = t3;
			*o += (q0 + q1) + (q2 + q3);
		}
		s.re[i0] = r0;
		s.im[i0] = q0;
		s.re[i1] = r1;
		s.im[i1] = q1;
		s.re[i2] = r2;
		s.im[i2] = q2;
		s.re[i3] = r3;
		s.im[i3] = q3;
		m += 4;
	}
}

/// strike amplitude for strength 0..1 (about 26 dB of dynamics)
#[inline(always)]
fn strike_level(st: f32) -> f32 {
	STRIKE_LEVEL * st * (1.5 - 0.5 * st)
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the motor tremolo's depth (a note's), the gyro's attack and release (~0.5 s)
	trem: f32,
	gyro_up: f32,
	gyro_down: f32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps { trem: step48(0.1, r48), gyro_up: step48(0.05, r48), gyro_down: step48(0.0015, r48) }
	}
}

struct Ctx<'a> {
	q: &'a [f32; NUM_PARAMS],
	st: Steps,
	model: &'static Model,
	inv_span: f32,
	inv_lift: f32,
	inv_sr: f32,
	w_hz: f32,
	top: BandTop,
	sustain: f32,
	gyro: f32,
	sig_ref: &'a [f32; NMODES],
}

fn process_voice(
	s: &mut VoiceState,
	c: &NoteControls,
	e: &Ctx,
	trem_lfo: f32,
	x: &mut [f32; BLOCK],
	out: &mut [f32; BLOCK],
	mix: &mut [f32; BLOCK],
) {
	let pm = e.model;
	let q = e.q;
	let pres = clampr(c.pressure, 0.0, 1.5);
	let held = pres > 0.0;
	let starget = clampr((c.pressure_rate - q[THRESH]) * e.inv_span, 0.0, 1.0);

	if s.active == 0 {
		if !held && starget <= STRIKE_REARM {
			s.starts = c.starts; // (a silent voice takes the host's count: no new note)
			s.sdone = 0.0;
			s.pbase = pres;
			return;
		}
		reset_voice(s);
		s.active = 1;
	} else if s.fade != 0 || c.starts != s.starts {
		// a new note (the host's count moved on: NoteControls::starts; also at the same pitch, while a
		// pitch moving with the same count is the note bent or slid) or preset on a sounding voice:
		// fade the old one out over this block with its old partials (about -45 dB), then start fresh
		// next block (a pending strike comes then)
		let nact = s.nact.clamp(0, NSLOT as i32) as usize;
		for (lc, ls) in s.lc[..nact].iter_mut().zip(&mut s.ls[..nact]) {
			*lc *= 0.85;
			*ls *= 0.85;
		}
		run_modes::<false>(s, x, out);
		for (m, o) in mix.iter_mut().zip(out.iter()) {
			*m += *o;
		}
		reset_voice(s);
		s.starts = c.starts;
		s.pbase = 0.0; // a new note may strike even when the voice was taken from a held key
		return;
	}
	s.starts = c.starts;

	let f0 = 440.0 * math::exp2((c.pitch - 69.0) * (1.0 / 12.0));
	// decay over the keyboard: T60 ~ (f0 / f_C4)^-alpha
	let pitch_decay = math::exp2(q[KEYTRACK] * (c.pitch - 60.0) * (1.0 / 12.0));
	// damper: engages as the key is lifted (fully at release), lifted by the sustain pedal
	let ped = 1.0 - clampr(e.sustain, 0.0, 1.0) * q[PEDAL];
	let damp = DAMP_SIGMA * q[DAMPER] * ped * ped * clampr(1.0 - pres * e.inv_lift, 0.0, 1.0);

	// --- strike ---------------------------------------------------------------------------------
	// A strike is a fast pressure rise; its strength is delivered as it grows (a rise over several
	// control updates adds up). Only rises that start from a light touch strike: pressure changes
	// while holding must not retrigger the mallet.
	let mut dlev = 0.0f32;
	if starget <= STRIKE_REARM {
		s.sdone = 0.0;
		s.pbase = pres;
	} else if starget > s.sdone + 0.005 {
		let from_light = clampr((0.3 - s.pbase) * 4.0, 0.0, 1.0);
		dlev = from_light * (strike_level(starget) - strike_level(s.sdone)) * q[LEVEL];
		s.sdone = starget;
	}
	let keep = 1.0 - q[MUTE] * clampr(dlev * (1.0 / STRIKE_LEVEL), 0.0, 1.0);
	// mallet hardness: strike strength, a little timbre (at the moment of the strike only)
	let hard = (q[HARD] + q[HARDVEL] * starget) * (1.0 + q[TILT] * clampr(c.timbre, -1.0, 1.0));
	let lhard = if hard > 1e-3 { hard } else { 1e-3 };

	// --- rub (wine glass) -------------------------------------------------------------------------
	let rublev = q[RUB] * fmax(pres - 0.05, 0.0);
	let bdamp = -BOW_DAMP * pres;
	// --- bow (expression): the fundamental's target amplitude from the held pressure
	let bowt = if q[BOW] > 0.0 && held {
		q[BOW] * BOWX_LVL * q[LEVEL] * clampr((pres - BOWX_P0) * (1.0 / (1.0 - BOWX_P0)), 0.0, 1.0)
	} else {
		0.0
	};
	let rubbing = (held && rublev > 1e-4) || bowt > 1e-4;

	// --- partials -------------------------------------------------------------------------------
	let mut mask = 0u32;
	let mut m = 0usize;
	let was_on = s.on_mask;
	for (k, p) in pm.p[..pm.n.min(NMODES)].iter().enumerate() {
		let f = f0 * p.ratio;
		let fade = fmin(clampr((f - F_LO0) * (1.0 / (F_LO1 - F_LO0)), 0.0, 1.0), e.top.level(f));
		if !(fade > 0.0) {
			if was_on & (1u32 << k) != 0 {
				s.re[k] = 0.0;
				s.im[k] = 0.0;
				s.a[k] = 0.0;
			}
			continue;
		}
		mask |= 1u32 << k;
		let (mut re, mut im) = (s.re[k], s.im[k]);
		if dlev > 0.0 {
			// hardness^hexp as 2^(hexp*log2(hard)) would need a log; hexp is small, use repeated
			// products of the (<= 1.3) hardness with a fractional remainder blended linearly
			let (mut hp, mut ex) = (1.0f32, p.hexp);
			while ex >= 1.0 {
				hp *= lhard;
				ex -= 1.0;
			}
			hp *= 1.0 + ex * (lhard - 1.0);
			let amp = dlev * (if k > 0 { p.amp * q[UPPER] } else { p.amp }) * hp * fade;
			re = re * keep + amp;
			im *= keep;
			s.re[k] = re;
			s.im[k] = im;
		}
		// rotation: set by the note only
		let wk = f * e.w_hz;
		let (mut cw, mut sw) = if wk > 1.5707963 {
			let xx = 3.1415927 - wk;
			(-cos_poly(xx), sin_poly(xx))
		} else {
			(cos_poly(wk), sin_poly(wk))
		};
		let g = 1.5 - 0.5 * (cw * cw + sw * sw); // unit magnitude
		cw *= g;
		sw *= g;
		// decay: natural (per partial, over the keyboard), damper (stronger for high partials), rub
		let mut sigma = fmax(e.sig_ref[k] * pitch_decay, SIGMA_MIN) + damp * (1.0 + f * (1.0 / 3000.0));
		let mut b = 0.0f32;
		if k == 0 && bowt > 1e-4 {
			// the bow: drive below the target, never damp above it
			let t = bowt * fade;
			let mag2 = re * re + im * im;
			let beta = clampr(BOWX_GROW * (1.0 - mag2 / (t * t)), 0.0, BOWX_GROW);
			let an = fmax(sigma * e.inv_sr, 1e-6);
			b = BOWX_NOISE * 1.7320508 * t * 2.0 * (an * rsqrt_fast(an));
			sigma -= beta;
		} else if rubbing && p.bow > 0.0 && rublev > 1e-4 {
			let t = rublev * p.bow * fade;
			let mag2 = re * re + im * im;
			let beta = clampr(BOW_GROW * (1.0 - mag2 / (t * t)), bdamp, BOW_GROW);
			// noise for an rms of rubnoise*T from the noise alone (uniform noise, var 1/3)
			let an = fmax(sigma * e.inv_sr, 1e-6);
			b = q[RUBNOISE] * 1.7320508 * t * 2.0 * (an * rsqrt_fast(an));
			sigma -= beta;
		}
		// decay changes (damper, rub) are smoothed over a few blocks: a step in the decay rate is a
		// kink in the envelope, audible as a tick on loud notes. Frequencies are not affected.
		let at = clampr(sigma * e.inv_sr, -0.001, 0.03);
		let a = if was_on & (1u32 << k) != 0 { s.a[k] + 0.25 * (at - s.a[k]) } else { at };
		s.a[k] = a;
		let r = 1.0 + a * (-1.0 + a * (0.5 - a * (1.0 / 6.0))); // exp(-a)
		s.lidx[m] = k as u8;
		s.lc[m] = r * cw;
		s.ls[m] = r * sw;
		s.lb[m] = b;
		m += 1;
	}
	s.on_mask = mask;
	let mut pad = 0;
	while m < NSLOT && (m & 3) != 0 {
		// pad with dummy modes
		s.lidx[m] = (NMODES + pad) as u8;
		s.lc[m] = 0.0;
		s.ls[m] = 0.0;
		s.lb[m] = 0.0;
		pad += 1;
		m += 1;
	}
	s.nact = m as i32;

	// --- audio ----------------------------------------------------------------------------------
	if rubbing {
		let mut rng = s.rng;
		for xn in x.iter_mut() {
			rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			*xn = rng as i32 as f32 * 4.6566129e-10;
		}
		s.rng = rng;
		run_modes::<true>(s, x, out);
	} else {
		run_modes::<false>(s, x, out);
	}

	// vibraphone motor tremolo: pressing harder than a normal hold, or the gyro (shared phase)
	if q[TREM] > 0.5 {
		let dt = fmax(clampr((pres - q[TREMTHR]) * (1.0 / 0.3), 0.0, 1.0), e.gyro);
		s.trem += e.st.trem * (dt - s.trem);
		if !(s.trem > 1e-4) {
			s.trem = 0.0;
		}
	} else {
		s.trem = 0.0;
	}

	// --- guard, energy cap, gating ----------------------------------------------------------------
	let mut energy = 0.0f32;
	for (re, im) in s.re[..NMODES].iter_mut().zip(&mut s.im[..NMODES]) {
		let m2 = *re * *re + *im * *im;
		// flush partials that decayed below -200 dB before they reach denormals
		if m2 < 1e-20 {
			*re = 0.0;
			*im = 0.0;
		}
		energy += m2;
	}
	if !(energy < ENERGY_BAD) {
		// NaN, Inf or runaway: drop this block and reset the voice
		reset_voice(s);
		s.active = 0;
		return;
	}
	if energy > ENERGY_CAP {
		let gsc = 3.0 * rsqrt_fast(energy); // sqrt(ENERGY_CAP / energy)
		for (re, im) in s.re[..NMODES].iter_mut().zip(&mut s.im[..NMODES]) {
			*re *= gsc;
			*im *= gsc;
		}
	}
	// tremolo gain (depth 0.6 at most; amplitude only, never pitch), interpolated over the block
	let g1 = 1.0 - q[TREMDEPTH] * s.trem * (0.5 + 0.5 * trem_lfo);
	if g1 != 1.0 || s.tgain != 1.0 {
		let dg = (g1 - s.tgain) * (1.0 / BLOCK as f32);
		let mut g = s.tgain;
		for (mx, o) in mix.iter_mut().zip(out.iter()) {
			g += dg;
			*mx += *o * g;
		}
	} else {
		for (mx, o) in mix.iter_mut().zip(out.iter()) {
			*mx += *o;
		}
	}
	s.tgain = g1;
	if !held && s.sdone <= 0.0 && energy < GATE_ENERGY {
		reset_voice(s);
		s.active = 0;
	}
}

impl Modal {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.gyro = 0.0;
		self.trem_phase = 0.0;
		self.lim_gain = 1.0;
		self.peak_prev = 0.0;
		self.g = INSTRUMENT_AT_REST;
		self.mix = [0.0; BLOCK];
		self.delay = [0.0; BLOCK];
		self.x = [0.0; BLOCK];
		self.out = [0.0; BLOCK];
		for (v, (c, s)) in self.vc.iter_mut().zip(self.vs.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			reset_voice(s);
			s.starts = 0;
			s.pbase = 0.0;
			s.rng = 0x9e37_79b9u32.wrapping_mul(v as u32 + 1);
			s.active = 0;
		}
	}
	/// the values derived from the parameters (in their ranges: every writer clamps, engine.rs).
	/// Cheap; called after each live write and by set_preset.
	fn params_changed(&mut self) {
		self.inv_span = 1.0 / self.prm[SPAN];
		self.inv_lift = 1.0 / self.prm[LIFT];
		self.pr = (self.prm[MODEL] as i32).clamp(0, NUM_MODELS as i32 - 1) as usize;
		let p = &MODELS[self.pr];
		let (hfdamp, decay) = (self.prm[HFDAMP], self.prm[DECAY]);
		for (k, sr) in self.sig_ref.iter_mut().enumerate() {
			*sr = if k < p.n { 6.9077553 * (1.0 + hfdamp * (p.p[k].ratio - 1.0)) / (p.p[k].t60 * decay) } else { 0.0 };
		}
	}
	/// the sounding voices fade out over the next block
	fn fade_all(&mut self) {
		for s in self.vs.iter_mut() {
			if s.active != 0 {
				s.fade = 1;
			}
		}
	}
	/// prm, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name):
	/// sounding voices fade out over one block
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.params_changed();
		self.fade_all();
	}
}

// SAFETY: plain data (numbers, arrays and structs of them): zeroed memory is a value
unsafe impl Engine for Modal {
	const INFO: EngineInfo = EngineInfo {
		name: c"modal",
		title: Some(c"Modal"),
		short_name: c"modal",
		summary: c"tuned percussion: banks of damped resonators, struck or rubbed (6 presets)",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::SPIN | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 5.0,
		// 20000 a block / 320; measured 61.7 (bell 19736, the worst preset, its bow on)
		cost: 62.5,
		led: 0x001840,
		mono: MonoFamily::Struck, // (a struck note can't slide: the new key strikes)
		heroes: [
			Some(c"hard"),
			Some(c"decay"),
			Some(c"upper"),
			Some(c"keytrack"),
			Some(c"hfdamp"),
			Some(c"damper"),
			Some(c"tremdepth"),
			Some(c"rub"),
		],
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// the presets inharmonic by design (the models): no period to compare with the note, so the
	// tuning check measures the partial tuned to the note, which the model sets exactly (measured
	// 2026-10-26: within 0.01 c for the bell, 0.11 c for the glass)
	const CONFORMANCE: Conformance = Conformance {
		preset_tuning: &[
			PresetTuning {
				preset: c"bell",
				tuning: Tuning {
					cents: 2.0,
					partial: 1.0,
					why: Some(c"a church bell's partials are inharmonic (hum 0.5, prime 1, tierce 1.183, quint 1.506, nominal 2, ...): the prime is the note"),
					..Tuning::DEFAULT
				},
			},
			PresetTuning {
				preset: c"wine glass",
				tuning: Tuning {
					cents: 2.0,
					partial: 1.0,
					why: Some(c"a glass's (m,0) modes are inharmonic (1, 2.32, 4.25, 6.63, 9.4): the first is the note"),
					..Tuning::DEFAULT
				},
			},
		],
		..Conformance::DEFAULT
	};
	type Stream = ();
	type Bulk = ();

	fn init(&mut self, _stream: *mut (), _bulk: *mut (), sample_rate: i32, voices: usize) {
		self.sr = sample_rate as f32;
		self.st = Steps::at(r48(self.sr));
		self.inv_sr = 1.0 / self.sr;
		self.w_hz = 6.2831853 / self.sr;
		self.top = BandTop::new(F_HI0, F_HI1, self.sr);
		self.nvoices = voices;
		self.silence();
		self.set_preset(DEFAULT_PRESET as i32);
	}

	fn reset(&mut self) {
		// (no voice sounds: the sound as the parameters say at once, the preset kept)
		self.silence();
		self.params_loaded(self.preset);
	}

	fn process(&mut self, vc: &[NoteControls], g: &InstrumentControls, output: &mut [f32; BLOCK]) {
		self.g = *g;
		let nv = self.nvoices;
		self.vc[..nv].copy_from_slice(&vc[..nv]); // (vc has voices() controls: the Engine contract)
		// gyro -> vibraphone motor (depth follows rotation, ~0.5 s fade after it stops)
		let sp = &self.g.motion.spin;
		let rot = sp[0].abs() + sp[1].abs() + sp[2].abs();
		let gt = fmin(1.5 * rot, 1.0);
		self.gyro += (if gt > self.gyro { self.st.gyro_up } else { self.st.gyro_down }) * (gt - self.gyro);
		if !(self.gyro > 1e-4) {
			self.gyro = 0.0;
		}
		// motor speed ~5 Hz (a little faster with more rotation); one shared phase like a real motor
		self.trem_phase += (self.prm[TREMRATE] + 2.0 * self.gyro) * BLOCK as f32 * self.inv_sr;
		if self.trem_phase >= 1.0 {
			self.trem_phase -= 1.0;
		}
		let lfo = sin_turn(self.trem_phase);

		self.mix = [0.0; BLOCK];
		let ctx = Ctx {
			q: &self.prm,
			model: &MODELS[self.pr],
			inv_span: self.inv_span,
			inv_lift: self.inv_lift,
			st: self.st,
			inv_sr: self.inv_sr,
			w_hz: self.w_hz,
			top: self.top,
			sustain: self.g.sustain,
			gyro: self.gyro,
			sig_ref: &self.sig_ref,
		};
		let nv = self.nvoices;
		for (s, c) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]) {
			process_voice(s, c, &ctx, lfo, &mut self.x, &mut self.out, &mut self.mix);
		}

		let (mut peak, mut sabs) = (0.0f32, 0.0f32);
		for m in &self.mix {
			let a = m.abs();
			sabs += a;
			peak = fmax(peak, a);
		}
		if !(sabs < 1e9) {
			// non-finite: silence the block and reset everything
			*output = [0.0; BLOCK];
			self.mix = [0.0; BLOCK];
			self.delay = [0.0; BLOCK];
			for s in self.vs[..nv].iter_mut() {
				reset_voice(s);
				s.active = 0;
			}
			self.lim_gain = 1.0;
			self.peak_prev = 0.0;
			return;
		}
		// limiter with one block lookahead: the output is the previous block, its gain ramps from the
		// gain chosen for it (g0) to one that also suits the next block (g1); both are below what the
		// delayed block needs, so the ramp never overshoots. Instant attack, ~0.5 s recovery.
		let need = fmax(peak, self.peak_prev);
		let gl = if need > LIMIT { LIMIT / need } else { 1.0 };
		let g0 = self.lim_gain;
		let g1 = fmin(gl, g0 + 0.0015);
		let dg = (g1 - g0) * (1.0 / BLOCK as f32);
		let mut g = g0;
		for ((o, dl), m) in output.iter_mut().zip(self.delay.iter_mut()).zip(&self.mix) {
			g += dg;
			*o = clampr(*dl * g, -CLIP, CLIP);
			*dl = *m;
		}
		self.lim_gain = g1;
		self.peak_prev = peak;
	}

	fn active_voices(&self) -> i32 {
		let nv = self.nvoices;
		self.vs[..nv].iter().map(|s| s.active).sum()
	}
	fn voices(&self) -> usize {
		self.nvoices
	}
	fn preset(&self) -> i32 {
		self.preset
	}
	fn set_preset(&mut self, index: i32) {
		let i = if index < 0 || index >= NUM_PRESETS as i32 { 0 } else { index as usize };
		self.prm = FACTORY[i];
		self.params_loaded(i as i32);
	}
	fn param(&self, i: usize) -> f32 {
		self.prm.get(i).copied().unwrap_or(0.0)
	}
	fn param_mut(&mut self, i: usize) -> &mut f32 {
		&mut self.prm[i]
	}
	fn changed(&mut self, _i: usize) {
		let was = self.pr;
		self.params_changed();
		if self.pr != was {
			// another instrument: the sounding voices fade out (their partials would jump)
			self.fade_all();
		}
	}
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.prm.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Modal, "modal");
awva_component::nsc_component!(Modal, awva_modal_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Modal, awva_modal_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Modal, awva_modal_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Modal, awva_modal_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_modal_embedded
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

	/// the factory presets read at compile time are the files as the preset reader reads them
	#[test]
	fn factory_presets_are_the_files() {
		for (i, json) in presets::FILES.iter().enumerate() {
			let mut p = awva_component::preset::Preset::new();
			assert_eq!(awva_component::preset::read(json.as_bytes(), &mut p), awva_component::preset::Error::None);
			assert!(p.title.is(presets::NAMES[i].to_bytes()));
			for (k, d) in PARAMS.iter().enumerate() {
				assert_eq!(p.param(d.name.to_bytes()).map(f32::to_bits), Some(FACTORY[i][k].to_bits()), "preset {i}, {:?}", d.name);
			}
		}
	}

	/// the gyro's depth follows in the same time at every rate (the per-block steps given at 48 kHz:
	/// step48)
	#[test]
	fn the_gyro_follows_in_the_same_time_at_every_rate() {
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract)
			let mut e: std::boxed::Box<Modal> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), core::ptr::null_mut(), rate, 1);
			let mut g = INSTRUMENT_AT_REST;
			g.motion.spin = [0.5, 0.0, 0.0]; // (a depth of 0.75)
			let mut out = [0.0f32; BLOCK];
			for _ in 0..6 {
				e.process(&[NOTE_AT_REST], &g, &mut out);
			}
			-6.0 * BLOCK as f32 / rate as f32 / (1.0 - e.gyro / 0.75).ln()
		};
		let t48 = tau(48000);
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// a voice at 48 kHz
	fn modal() -> std::boxed::Box<Modal> {
		// SAFETY: plain data, zeroed is a value (the Engine contract)
		let mut e: std::boxed::Box<Modal> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), core::ptr::null_mut(), 48000, 1);
		e
	}

	/// a key struck at block 0 and held (pressure 0.6)
	fn key(b: usize) -> NoteControls {
		NoteControls {
			pitch: 60.0,
			pressure: 0.6,
			pressure_rate: if b == 0 { 0.8 } else { 0.0 },
			velocity: 0.7,
			gate: 1,
			starts: 1,
			..NOTE_AT_REST
		}
	}

	/// the voice's modes ring (none faded out and cleared for a new note)
	fn rings(s: &VoiceState) -> bool {
		s.nact > 0 && s.re.iter().chain(&s.im).any(|&x| x != 0.0)
	}

	/// a fast bend (3 semitones a block, an octave) of a held note is the same note: its modes ring
	/// on, never faded out for a new note
	#[test]
	fn a_fast_bend_is_one_note() {
		let mut e = modal();
		let mut out = [0.0f32; BLOCK];
		for b in 0..40 {
			let mut c = key(b);
			c.pitch += 3.0 * (b as f32 - 19.0).clamp(0.0, 4.0);
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			assert!(rings(&e.vs[0]), "block {b}, pitch {}", c.pitch);
		}
	}

	/// a new note (the count moved on) on a voice still ringing, at the same pitch or within a
	/// semitone, fades the old note out (its block) and starts afresh
	#[test]
	fn a_new_note_near_the_old_fades_it_out() {
		for step in [0.0f32, 0.5] {
			let (mut new, mut same) = (modal(), modal());
			let mut out = [0.0f32; BLOCK];
			for b in 0..25 {
				// held, let go at block 20 (ringing), pressed again at block 24, a little higher
				let mut c = key(b);
				if (20..24).contains(&b) {
					(c.pressure, c.pressure_rate, c.gate) = (0.0, if b == 20 { -0.5 } else { 0.0 }, 0);
				} else if b == 24 {
					assert!(rings(&new.vs[0]), "the voice still rings");
					(c.pitch, c.pressure_rate) = (60.0 + step, 0.8);
				}
				let mut d = c;
				d.starts += (b >= 24) as u32;
				new.process(&[d], &INSTRUMENT_AT_REST, &mut out);
				same.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			}
			assert!(!rings(&new.vs[0]), "+{step}: faded out and cleared for the new note");
			assert!(rings(&same.vs[0]), "+{step}: the same note struck again rings on");
		}
	}
}
