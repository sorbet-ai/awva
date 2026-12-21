// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! va: expressive virtual analog voice.
//!
//! Per voice:
//!   oscillators: A = band-limited saw + pulse (PWM) + square sub one octave down (all from one phase)
//!                B = saw hard-synced to A (ratio swept by timbre above 0, pressure and strike), or in
//!                    some presets a free running saw detuned downwards (three-saw ensemble)
//!                C = free running saw, detuned a few cents (chorus; widened by gyro rotation)
//!                every discontinuity (saw wraps, pulse edges, sub flips, sync resets) gets a polyBLEP
//!                correction; the output is delayed by one sample so sync resets are corrected exactly
//!   filter:      4-pole zero-delay-feedback (TPT) ladder; the feedback is solved linearly and then
//!                soft clipped, so loud notes squash the resonance like an analog ladder. Every stage
//!                is a passive one-pole and the feedback is bounded: stable for any control values.
//!   output:      post-filter soft saturation (driven harder with pressure and strikes, little
//!                aliasing because it acts on the low-passed signal), then the VCA level
//!   modulation:  slow random pitch and cutoff drift per voice, vibrato from shaking
//!   life:        (a dial) micro-randomness, never a vibrato: every note a little different (start
//!                pitch offset that settles, cutoff, accent), a tiny broadband pitch, level and
//!                cutoff flicker, each voice its own
//!   envelope:    level follows pressure (smoothed, no stepping); a strike adds an accent transient
//!                (louder, brighter, more sync sweep) that decays in ~0.16 s; after release the level
//!                and the cutoff decay together (pedal sets the tail length, a fast release shortens it)
//! Master: DC blocker and a gentle soft clip (output can never exceed 4.2).
//!
//! The sound design values are the live parameters (p, smoothed into ps); the presets set them all.
//!
//! Cost: about 80 FP operations per voice-sample at audio rate (oscillators ~15, ladder + saturation
//! ~50), plus control-rate coefficients every 8 samples and block-rate pitch. No libm, no per-sample
//! divisions. Silent voices are skipped.
#![no_std]
// (the constants as the model was tuned: 3.14159265 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, RateTolerance};
use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoiseStep, NoteControls, ParamDesc, ParamKind, ParamText,
	SvfCoef, input,
	math::{self, fmax, fmin},
	max_hz, r48, step48, svf_from_g, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, Heroes, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 16;
/// control rate divider (6.1 kHz)
const CTRL: usize = 8;
const NCTRL: usize = BLOCK / CTRL;
/// interpolated control values: G, N, drive, gain
const NCV: usize = 4;
const _: () = assert!(BLOCK.is_multiple_of(CTRL), "CTRL must divide BLOCK");

/// the factory presets (presets/va: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

// --- the sound design parameters, in their table's order. Notation: y = smoothed timbre (+ y_off),
// yn = max(-y, 0) (timbre below 0), yp = max(y, 0) (timbre above 0); b = brightness 0..1.1 from the
// level; acc = strike accent 0..0.7; semitone units for pitch and cutoff.
// level
/// output level
const GAIN: usize = 0;
/// pressure -> level target: pres * (pc_a + pc_b * pres)
const PC_A: usize = 1;
const PC_B: usize = 2;
/// pressure smoothing (critically damped 2-pole): lower = softer attack
const LV_HZ: usize = 3;
/// fastest level decay while held (s): a quick lift leaves a tail
const HELD_TC: usize = 4;
/// release time constant (s): rel_min + rel_ped * pedal^2
const REL_MIN: usize = 5;
const REL_PED: usize = 6;
/// a fast release divides the release time by (1 + rel_vneg * |pressure_rate|)
const REL_VNEG: usize = 7;
// strike accent
/// added to the level target
const ACC_AMP: usize = 8;
/// decay time constant (s): acc_t0 * 2^((132 - note) * acc_key)
const ACC_T0: usize = 9;
const ACC_KEY: usize = 10;
/// cutoff boost (semitones)
const ACC_CUT: usize = 11;
/// extra saturation drive
const ACC_DRIVE: usize = 12;
/// extra sync sweep (semitones, scaled by yp)
const ACC_SYNC: usize = 13;
/// pitch offset at the strike (semitones, decays with the accent)
const ACC_PITCH: usize = 14;
// filter
/// closed cutoff (as a note number): cut_key * note + cut_base
const CUT_BASE: usize = 15;
const CUT_KEY: usize = 16;
/// cutoff opening by brightness b (semitones)
const CUT_ENV: usize = 17;
/// cutoff lowered by timbre below 0, raised above 0
const CUT_YN: usize = 18;
const CUT_YP: usize = 19;
/// resonance k = 4 * (res_base + res_yn * yn - res_yp * yp)
const RES_BASE: usize = 20;
const RES_YN: usize = 21;
const RES_YP: usize = 22;
/// ladder input gain 1 + bass_comp * k (resonance loudness compensation)
const BASS_COMP: usize = 23;
/// post-filter drive dr_base + dr_env * b (+ acc_drive * acc)
const DR_BASE: usize = 24;
const DR_ENV: usize = 25;
// oscillator mix
/// saw A: saw * (1 - saw_yn * yn) * (1 - saw_yp * yp)
const SAW: usize = 26;
const SAW_YN: usize = 27;
const SAW_YP: usize = 28;
/// detuned saw C: c_lvl * (1 - c_yn * yn) * (1 - c_yp * yp)
const C_LVL: usize = 29;
const C_YN: usize = 30;
const C_YP: usize = 31;
/// C detune (semitones)
const C_DET: usize = 32;
/// pulse A: pul0 + pul_yn * yn
const PUL0: usize = 33;
const PUL_YN: usize = 34;
/// pulse width 0.5 +- pwm_depth, LFO rate
const PWM_DEPTH: usize = 35;
const PWM_HZ: usize = 36;
/// sub: sub * (sub0 + sub_yn * yn) * (1 - sub_yp * yp)
const SUB: usize = 37;
const SUB0: usize = 38;
const SUB_YN: usize = 39;
const SUB_YP: usize = 40;
/// 1: B hard-synced to A; 0: B free running, detuned by -b_det
const B_SYNC: usize = 41;
/// B level: b_lvl0 + b_yp * yp
const B_LVL0: usize = 42;
const B_YP: usize = 43;
/// B detune when free running (semitones, downwards)
const B_DET: usize = 44;
/// sync ratio (semitones): yp * (sync0 + sync_yp * yp + sync_env * b + acc_sync * acc)
const SYNC0: usize = 45;
const SYNC_YP: usize = 46;
const SYNC_ENV: usize = 47;
/// home position on the timbre morph (added to the timbre, clamped to +-1)
const Y_OFF: usize = 48;
// modulation
/// pitch drift of A (semitones per unit drift)
const DRIFT_A: usize = 49;
/// C's drift
const C_DRIFT: usize = 50;
/// cutoff drift depth (semitones per unit drift)
const CUT_DRIFT: usize = 51;
/// extra detune of C from rotation
const GYRO_DET: usize = 52;
/// vibrato from shaking (semitones at full shake)
const VIB_DEPTH: usize = 53;
const VIB_HZ: usize = 54;
/// micro-randomness (0 = none)
const LIFE: usize = 55;
const NPARAMS: usize = 56;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
/// Live parameters: every sound design value, with ranges that are safe at both ends. Writes go to
/// p; the DSP follows through the smoothed copy ps, so edits never step or click.
const DESCS: [ParamDesc; NPARAMS] = [
	// level: pressure to loudness
	d(c"gain", c"level", 0.5, 5.0, param_text::GAIN),
	d(c"pres_lin", c"level", 0.0, 1.0, param_text::PRES_LIN), // level = pres*(pres_lin + pres_sq*pres)
	d(c"pres_sq", c"level", 0.0, 1.5, param_text::PRES_SQ),
	d(c"pres_hz", c"level", 1.0, 200.0, param_text::PRES_HZ), // pressure smoothing: low = slow swell
	d(c"hold_decay", c"level", 0.005, 1.0, param_text::HOLD_DECAY), // fastest fall while held (s)
	// release
	d(c"release", c"release", 0.02, 4.0, param_text::RELEASE), // tail time constant (s)
	d(c"rel_pedal", c"release", 0.0, 6.0, param_text::REL_PEDAL), // + rel_pedal * pedal^2
	d(c"rel_speed", c"release", 0.0, 8.0, param_text::REL_SPEED), // fast lift shortens the tail
	// accent (strike)
	d(c"acc_level", c"accent", 0.0, 2.5, param_text::ACC_LEVEL),
	d(c"acc_decay", c"accent", 0.005, 0.4, param_text::ACC_DECAY), // s at the top note
	d(c"acc_key", c"accent", 0.0, 0.06, param_text::ACC_KEY),      // longer decay low: 2^((132-note)*acc_key)
	d(c"acc_cutoff", c"accent", 0.0, 48.0, param_text::ACC_CUTOFF), // semitones
	d(c"acc_drive", c"accent", 0.0, 2.0, param_text::ACC_DRIVE),
	d(c"acc_sync", c"accent", 0.0, 24.0, param_text::ACC_SYNC), // semitones (with timbre above 0)
	d(c"acc_pitch", c"accent", -1.0, 1.0, param_text::ACC_PITCH), // semitones, decays with the accent
	// filter
	d(c"cut_base", c"filter", -20.0, 80.0, param_text::CUT_BASE), // closed cutoff, note number
	d(c"cut_key", c"filter", 0.0, 1.2, param_text::CUT_KEY),      // keytracking
	d(c"cut_env", c"filter", 0.0, 80.0, param_text::CUT_ENV),     // opening by pressure (semitones)
	d(c"cut_back", c"filter", -24.0, 24.0, param_text::CUT_BACK), // lowered by timbre below 0
	d(c"cut_fwd", c"filter", -24.0, 24.0, param_text::CUT_FWD),   // raised by timbre above 0
	d(c"res", c"filter", 0.0, 0.98, param_text::RES),             // 0.98 ~ self-oscillation
	d(c"res_back", c"filter", -0.5, 0.98, param_text::RES_BACK),
	d(c"res_fwd", c"filter", -0.5, 0.98, param_text::RES_FWD), // subtracted with timbre above 0
	d(c"bass_comp", c"filter", 0.0, 1.0, param_text::BASS_COMP),
	d(c"drive", c"filter", 0.1, 3.0, param_text::DRIVE),
	d(c"drive_env", c"filter", 0.0, 3.0, param_text::DRIVE_ENV),
	// oscillators (back/fwd: how much timbre below/above 0 reduces or adds)
	d(c"saw", c"osc", 0.0, 1.0, param_text::SAW),
	d(c"saw_back", c"osc", 0.0, 1.0, param_text::SAW_BACK),
	d(c"saw_fwd", c"osc", 0.0, 1.0, param_text::SAW_FWD),
	d(c"saw2", c"osc", 0.0, 1.0, param_text::SAW2),
	d(c"saw2_back", c"osc", 0.0, 1.0, param_text::SAW2_BACK),
	d(c"saw2_fwd", c"osc", 0.0, 1.0, param_text::SAW2_FWD),
	d(c"saw2_detune", c"osc", -0.5, 0.5, param_text::SAW2_DETUNE), // semitones
	d(c"pulse", c"osc", 0.0, 1.0, param_text::PULSE),
	d(c"pulse_back", c"osc", 0.0, 1.0, param_text::PULSE_BACK),
	d(c"pwm", c"osc", 0.0, 0.4, param_text::PWM),
	d(c"pwm_hz", c"osc", 0.05, 8.0, param_text::PWM_HZ),
	d(c"sub", c"osc", 0.0, 1.0, param_text::SUB),
	d(c"sub_base", c"osc", 0.0, 1.0, param_text::SUB_BASE),
	d(c"sub_back", c"osc", 0.0, 1.0, param_text::SUB_BACK),
	d(c"sub_fwd", c"osc", 0.0, 1.0, param_text::SUB_FWD),
	ParamDesc { kind: ParamKind::Toggle, ..d(c"b_sync", c"osc", 0.0, 1.0, param_text::B_SYNC) }, // B synced to A, or free detuned saw
	d(c"b_level", c"osc", 0.0, 1.0, param_text::B_LEVEL),
	d(c"b_fwd", c"osc", 0.0, 1.0, param_text::B_FWD),
	d(c"b_detune", c"osc", -0.5, 0.5, param_text::B_DETUNE), // semitones down (free mode)
	d(c"sync", c"osc", 0.0, 24.0, param_text::SYNC),         // sync ratio, semitones (x timbre above 0)
	d(c"sync_fwd", c"osc", 0.0, 24.0, param_text::SYNC_FWD),
	d(c"sync_env", c"osc", 0.0, 24.0, param_text::SYNC_ENV), // sync sweep by pressure
	d(c"tilt_home", c"osc", -1.0, 1.0, param_text::TILT_HOME), // rest position on the timbre morph
	// modulation
	d(c"drift", c"mod", 0.0, 0.3, param_text::DRIFT), // semitones
	d(c"saw2_drift", c"mod", 0.0, 0.3, param_text::SAW2_DRIFT),
	d(c"cut_drift", c"mod", 0.0, 2.0, param_text::CUT_DRIFT),
	d(c"gyro_chorus", c"mod", 0.0, 1.0, param_text::GYRO_CHORUS), // detune from rotation
	d(c"vibrato", c"mod", 0.0, 1.5, param_text::VIBRATO),         // shake vibrato, semitones
	d(c"vib_hz", c"mod", 1.0, 9.0, param_text::VIB_HZ),
	d(c"life", c"mod", 0.0, 1.0, param_text::LIFE), // micro-randomness
];
/// every factory preset's values, read from its file at compile time
static FACTORY: [[f32; NPARAMS]; NUM_PRESETS] = FACTORY_VALUES;
const FACTORY_VALUES: [[f32; NPARAMS]; NUM_PRESETS] =
	awva_component::factory::factories::<NPARAMS, NUM_PRESETS>(&presets::FILES, &presets::NAMES, &DESCS);
const PARAMS: [ParamDesc; NPARAMS] = awva_component::factory::with_defaults(DESCS, &FACTORY_VALUES[DEFAULT_PRESET]);
const fn heroes(h: [&'static CStr; 8]) -> Heroes {
	[Some(h[0]), Some(h[1]), Some(h[2]), Some(h[3]), Some(h[4]), Some(h[5]), Some(h[6]), Some(h[7])]
}
/// the presets whose character lives elsewhere have heroes of their own
const PRESET_HEROES: [(&CStr, Heroes); 3] = [
	(c"pad", heroes([c"cut_base", c"cut_env", c"release", c"saw2_detune", c"drift", c"res", c"sub", c"vibrato"])),
	(c"bass", heroes([c"cut_base", c"res", c"cut_env", c"drive", c"sub", c"acc_level", c"acc_cutoff", c"release"])),
	(c"acid", heroes([c"cut_base", c"res", c"cut_env", c"drive", c"acc_cutoff", c"acc_level", c"acc_decay", c"release"])),
];
const fn same(a: &CStr, b: &CStr) -> bool {
	let (a, b) = (a.to_bytes(), b.to_bytes());
	if a.len() != b.len() {
		return false;
	}
	let mut i = 0;
	while i < a.len() {
		if a[i] != b[i] {
			return false;
		}
		i += 1;
	}
	true
}
const PRESETS: [PresetInfo; NUM_PRESETS] = {
	let mut r = [PresetInfo { name: c"", heroes: None }; NUM_PRESETS];
	let mut i = 0;
	while i < NUM_PRESETS {
		r[i].name = presets::NAMES[i];
		let mut k = 0;
		while k < PRESET_HEROES.len() {
			if same(PRESET_HEROES[k].0, presets::NAMES[i]) {
				r[i].heroes = Some(PRESET_HEROES[k].1);
			}
			k += 1;
		}
		i += 1;
	}
	r
};

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	/// oscillator phases, 32 bit fixed point (wrap = one period)
	ph_a: u32,
	ph_b: u32,
	ph_c: u32,
	/// increments at the end of the previous block
	inc_a: u32,
	inc_b: u32,
	inc_c: u32,
	/// sub oscillator sign (+1/-1)
	sub: f32,
	/// oscillator output delayed by one sample (BLEP pre-corrections)
	prev: f32,
	/// ladder stage states
	s1: f32,
	s2: f32,
	s3: f32,
	s4: f32,
	/// pressure/level smoother (control rate SVF)
	lv1: f32,
	lv2: f32,
	/// level after the release logic
	amp: f32,
	/// strike accent envelope
	acc: f32,
	/// timbre smoother (block rate SVF)
	ty1: f32,
	ty2: f32,
	/// last control point of the previous block
	ctrl_prev: [f32; NCV],
	/// drift noise (two one-poles each): pitch A, pitch C, cutoff
	dr1: [f32; 3],
	dr2: [f32; 3],
	rng: u32,
	/// LFO phases [0, 1)
	vib_ph: f32,
	pwm_ph: f32,
	/// the host's count of notes started on the voice, as of the last block (NoteControls::starts)
	starts: u32,
	/// release speed latch (largest negative pressure_rate while releasing)
	vneg: f32,
	// life: per note (start pitch offset, decaying; cutoff offset; accent, accent decay factors)
	// and flicker noises (pitch fast / slow, level, cutoff)
	lpo: f32,
	lco: f32,
	lac: f32,
	lat: f32,
	lnf: f32,
	lns: f32,
	llv: f32,
	lcf: f32,
	lrng: u32,
	active: i32,
}

const VOICE_ZERO: VoiceState = VoiceState {
	ph_a: 0,
	ph_b: 0,
	ph_c: 0,
	inc_a: 0,
	inc_b: 0,
	inc_c: 0,
	sub: 0.0,
	prev: 0.0,
	s1: 0.0,
	s2: 0.0,
	s3: 0.0,
	s4: 0.0,
	lv1: 0.0,
	lv2: 0.0,
	amp: 0.0,
	acc: 0.0,
	ty1: 0.0,
	ty2: 0.0,
	ctrl_prev: [0.0; NCV],
	dr1: [0.0; 3],
	dr2: [0.0; 3],
	rng: 0,
	vib_ph: 0.0,
	pwm_ph: 0.0,
	starts: 0,
	vneg: 0.0,
	lpo: 0.0,
	lco: 0.0,
	lac: 0.0,
	lat: 0.0,
	lnf: 0.0,
	lns: 0.0,
	llv: 0.0,
	lcf: 0.0,
	lrng: 0,
	active: 0,
};

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Va {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// parameters as set (presets, live edits)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP (de-zippers live edits, ~13 ms)
	ps: [f32; NPARAMS],
	pi_sr: f32,
	ph_scale: f32,
	ctrl_dt: f32,
	block_dt: f32,
	sr: f32,
	st: Steps,
	vib_inc: f32,
	pwm_inc: f32,
	lv_c: SvfCoef,
	ty_c: SvfCoef,
	/// global motion envelopes
	shake_pk: f32,
	shake: f32,
	gyro: f32,
	/// master DC blocker
	dc: f32,
	dc_c: f32,
	vs: [VoiceState; MAX_VOICES],
	osc: [f32; BLOCK],
	vout: [f32; BLOCK],
	mix: [f32; BLOCK],
	ctrl: [[f32; NCV]; NCTRL],
}

/// soft clipper: x - 4/27 x^3 on |x| <= 1.5, +-1 beyond (C1 continuous, slope 1 at 0)
#[inline(always)]
fn sat(x: f32) -> f32 {
	let x = fmin(fmax(x, -1.5), 1.5);
	x * (1.0 - 0.148148148 * x * x)
}

#[inline(always)]
fn note_freq(note: f32) -> f32 {
	8.1757989 * math::fastpow2(fmax(note, 0.0) * (1.0 / 12.0))
}

/// parabolic sine of a phase in [0, 1)
#[inline(always)]
fn psin(ph: f32) -> f32 {
	let q = ph - 0.5;
	-8.0 * q * (1.0 - 2.0 * q.abs())
}

fn reset_voice(s: &mut VoiceState) {
	s.prev = 0.0;
	s.s1 = 0.0;
	s.s2 = 0.0;
	s.s3 = 0.0;
	s.s4 = 0.0;
	s.lv1 = 0.0;
	s.lv2 = 0.0;
	s.amp = 0.0;
	s.acc = 0.0;
	s.ty1 = 0.0;
	s.ty2 = 0.0;
	s.ctrl_prev = [0.0; NCV];
	s.dr1 = [0.0; 3];
	s.dr2 = [0.0; 3];
	s.vneg = 0.0;
	s.sub = 1.0;
}

#[inline(always)]
fn lcg(r: u32) -> u32 {
	r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}
#[inline(always)]
fn unit(r: u32) -> f32 {
	r as i32 as f32 * 4.656613e-10
}

/// the smoothers' steps given at 48 kHz, per block, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the parameters' glide (~13 ms)
	glide: f32,
	/// the motion envelopes
	shake: f32,
	gyro: f32,
	/// the analog drift's noise (~0.5 Hz)
	drift: NoiseStep,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps { glide: step48(0.05, r48), shake: step48(0.03, r48), gyro: step48(0.01, r48), drift: NoiseStep::at(0.002, 1.0, r48) }
	}
}

/// what a voice's block reads of the engine
struct Ctx<'a> {
	p: &'a [f32; NPARAMS],
	ty_c: SvfCoef,
	lv_c: SvfCoef,
	block_dt: f32,
	ctrl_dt: f32,
	st: Steps,
	vib_inc: f32,
	pwm_inc: f32,
	shake: f32,
	gyro: f32,
	sr: f32,
	ph_scale: f32,
	pi_sr: f32,
	sustain: f32,
}

/// the engine's block buffers a voice writes
struct Bufs<'a> {
	osc: &'a mut [f32; BLOCK],
	vout: &'a mut [f32; BLOCK],
	mix: &'a mut [f32; BLOCK],
	ctrl: &'a mut [[f32; NCV]; NCTRL],
}

fn process_voice(s: &mut VoiceState, c: &NoteControls, e: &Ctx, b: &mut Bufs) {
	let pp = e.p;
	let pres = fmin(fmax(c.pressure, 0.0), 1.5);
	// (a released note's rate is never positive: NoteControls; negative values set the release speed)
	let pressure_rate = fmin(fmax(c.pressure_rate, -1.0), 1.0);
	let vp1 = fmax(pressure_rate - 0.02, 0.0);
	let mut vplev = vp1 / (0.4 + vp1);
	let note = fmin(fmax(c.pitch, 0.0), 132.0);
	let held = pres > 0.0;
	let mut start = false;
	if s.active == 0 {
		if !held && vplev <= 0.0 {
			s.starts = c.starts; // (a silent voice takes the host's count: no new note)
			return;
		}
		s.active = 1;
		start = true;
	}

	// ---- block rate -------------------------------------------------------------------------
	// a new note (the host's count moved on: NoteControls::starts), also at the same pitch or on a
	// voice still sounding; a pitch moving with the same count is the note bent or slid, however far
	let new_note = c.starts != s.starts;
	s.starts = c.starts;
	let by = fmin(fmax(c.timbre, -1.0), 1.0);
	if new_note {
		s.ty1 = 0.0;
		s.ty2 = by;
		s.vneg = 0.0;
	}
	let (_, y) = svf_tick(by, &mut s.ty1, &mut s.ty2, &e.ty_c);
	let y = fmin(fmax(y + pp[Y_OFF], -1.0), 1.0);

	// life (micro-randomness, never a vibrato): every note draws its own small offsets (start pitch
	// +-3 cents x life, settling in ~0.1 s; cutoff +-1 semitone; accent +-20%, its decay +-20%);
	// one-pole noise flicker of unit spread: pitch (~10 ms and ~300 ms, ~2 cents rms at life 1),
	// level (~120 ms, ~0.4 dB), cutoff (~80 ms, ~0.3 semitone). Off (life 0): as without it.
	let life = fmin(fmax(pp[LIFE], 0.0), 1.0);
	let life_on = life > 0.0;
	let (mut l_cents, mut l_cut, mut l_lv, mut l_at) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
	if life_on {
		let mut r = s.lrng;
		let mut rnd = || {
			r = lcg(r);
			unit(r)
		};
		if new_note || start {
			s.lpo = 3.0 * rnd();
			s.lco = 1.0 * rnd();
			s.lac = 1.0 + 0.2 * rnd();
			s.lat = 1.0 + 0.2 * rnd();
		}
		let dt = e.block_dt;
		s.lpo *= 1.0 - dt * 10.0;
		let mut flick = |x: &mut f32, tau: f32| {
			let a = fmin(dt / tau, 1.0);
			*x = fmin(fmax(*x + a * (1.732 * math::sqrt(2.0 / a) * rnd() - *x), -3.0), 3.0);
		};
		flick(&mut s.lnf, 0.01);
		flick(&mut s.lns, 0.3);
		flick(&mut s.llv, 0.12);
		flick(&mut s.lcf, 0.08);
		s.lrng = r;
		l_cents = life * (s.lpo + 1.6 * s.lnf + 1.2 * s.lns);
		l_cut = life * (s.lco + 0.3 * s.lcf);
		l_lv = 1.0 + 0.05 * life * s.llv;
		l_at = 1.0 + life * (s.lat - 1.0);
		vplev *= 1.0 + life * (s.lac - 1.0);
	}
	let (yn, yp) = (fmax(-y, 0.0), fmax(y, 0.0));

	// analog drift: 2x one-pole lowpassed noise (~0.5 Hz), about unit standard deviation
	let mut drift = [0.0f32; 3];
	for (k, dk) in drift.iter_mut().enumerate() {
		s.rng = lcg(s.rng);
		let wn = unit(s.rng);
		e.st.drift.tick(&mut s.dr1[k], wn);
		s.dr2[k] += e.st.drift.k * (s.dr1[k] - s.dr2[k]);
		*dk = fmin(fmax(75.0 * s.dr2[k], -2.5), 2.5);
	}

	// LFOs: shake vibrato, PWM
	s.vib_ph += e.vib_inc;
	if s.vib_ph >= 1.0 {
		s.vib_ph -= 1.0;
	}
	s.pwm_ph += e.pwm_inc;
	if s.pwm_ph >= 1.0 {
		s.pwm_ph -= 1.0;
	}
	let vib = pp[VIB_DEPTH] * e.shake * psin(s.vib_ph);

	// brightness of the previous block (for the sync sweep, which is pitch: set per block)
	let bl0 = fmin(s.amp, 1.5);
	let b0 = bl0 * (1.5 - 0.5 * bl0);

	// pitches
	let mut n_a = note + pp[DRIFT_A] * drift[0] + vib + pp[ACC_PITCH] * s.acc;
	if life_on {
		n_a += 0.01 * l_cents;
	}
	let n_c = n_a + pp[C_DET] + pp[C_DRIFT] * drift[1] + pp[GYRO_DET] * e.gyro;
	let bsync = pp[B_SYNC] > 0.5;
	let (fmax_a, fmax_b) = (0.45 * e.sr, 0.35 * e.sr);
	let f_a = fmin(note_freq(n_a), fmax_a);
	let f_b = if bsync {
		let sync_st = yp * (pp[SYNC0] + pp[SYNC_YP] * yp + pp[SYNC_ENV] * b0 + pp[ACC_SYNC] * s.acc);
		fmin(f_a * math::fastpow2(sync_st * (1.0 / 12.0)), fmax_b)
	} else {
		fmin(note_freq(n_a - pp[B_DET] - pp[C_DRIFT] * drift[1] - pp[GYRO_DET] * e.gyro), fmax_a)
	};
	let f_c = fmin(note_freq(n_c), fmax_a);
	let i_a1 = (f_a * e.ph_scale) as u32 | 1;
	let i_b1 = (f_b * e.ph_scale) as u32 | 1;
	let i_c1 = (f_c * e.ph_scale) as u32 | 1;
	if new_note || s.inc_a == 0 {
		s.inc_a = i_a1;
		s.inc_b = i_b1;
		s.inc_c = i_c1;
	}
	let d_a = (i_a1.wrapping_sub(s.inc_a) as i32) / BLOCK as i32;
	let d_b = (i_b1.wrapping_sub(s.inc_b) as i32) / BLOCK as i32;
	let d_c = (i_c1.wrapping_sub(s.inc_c) as i32) / BLOCK as i32;
	let (inv_a, inv_b, inv_c) = (1.0 / i_a1 as f32, 1.0 / i_b1 as f32, 1.0 / i_c1 as f32);

	// oscillator mix (the timbre morph): in classic, below 0 = hollow PWM square + sub, centre =
	// two detuned saws + sub, above 0 = sync lead
	let l_saw = pp[SAW] * (1.0 - pp[SAW_YN] * yn) * (1.0 - pp[SAW_YP] * yp);
	let l_c = pp[C_LVL] * (1.0 - pp[C_YN] * yn) * (1.0 - pp[C_YP] * yp);
	let l_pul = pp[PUL0] + pp[PUL_YN] * yn;
	let l_sub = pp[SUB] * (pp[SUB0] + pp[SUB_YN] * yn) * (1.0 - pp[SUB_YP] * yp);
	let l_b = pp[B_LVL0] + pp[B_YP] * yp;
	let pwf = 0.5 + pp[PWM_DEPTH] * psin(s.pwm_ph);
	let pw = (pwf * 4294967296.0) as u32;
	const M32: f32 = 2.3283064e-10; // 2^-32
	let (c_a, c_b, c_c) = (2.0 * l_saw * M32, 2.0 * l_b * M32, 2.0 * l_c * M32);
	let k0 = -(l_saw + l_b + l_c) - l_pul * (2.0 * pwf - 1.0); // zero-mean pulse
	let h_a = -2.0 * l_saw + 2.0 * l_pul; // saw wrap + pulse rising edge
	let (h_b, h_c, h_p) = (-2.0 * l_b, -2.0 * l_c, -2.0 * l_pul);

	// filter resonance and input gain (partial bass compensation)
	let kres = fmin(fmax(4.0 * (pp[RES_BASE] + pp[RES_YN] * yn - pp[RES_YP] * yp), 0.0), 3.95);
	let din = 1.0 + pp[BASS_COMP] * kres;

	// envelope rates
	if pressure_rate > 0.1 {
		s.vneg = 0.0;
	}
	if held && pressure_rate < 0.0 {
		s.vneg = fmax(s.vneg, -pressure_rate);
	}
	let ped = fmin(fmax(e.sustain, 0.0), 1.0);
	let rel_tc = (pp[REL_MIN] + pp[REL_PED] * ped * ped) / (1.0 + pp[REL_VNEG] * s.vneg);
	let fac = 1.0 - e.ctrl_dt / (if held { pp[HELD_TC] } else { rel_tc });
	let acc_tc = pp[ACC_T0] * math::fastpow2((132.0 - note) * pp[ACC_KEY]); // 0.16 s at note 60 (classic)
	let fac_acc = 1.0 - e.ctrl_dt / (if life_on { acc_tc * l_at } else { acc_tc });
	let pc = pres * (pp[PC_A] + pp[PC_B] * pres);
	let mut cut0 = pp[CUT_KEY] * note + pp[CUT_BASE] + pp[CUT_DRIFT] * drift[2] - pp[CUT_YN] * yn + pp[CUT_YP] * yp;
	if life_on {
		cut0 += l_cut;
	}

	// ---- control rate: level, accent, cutoff -> ladder coefficients ---------------------------
	{
		let (mut lv1, mut lv2, mut amp, mut acc) = (s.lv1, s.lv2, s.amp, s.acc);
		let lc = e.lv_c;
		let pi_sr = e.pi_sr;
		let f_max = fmin(16000.0, max_hz(e.sr)); // (the Pade below has its pole at sr / 2)
		let (acc_amp, cut_env, acc_cut) = (pp[ACC_AMP], pp[CUT_ENV], pp[ACC_CUT]);
		let (dr_base, dr_env, acc_drive) = (pp[DR_BASE], pp[DR_ENV], pp[ACC_DRIVE]);
		let gain = if life_on { pp[GAIN] * l_lv } else { pp[GAIN] };
		for cv in b.ctrl.iter_mut() {
			acc = fmax(acc * fac_acc, vplev);
			let (_, ls) = svf_tick(pc + acc_amp * acc, &mut lv1, &mut lv2, &lc);
			amp = fmax(fmax(ls, 0.0), amp * fac);
			let bl = fmin(amp, 1.5);
			let bb = bl * (1.5 - 0.5 * bl);
			let cut = fmin(cut0 + cut_env * bb + acc_cut * acc, 128.0); // (note_freq clamps at 0)
			let f = fmin(note_freq(cut), f_max);
			// G = g/(1+g), g = tan(x) as the [7/6] Pade of awva::svf_pade, one division
			let x = pi_sr * f;
			let x2 = x * x;
			let g_n = x * (135135.0 + x2 * (-17325.0 + x2 * (378.0 - x2)));
			let dd = 135135.0 + x2 * (-62370.0 + x2 * (3150.0 - 28.0 * x2));
			let gg = g_n / (dd + g_n);
			let g2 = gg * gg;
			let dr = dr_base + dr_env * bb + acc_drive * acc;
			cv[0] = gg;
			cv[1] = 1.0 / (1.0 + kres * g2 * g2);
			cv[2] = dr;
			cv[3] = gain * amp / (0.5 + 0.5 * dr);
		}
		s.lv1 = lv1;
		s.lv2 = lv2;
		s.amp = amp;
		s.acc = acc;
	}

	// ---- audio rate: oscillators ---------------------------------------------------------------
	{
		let (mut pa, mut pb, mut pq) = (s.ph_a, s.ph_b, s.ph_c);
		let (mut ia, mut ib, mut ic) = (s.inc_a, s.inc_b, s.inc_c);
		let (mut sub, mut prev) = (s.sub, s.prev);
		for o in b.osc.iter_mut() {
			ia = ia.wrapping_add(d_a as u32);
			ib = ib.wrapping_add(d_b as u32);
			ic = ic.wrapping_add(d_c as u32);
			pa = pa.wrapping_add(ia);
			let mut cur = k0 + (if pa < pw { l_pul } else { -l_pul });
			let mut b_reset = false;
			// polyBLEP for a jump h at time d (in samples) before the current sample:
			// previous sample += h/2 d^2, current sample -= h/2 (1-d)^2
			if pa < ia {
				// A wrapped: saw, pulse rise, sub flip (and B's sync reset) coincide
				let d = fmin(pa as f32 * inv_a, 1.0);
				sub = -sub;
				let mut h = h_a + 2.0 * l_sub * sub;
				if bsync {
					let bat = pb.wrapping_add(((1.0 - d) * ib as f32) as u32); // B's phase at the reset
					if bat < pb {
						// B wrapped by itself just before the reset
						let dw = fmin(d + bat as f32 * inv_b, 1.0);
						let ew = 1.0 - dw;
						prev += 0.5 * h_b * dw * dw;
						cur -= 0.5 * h_b * ew * ew;
					}
					h -= 2.0 * l_b * (bat as f32 * M32);
					pb = (d * ib as f32) as u32;
					b_reset = true;
				}
				let e1 = 1.0 - d;
				prev += 0.5 * h * d * d;
				cur -= 0.5 * h * e1 * e1;
			}
			if !b_reset {
				pb = pb.wrapping_add(ib);
				if pb < ib {
					let d = fmin(pb as f32 * inv_b, 1.0);
					let e1 = 1.0 - d;
					prev += 0.5 * h_b * d * d;
					cur -= 0.5 * h_b * e1 * e1;
				}
			}
			let pf = pa.wrapping_sub(pw);
			if pf < ia {
				// pulse falling edge
				let d = fmin(pf as f32 * inv_a, 1.0);
				let e1 = 1.0 - d;
				prev += 0.5 * h_p * d * d;
				cur -= 0.5 * h_p * e1 * e1;
			}
			pq = pq.wrapping_add(ic);
			if pq < ic {
				let d = fmin(pq as f32 * inv_c, 1.0);
				let e1 = 1.0 - d;
				prev += 0.5 * h_c * d * d;
				cur -= 0.5 * h_c * e1 * e1;
			}
			cur += sub * l_sub + c_a * pa as f32 + c_b * pb as f32 + c_c * pq as f32;
			*o = prev;
			prev = cur;
		}
		s.ph_a = pa;
		s.ph_b = pb;
		s.ph_c = pq;
		s.inc_a = i_a1;
		s.inc_b = i_b1;
		s.inc_c = i_c1;
		s.sub = sub;
		s.prev = prev;
	}

	// ---- audio rate: ladder, saturation, VCA ------------------------------------------------
	let mut sum = 0.0f32;
	{
		let (mut s1, mut s2, mut s3, mut s4) = (s.s1, s.s2, s.s3, s.s4);
		let [mut gg, mut nn, mut dr, mut gn] = s.ctrl_prev;
		let kr = kres;
		for ((cur, osc), out) in b.ctrl.iter().zip(b.osc.as_chunks::<CTRL>().0).zip(b.vout.as_chunks_mut::<CTRL>().0) {
			let r = 1.0 / CTRL as f32;
			let (d_g, d_n, d_d, d_gn) = ((cur[0] - gg) * r, (cur[1] - nn) * r, (cur[2] - dr) * r, (cur[3] - gn) * r);
			for (j, (&on, o)) in osc.iter().zip(out.iter_mut()).enumerate() {
				if j < CTRL - 1 {
					gg += d_g;
					nn += d_n;
					dr += d_d;
					gn += d_gn;
				} else {
					gg = cur[0];
					nn = cur[1];
					dr = cur[2];
					gn = cur[3];
				}
				let x = on * din;
				let hh = 1.0 - gg;
				let ss = (((gg * s1 + s2) * gg + s3) * gg + s4) * hh; // y4 = G^4 u + S
				let ul = (x - kr * ss) * nn; // linear ZDF solution
				let g2 = gg * gg;
				let u = x - kr * sat(g2 * g2 * ul + ss); // saturated feedback
				let mut vv = (u - s1) * gg;
				let y1 = vv + s1;
				s1 = y1 + vv;
				vv = (y1 - s2) * gg;
				let y2 = vv + s2;
				s2 = y2 + vv;
				vv = (y2 - s3) * gg;
				let y3 = vv + s3;
				s3 = y3 + vv;
				vv = (y3 - s4) * gg;
				let y4 = vv + s4;
				s4 = y4 + vv;
				let ov = sat(y4 * dr) * gn;
				*o = ov;
				sum += ov;
			}
		}
		s.s1 = s1;
		s.s2 = s2;
		s.s3 = s3;
		s.s4 = s4;
		s.ctrl_prev = [gg, nn, dr, gn];
	}

	// guard: non-finite or absurd state -> reset this voice and drop its block
	let st = s.s1.abs() + s.s2.abs() + s.s3.abs() + s.s4.abs() + s.prev.abs() + s.amp.abs() + s.lv1.abs() + s.lv2.abs();
	if !(sum.abs() < 1e4) || !(st < 1e3) {
		reset_voice(s);
		s.active = 0;
		return;
	}
	for (m, o) in b.mix.iter_mut().zip(b.vout.iter()) {
		*m += *o;
	}

	// go idle once released and faded out (about -100 dB); the state is kept
	if !held && vplev <= 0.0 && s.amp < 1e-5 && s.acc < 1e-5 {
		s.active = 0;
	}
}

impl Va {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.shake_pk = 0.0;
		self.shake = 0.0;
		self.gyro = 0.0;
		self.dc = 0.0;
		self.g = INSTRUMENT_AT_REST;
		for (v, s) in self.vs.iter_mut().enumerate() {
			*s = VOICE_ZERO;
			reset_voice(s);
			s.rng = 0x9E37_79B9u32.wrapping_mul(v as u32 + 1).wrapping_add(12345);
			s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
			s.lac = 1.0;
			s.lat = 1.0;
			// free running analog oscillators: different start phases per voice
			s.ph_a = s.rng.wrapping_mul(2_654_435_761);
			s.ph_b = s.ph_a;
			s.ph_c = s.rng.wrapping_mul(40503);
			s.vib_ph = 0.13 * v as f32;
			s.vib_ph -= s.vib_ph as i32 as f32;
			s.pwm_ph = 0.29 * v as f32;
			s.pwm_ph -= s.pwm_ph as i32 as f32;
			s.active = 0;
		}
		let nv = self.nvoices;
		for c in self.vc[..nv].iter_mut() {
			*c = NOTE_AT_REST;
		}
	}
	/// values derived from the parameters (rates are not smoothed: they cannot click)
	fn update_derived(&mut self) {
		self.vib_inc = self.p[VIB_HZ] * self.block_dt;
		self.pwm_inc = self.p[PWM_HZ] * self.block_dt;
		self.lv_c = svf_from_g(math::tan0(self.pi_sr * CTRL as f32 * self.p[LV_HZ]), 0.5); // critically damped
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.ps = self.p;
		self.update_derived();
	}
	fn process_global(&mut self) {
		// shaking -> vibrato depth: peak hold with ~0.4 s decay, then smoothed so the depth never jumps
		let sh = fmin(fmax(self.g.motion.accel_g - 1.1, 0.0), 1.0);
		self.shake_pk = fmax(sh, self.shake_pk * (1.0 - self.block_dt * 2.5));
		self.shake += self.st.shake * (self.shake_pk - self.shake);
		// gyro rotation -> chorus (detune) depth
		let sp = &self.g.motion.spin;
		let r = fmin(fmax(fmax(sp[0].abs(), sp[1].abs()), sp[2].abs()), 1.0);
		self.gyro += self.st.gyro * (r - self.gyro);
	}
}

const fn rt(rate: i32, cents: f32) -> RateTolerance {
	RateTolerance { rate, cents, may_not_sound: false, why: c"not diagnosed yet" }
}

// SAFETY: plain data (numbers, arrays and structs of them): zeroed memory is a value
unsafe impl Engine for Va {
	const INFO: EngineInfo = EngineInfo {
		name: c"va",
		title: Some(c"Virtual Analog"),
		short_name: c"va",
		summary: c"virtual analog: saw/pulse/sub oscillators, sync, ladder-style filter, envelopes (8 presets)",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::ACCEL | input::SPIN | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		// measured: "keys" (its decay longest low: acc_key) on the lowest note (0) at full pressure
		// (1.5) rings above 1e-4 for 21.5 s after the release, and above 1e-4 / 16 (sixteen such
		// voices at once) for 29.3 s
		tail_seconds: 30.0,
		cost: 75.0,
		led: 0x401400,
		mono: MonoFamily::Glide, // (a synth slides)
		heroes: heroes([c"cut_base", c"res", c"cut_env", c"drive", c"saw2_detune", c"sub", c"release", c"vibrato"]),
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// the rates whose pitch is further from 48 kHz than the default 3 cents, each a known fault with
	// its bound (a cent or two above every preset's worst, measured 2026-12-20)
	const CONFORMANCE: Conformance = Conformance {
		rate_tolerances: &[
			rt(192000, 8.0), // 6.6
		],
		..Conformance::DEFAULT
	};
	type Stream = ();
	type Bulk = ();

	fn init(&mut self, _stream: *mut (), _bulk: *mut (), sample_rate: i32, voices: usize) {
		let sr = sample_rate as f32;
		self.sr = sr;
		self.pi_sr = 3.14159265 / sr;
		self.ph_scale = 4294967296.0 / sr;
		self.ctrl_dt = CTRL as f32 / sr;
		self.block_dt = BLOCK as f32 / sr;
		self.st = Steps::at(r48(sr));
		self.ty_c = svf_from_g(math::tan0(self.pi_sr * BLOCK as f32 * 12.0), 0.5); // 12 Hz
		self.dc_c = 2.0 * 3.14159265 * 12.0 / sr; // 12 Hz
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
		// smooth the parameters towards the set values (live edits glide in ~13 ms instead of stepping;
		// without edits ps == p exactly)
		let k = self.st.glide;
		for (ps, &pt) in self.ps.iter_mut().zip(&self.p) {
			let d = pt - *ps;
			// (the snap is relative: a large value's last steps would be below its float resolution)
			*ps = if d.abs() <= 1e-5 * fmax(pt.abs(), 1.0) { pt } else { *ps + k * d };
		}
		self.process_global();
		self.mix = [0.0; BLOCK];
		let ctx = Ctx {
			p: &self.ps,
			ty_c: self.ty_c,
			lv_c: self.lv_c,
			block_dt: self.block_dt,
			ctrl_dt: self.ctrl_dt,
			st: self.st,
			vib_inc: self.vib_inc,
			pwm_inc: self.pwm_inc,
			shake: self.shake,
			gyro: self.gyro,
			sr: self.sr,
			ph_scale: self.ph_scale,
			pi_sr: self.pi_sr,
			sustain: self.g.sustain,
		};
		let mut bufs = Bufs { osc: &mut self.osc, vout: &mut self.vout, mix: &mut self.mix, ctrl: &mut self.ctrl };
		let nv = self.nvoices;
		for (s, c) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]) {
			process_voice(s, c, &ctx, &mut bufs);
		}
		// master: DC blocker, then a gentle soft clip with a ceiling of 4.2 (a host typically plays
		// x0.25 and hard clips at 1, so this keeps even stress playing out of hard clipping)
		let mut dc = self.dc;
		let dcc = self.dc_c;
		for (o, &x) in output.iter_mut().zip(&self.mix) {
			dc += dcc * (x - dc);
			*o = 4.2 * sat((x - dc) * (1.0 / 4.2));
		}
		self.dc = if dc.abs() < 1e3 { dc } else { 0.0 };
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
		self.p = FACTORY[i];
		self.params_loaded(i as i32);
	}
	fn param(&self, i: usize) -> f32 {
		self.p.get(i).copied().unwrap_or(0.0)
	}
	fn param_mut(&mut self, i: usize) -> &mut f32 {
		&mut self.p[i]
	}
	fn changed(&mut self, _i: usize) {
		self.update_derived();
	}
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Va, "va");
awva_component::nsc_component!(Va, awva_va_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Va, awva_va_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Va, awva_va_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Va, awva_va_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_va_embedded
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

	/// a live edit glides in the same time at every rate (the per-block steps given at 48 kHz: step48)
	#[test]
	fn a_live_edit_glides_in_the_same_time_at_every_rate() {
		// the glide's time constant, from 6 blocks of it
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract)
			let mut e: std::boxed::Box<Va> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), core::ptr::null_mut(), rate, 1);
			let (a, b) = (e.p[CUT_BASE], e.p[CUT_BASE] + 20.0);
			assert!(e.set_param(CUT_BASE, b));
			let mut out = [0.0f32; BLOCK];
			for _ in 0..6 {
				e.process(&[NOTE_AT_REST], &INSTRUMENT_AT_REST, &mut out);
			}
			let left = (b - e.ps[CUT_BASE]) / (b - a);
			-6.0 * BLOCK as f32 / rate as f32 / left.ln()
		};
		let t48 = tau(48000);
		assert!((t48 - 0.0133).abs() < 0.001, "{t48}");
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// silent within the declared tail after the release, on the lowest note (0) at full pressure
	/// (1.5): the "keys" preset's, whose decay is longest low (acc_key), below 1e-4 / 16 (sixteen
	/// such voices at once; 1e-4 at the engine's scale is the contract's silence)
	#[test]
	fn the_lowest_note_is_silent_within_the_tail() {
		let rate = 48000;
		// SAFETY: plain data, zeroed is a value (the Engine contract)
		let mut e: std::boxed::Box<Va> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), core::ptr::null_mut(), rate, 1);
		e.set_preset(PRESETS.iter().position(|p| p.name == c"keys").unwrap() as i32);
		let bps = rate as f32 / BLOCK as f32;
		let held = bps as usize;
		let mut c = NOTE_AT_REST;
		c.pitch = 0.0;
		c.velocity = 0.8;
		c.starts = 1; // (a new note)
		let (mut out, mut last) = ([0.0f32; BLOCK], 0usize);
		for b in 0..held + ((Va::INFO.tail_seconds + 1.0) * bps) as usize {
			c.pressure_rate = if b == 0 {
				1.0
			} else if b == held {
				-0.5
			} else {
				0.0
			};
			c.pressure = if b < held { 1.5 } else { 0.0 };
			c.gate = (b < held) as u8;
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			if out.iter().any(|x| !(x.abs() < 1e-4 / 16.0)) {
				last = b + 1;
			}
		}
		let after = (last - held) as f32 / bps;
		assert!(after <= Va::INFO.tail_seconds, "silent {after} s after the release, the tail is {} s", Va::INFO.tail_seconds);
	}

	/// a voice at 48 kHz with life on (its per-note draws show a new note), after 0.1 s of silence
	fn lively() -> std::boxed::Box<Va> {
		// SAFETY: plain data, zeroed is a value (the Engine contract)
		let mut e: std::boxed::Box<Va> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), core::ptr::null_mut(), 48000, 1);
		assert!(e.set_param(LIFE, 1.0));
		let mut out = [0.0f32; BLOCK];
		for _ in 0..150 {
			e.process(&[NOTE_AT_REST], &INSTRUMENT_AT_REST, &mut out);
		}
		e
	}

	/// what a new note sets afresh: its life draws (and the noise's state), the timbre smoother
	fn per_note(s: &VoiceState) -> [u32; 7] {
		[s.lrng, s.lpo.to_bits(), s.lco.to_bits(), s.lac.to_bits(), s.lat.to_bits(), s.ty1.to_bits(), s.ty2.to_bits()]
	}

	/// a fast slide (3 semitones a block, an octave) on one held note is the same note: nothing a new
	/// note sets afresh moves, as on a note held still; the pitch alone says nothing of a new note
	#[test]
	fn a_fast_slide_is_one_note() {
		let (mut slid, mut still) = (lively(), lively());
		let mut c = NoteControls { pitch: 60.0, pressure: 0.6, timbre: 0.5, velocity: 0.7, gate: 1, starts: 1, ..NOTE_AT_REST };
		let mut out = [0.0f32; BLOCK];
		for b in 0..40 {
			c.pressure_rate = if b == 0 { 0.8 } else { 0.0 };
			let mut d = c;
			d.pitch = 60.0 + 3.0 * (b as f32 - 19.0).clamp(0.0, 4.0);
			slid.process(&[d], &INSTRUMENT_AT_REST, &mut out);
			still.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			assert_eq!(per_note(&slid.vs[0]), per_note(&still.vs[0]), "block {b}, pitch {}", d.pitch);
		}
		assert_eq!(slid.vs[0].active, 1);
	}

	/// a new note (the count moved on) on a voice still sounding is a new note at the same pitch or
	/// within a semitone: its life drawn afresh, the timbre smoother set to the new note's timbre
	#[test]
	fn a_new_note_near_the_old_is_new() {
		for step in [0.0f32, 0.5] {
			let (mut new, mut same) = (lively(), lively());
			let mut c = NoteControls { pitch: 60.0, pressure: 0.6, timbre: -0.5, velocity: 0.7, gate: 1, starts: 1, ..NOTE_AT_REST };
			let mut out = [0.0f32; BLOCK];
			for b in 0..30 {
				// held, let go at block 20 (ringing), pressed again at block 24, a little higher
				(c.pressure, c.pressure_rate, c.gate) = match b {
					0 | 24 => (0.6, 0.8, 1),
					20..24 => (0.0, if b == 20 { -0.5 } else { 0.0 }, 0),
					_ => (0.6, 0.0, 1),
				};
				if b == 24 {
					assert_eq!(new.vs[0].active, 1, "the voice still sounds");
					c.pitch += step;
					c.timbre = 0.5;
				}
				let mut d = c;
				d.starts += (b >= 24) as u32;
				new.process(&[d], &INSTRUMENT_AT_REST, &mut out);
				same.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				if b == 24 {
					let (n, s) = (&new.vs[0], &same.vs[0]);
					assert_ne!(n.lrng, s.lrng, "+{step}: the life drawn afresh");
					assert_ne!(n.lpo, s.lpo, "+{step}");
					assert_ne!(n.ty2, s.ty2, "+{step}: the timbre smoother set to the new note's");
				}
			}
		}
	}
}
