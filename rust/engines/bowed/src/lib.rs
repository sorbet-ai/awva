// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Bowed string voice engine: a digital waveguide string driven by a friction bow, with a small
//! modal body. Presets: violin, viola, cello, double bass, string section, sul ponticello,
//! flautando, con sordino, pizzicato.
//!
//! String: two velocity-wave delay loops meeting at the bow, one for the neck side (bow -> finger
//! -> bow, read with a 4-tap Lagrange fractional delay that carries the pitch and vibrato) and one
//! for the bridge side (bow -> bridge -> bow, linear interpolation; its length is the bow
//! position). Both ends reflect through a one-pole lowpass whose time constant is a fixed fraction
//! of the period (corner rounding, like a finite bow width: the same timbre in every register);
//! the bridge one also sets the decay, with a separate DC path so the bridge stays rigid at DC. The
//! filters' phase delay at the fundamental is subtracted from the loop.
//!
//! Bow: explicit friction junction (McIntyre/Schumacher/Woodhouse, Smith). With v_h the string
//! velocity at the bow without bow force and D = v_bow - v_h, the bow adds the force f to both
//! outgoing waves:
//!   sticking: f = D (the string moves with the bow) while |D| <= ds (maximum static friction)
//!   slipping: hyperbolic friction mu(u) = a + (1-a)*c/(c+u) of the slip speed u, solved exactly
//!             (one square root) from |D| = u + ds*mu(u); f = sign(D) * (|D| - u)
//! with hysteresis (a slip continues until its branch disappears). Slip onsets and captures are
//! blended at sub-sample precision (first order anti-aliasing of the friction jump). |f| <= |D|
//! and sign(f) = sign(D), so the junction is a contraction for any bow force and speed: with the
//! loss filters' gain below 1 the loop is stable. The model is homogeneous: scaling bow speed,
//! force and c together scales the motion, so the timbre depends only on the force/speed ratio
//! (Schelleng), the bow position and the losses; the speed sets the loudness. Pitch: the bow
//! flattens the string a little; the slip onsets mark the periods, and a slow adaptive correction
//! keeps them at the note's period.
//!
//! Onset: a bowed note starts already in Helmholtz motion. At the key press both delay lines are
//! loaded with the steady sawtooth waves for the note's pitch and bow position (the stick phase
//! begins), and the bow force is eased for the first two periods so the first corner releases on
//! time. Loudness is an output gain that follows the pressure as fast as the key; the string
//! itself runs at a nominal bow speed (the model is homogeneous), so dynamics never disturb its
//! motion.
//!
//! Pizzicato (preset / "pizz" parameter): no bow; a strike (or a new note) plucks the string with
//! a half-sine velocity pulse at the bow position, the held string rings, a release damps it.
//!
//! Body: tone shelf (pressure, bow position) and a parallel bank of 5 resonators at violin body
//! modes scaled by the instrument size, plus a direct path. Section: two more "players" for the
//! whole engine, read from a short delay of the mix with slow independent delay modulation.
//!
//! Memory: the strings' delay lines in the stream region (100 KB for 10 voices), the section delay
//! (8 KB) in the bulk region.
#![no_std]
// (the constants as the model was tuned: 3.14159265 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoteControls, ParamDesc, ParamKind, ParamText, decay48,
	delay_len, delay_max, glide_value, input,
	math::{self, clamp as clampf, fmax, fmin},
	r48, step48,
};
use awva_component::engine::{Engine, EngineInfo, Heroes, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
// The delay lines as made at 48 kHz; their memory (delay_len) and the longest delays they allow at
// a rate (delay_max: the same times, within the memory)
/// >= longest string loop (note 18: 2060 samples, clamped)
const NECK48: usize = 2048;
const NECK_LEN: usize = delay_len(NECK48);
/// >= max bow distance from the bridge (beta <= 0.22: 450)
const BRIDGE48: usize = 512;
const BRIDGE_LEN: usize = delay_len(BRIDGE48);
const NECK_MASK: u32 = NECK_LEN as u32 - 1;
const BRIDGE_MASK: u32 = BRIDGE_LEN as u32 - 1;
/// body modes
const NB: usize = 5;
/// section delay (42 ms)
const ENS48: usize = 2048;
const ENS_LEN: usize = delay_len(ENS48);
const ENS_MASK: u32 = ENS_LEN as u32 - 1;

/// The strings' delay lines, touched every sample (200 KB for 10 voices; 100 KB in a board
/// module): the stream region
#[repr(C, align(32))]
pub struct StreamMemory {
	neck: [[f32; NECK_LEN]; MAX_VOICES],
	bridge: [[f32; BRIDGE_LEN]; MAX_VOICES],
}
/// The section delay of the mix (16 KB; 8 KB in a board module; any RAM): the bulk region
#[repr(C, align(32))]
pub struct BulkMemory {
	ens: [f32; ENS_LEN],
}

// ---------------------------------------------------------------------------------------------
// Sound design parameters (the live parameters), in their table's order

/// output level
const GAIN: usize = 0;
// bow
/// bow force/speed ratio (x beta, "kappa") at light and full pressure
const FORCE_LO: usize = 1;
const FORCE_HI: usize = 2;
/// grit when pressing beyond 1 (0 = none; beyond 1 is louder, fuller, brighter)
const FORCE_OVER: usize = 3;
/// bow speed from pressure: P * (1 - c + c * P)
const SPEED_CURVE: usize = 4;
/// bow noise (jitter of the static friction)
const ROSIN: usize = 5;
// bow position
/// bow-bridge distance / string length at timbre 0 and medium pressure
const POS: usize = 6;
/// octaves of position per unit of timbre (above 0 = bridge)
const POS_TILT: usize = 7;
/// octaves towards the fingerboard from full to light pressure
const POS_PRESS: usize = 8;
// string
/// string decay time (s) at note 40 (halves every 2 octaves)
const DAMP: usize = 9;
/// corner sharpness (string loss filters): > 1 brighter
const BRIGHT: usize = 10;
/// tone shelf above 1.3 kHz at light / full pressure
const TONE_LO: usize = 11;
const TONE_HI: usize = 12;
// body
/// body mode frequencies x (violin 1)
const BODY_SIZE: usize = 13;
/// 0: fixed body, 1: the body shrinks for low notes (any register)
const BODY_TRACK: usize = 14;
/// resonant body level
const BODY_AMT: usize = 15;
/// body resonance sharpness x
const BODY_Q: usize = 16;
/// bridge hill (2-3 kHz brilliance of a violin body)
const HILL: usize = 17;
/// unfiltered string in the output
const DIRECT: usize = 18;
// accent (strike)
/// firmer bow at a strike (limited to the top of the clean range)
const ACC_FORCE: usize = 19;
/// accent decay (s)
const ACC_TIME: usize = 20;
/// extra bow noise at a strike
const ACC_NOISE: usize = 21;
/// extra brightness at a strike
const ACC_BRIGHT: usize = 22;
// release
/// ring time (s) after a slow release (the bow stops on the string)
const REL: usize = 23;
/// + pedal^2 * this
const REL_PED: usize = 24;
/// x (1 + this * lift) after a quick lift-off
const REL_LIFT: usize = 25;
// vibrato (automatic, delayed)
/// depth (cents)
const VIB: usize = 26;
const VIB_HZ: usize = 27;
/// seconds after the note start until full depth
const VIB_DELAY: usize = 28;
/// micro-randomness (0 = none): per-note variation, bow pressure and noise flicker
const LIFE: usize = 29;
// motion
/// shake -> bow speed modulation (strong shakes reverse the bow)
const TREM: usize = 30;
/// rotation -> body mode shift (octaves)
const BODY_ROT: usize = 31;
// section
/// level of the two extra players (0 = solo)
const ENS: usize = 32;
/// their pitch wander (cents)
const ENS_DETUNE: usize = 33;
/// their timing spread (ms)
const ENS_SPREAD: usize = 34;
// pizzicato
/// 1: plucked instead of bowed
const PIZZ: usize = 35;
/// ring time (s) at note 60 while held
const PIZZ_DECAY: usize = 36;
/// pluck sharpness
const PIZZ_BRIGHT: usize = 37;
const NPARAMS: usize = 38;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
const DESCS: [ParamDesc; NPARAMS] = [
	d(c"gain", c"level", 0.0, 4.0, param_text::GAIN),
	d(c"force_lo", c"bow", 0.3, 1.6, param_text::FORCE_LO), // force/speed at light pressure
	d(c"force_hi", c"bow", 0.3, 1.6, param_text::FORCE_HI), // at full pressure (> 1.1: raucous)
	d(c"force_over", c"bow", 0.0, 2.0, param_text::FORCE_OVER), // grit beyond pressure 1 (0: none)
	d(c"speed_curve", c"bow", 0.0, 1.0, param_text::SPEED_CURVE), // 0 linear .. 1 quadratic dynamics
	d(c"rosin", c"bow", 0.0, 0.2, param_text::ROSIN),       // bow noise texture
	d(c"pos", c"position", 0.05, 0.2, param_text::POS),     // bow position (fraction of string)
	d(c"pos_tilt", c"position", 0.0, 1.5, param_text::POS_TILT), // timbre range (octaves)
	d(c"pos_press", c"position", 0.0, 1.0, param_text::POS_PRESS), // light bow drifts to the fingerboard
	d(c"damp", c"string", 0.5, 10.0, param_text::DAMP),     // ring time (s) at note 40
	d(c"bright", c"string", 0.3, 3.0, param_text::BRIGHT),  // corner sharpness
	d(c"tone_lo", c"string", 0.0, 3.0, param_text::TONE_LO), // treble at light pressure
	d(c"tone_hi", c"string", 0.0, 3.0, param_text::TONE_HI), // treble at full pressure
	d(c"body_size", c"body", 0.2, 1.5, param_text::BODY_SIZE), // violin 1, viola .8, cello .45, bass .3
	d(c"body_track", c"body", 0.0, 1.0, param_text::BODY_TRACK), // body follows the register
	d(c"body_amt", c"body", 0.0, 2.0, param_text::BODY_AMT),
	d(c"body_q", c"body", 0.3, 3.0, param_text::BODY_Q),
	d(c"hill", c"body", 0.0, 3.0, param_text::HILL), // bridge hill brilliance
	d(c"direct", c"body", 0.0, 2.0, param_text::DIRECT),
	d(c"acc_force", c"accent", 0.0, 3.0, param_text::ACC_FORCE), // strike: bite / scratch
	d(c"acc_time", c"accent", 0.002, 0.2, param_text::ACC_TIME),
	d(c"acc_noise", c"accent", 0.0, 1.0, param_text::ACC_NOISE),
	d(c"acc_bright", c"accent", 0.0, 2.0, param_text::ACC_BRIGHT),
	d(c"rel", c"release", 0.02, 3.0, param_text::REL), // ring after a slow release (s)
	d(c"rel_ped", c"release", 0.0, 10.0, param_text::REL_PED), // + pedal
	d(c"rel_lift", c"release", 0.0, 20.0, param_text::REL_LIFT), // x after a quick lift-off
	d(c"vibrato", c"mod", 0.0, 60.0, param_text::VIBRATO), // automatic vibrato (cents)
	d(c"vib_hz", c"mod", 2.0, 9.0, param_text::VIB_HZ),
	d(c"vib_delay", c"mod", 0.0, 2.0, param_text::VIB_DELAY),
	d(c"life", c"mod", 0.0, 1.0, param_text::LIFE),             // micro-randomness
	d(c"tremolo", c"mod", 0.0, 2.0, param_text::TREMOLO),       // shake -> bow
	d(c"body_rot", c"mod", -2.0, 2.0, param_text::BODY_ROT),    // rotation -> body (octaves)
	d(c"ensemble", c"section", 0.0, 1.5, param_text::ENSEMBLE), // two more players
	d(c"ens_detune", c"section", 0.0, 25.0, param_text::ENS_DETUNE),
	d(c"ens_spread", c"section", 2.0, 25.0, param_text::ENS_SPREAD), // timing spread (ms)
	ParamDesc { kind: ParamKind::Toggle, ..d(c"pizz", c"pizz", 0.0, 1.0, param_text::PIZZ) }, // plucked instead of bowed
	d(c"pizz_decay", c"pizz", 0.1, 5.0, param_text::PIZZ_DECAY),     // ring (s) at note 60
	d(c"pizz_bright", c"pizz", 0.2, 5.0, param_text::PIZZ_BRIGHT),
];
/// the factory presets (presets/bowed: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;
/// every factory preset's values, read from its file at compile time
static FACTORY: [[f32; NPARAMS]; NUM_PRESETS] = FACTORY_VALUES;
const FACTORY_VALUES: [[f32; NPARAMS]; NUM_PRESETS] =
	awva_component::factory::factories::<NPARAMS, NUM_PRESETS>(&presets::FILES, &presets::NAMES, &DESCS);
const PARAMS: [ParamDesc; NPARAMS] = awva_component::factory::with_defaults(DESCS, &FACTORY_VALUES[DEFAULT_PRESET]);
const fn heroes(h: [&'static CStr; 8]) -> Heroes {
	[Some(h[0]), Some(h[1]), Some(h[2]), Some(h[3]), Some(h[4]), Some(h[5]), Some(h[6]), Some(h[7])]
}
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
/// the presets whose character lives elsewhere have heroes of their own
const PRESET_HEROES: [(&CStr, Heroes); 2] = [
	(c"pizzicato", heroes([c"pizz_decay", c"pizz_bright", c"pos", c"bright", c"body_amt", c"damp", c"rel", c"vibrato"])),
	(c"section", heroes([c"ensemble", c"ens_detune", c"ens_spread", c"force_hi", c"pos", c"bright", c"body_amt", c"vibrato"])),
];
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

// fixed model constants
/// bow position the force window was measured at
const BETA_REF: f32 = 0.11;
/// dynamic / static friction
const FRIC_A: f32 = 0.35;
/// friction curve width (x bow speed)
const FRIC_C: f32 = 0.3;
/// smooth friction for short strings (x force)
const FRIC_CD: f32 = 0.7;
/// corner rounding / period, light / full bow
const EPS_LO: f32 = 0.012;
const EPS_HI: f32 = 0.005;
/// firm bow at a note start for this long (s)
const ONSET_T: f32 = 0.08;
/// seed writes per block (~2 of the lowest notes, ~35k cycles)
const SEED_BUDGET: i32 = 5200;
/// (v5's firm start: not needed with a seeded string)
const ONSET_KK: f32 = 0.0;
/// seeded start: force eased over the first two periods
const ONSET_EASE: f32 = 0.45;
/// ... fading out towards the fingerboard (x (bq - 1))
const ONSET_TASTO: f32 = 2.5;

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	active: i32,
	/// its string lines hold zeros (clear_lines): false from silence (reset_voice) until they are
	/// cleared, a voice a block in the background (Bowed::process) or at once when it plays
	clean: bool,
	quiet: i32,
	/// bow state: slipping (1) or sticking (0)
	slip: i32,
	/// samples since the last slip onset (pitch tracking)
	cnt: i32,
	/// pluck pulse samples left
	pzn: i32,
	/// this note started from a seeded string
	seeded: i32,
	/// adaptive tuning correction, fraction of the period
	corr: f32,
	/// DC reflection of the bridge
	dcr: f32,
	/// delay write position, noise generator
	w: u32,
	seed: u32,
	/// the host's count of the notes started on the voice (NoteControls::starts) at the last block
	starts: u32,
	note_body: f32,
	/// raw controls of the previous block (pluck triggers)
	pres_prev: f32,
	vp_prev: f32,
	/// smoothed pressure
	p: f32,
	/// slowly smoothed pressure (bow position, corner rounding)
	ps: f32,
	/// accent envelope from positive pressure velocity
	acc: f32,
	/// quick release memory (negative pressure velocity)
	lift: f32,
	/// smoothed timbre
	by: f32,
	/// seconds since the note started (vibrato delay)
	age: f32,
	/// vibrato phase 0..1
	vib_ph: f32,
	/// per-sample ramped values at the end of the previous block
	vb: f32,
	ds: f32,
	cw: f32,
	nz: f32,
	dn: f32,
	/// loss filter states (bridge, its DC path, finger)
	y: f32,
	ydc: f32,
	yn: f32,
	/// |D| of the previous sample
	xprev: f32,
	/// pluck pulse: amplitude, phasor, rotation
	pza: f32,
	pzc: f32,
	pzs: f32,
	pzcw: f32,
	pzsw: f32,
	/// DC blocker and tone shelf states
	hp: f32,
	ts: f32,
	/// tone shelf gain (ramped)
	shelf: f32,
	/// output gain = dynamics (ramped; held after a release)
	gout: f32,
	/// body resonator states
	bd: [[f32; 2]; NB],
	// life: per note (start pitch offset, decaying; bow force, corner sharpness, bow noise) and the
	// flicker noises (bow pressure: force and level together; bow noise)
	lpo: f32,
	lkf: f32,
	ltau: f32,
	lnn: f32,
	lbp: f32,
	lnz: f32,
	lrng: u32,
}

const VOICE_ZERO: VoiceState = VoiceState {
	active: 0,
	clean: false,
	quiet: 0,
	slip: 0,
	cnt: 0,
	pzn: 0,
	seeded: 0,
	corr: 0.0,
	dcr: 0.0,
	w: 0,
	seed: 0,
	starts: 0,
	note_body: 0.0,
	pres_prev: 0.0,
	vp_prev: 0.0,
	p: 0.0,
	ps: 0.0,
	acc: 0.0,
	lift: 0.0,
	by: 0.0,
	age: 0.0,
	vib_ph: 0.0,
	vb: 0.0,
	ds: 0.0,
	cw: 0.0,
	nz: 0.0,
	dn: 0.0,
	y: 0.0,
	ydc: 0.0,
	yn: 0.0,
	xprev: 0.0,
	pza: 0.0,
	pzc: 0.0,
	pzs: 0.0,
	pzcw: 0.0,
	pzsw: 0.0,
	hp: 0.0,
	ts: 0.0,
	shelf: 0.0,
	gout: 0.0,
	bd: [[0.0; 2]; NB],
	lpo: 0.0,
	lkf: 0.0,
	ltau: 0.0,
	lnn: 0.0,
	lbp: 0.0,
	lnz: 0.0,
	lrng: 0,
};

#[derive(Clone, Copy, Default)]
struct BodyCoef {
	b0: f32,
	a1: f32,
	a2: f32,
}

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Bowed {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// the host's (init)
	stream: *mut StreamMemory,
	bulk: *mut BulkMemory,
	sr: f32,
	st: Steps,
	inv_sr: f32,
	/// the longest string loop, bow distance and section delay at the rate (delay_max)
	l_max: f32,
	b_max: f32,
	ens_max: f32,
	c_period: f32,
	two_pi_sr: f32,
	pi_sr: f32,
	hp_k: f32,
	dc_k: f32,
	ts_k: f32,
	block_dt: f32,
	/// smoothed accelerometer magnitude
	shake: f32,
	/// live parameters (written by the host / presets)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP
	ps: [f32; NPARAMS],
	// section
	ew: u32,
	/// delay modulation phases 0..1
	e_ph: [f32; 2],
	/// tap delays at the end of the previous block (samples)
	e_d: [f32; 2],
	/// the section level at the end of the previous block (the next block ramps from it)
	e_lvl: f32,
	vs: [VoiceState; MAX_VOICES],
	/// string output of the current voice
	sbuf: [f32; BLOCK],
	/// delay samples the note-on seeds may still write in this block
	seed_budget: i32,
}

// ---------------------------------------------------------------------------------------------
// helpers (no libm)

/// 2^x for x in [-60, 60]: math::fastpow2 of x + 64, scaled back; within fastpow2's error of it,
/// but not its bits. The bow's stick-slip carries any difference into every later sample (with
/// fastpow2 the level gate measured true peaks up to 1.5 dB up), so the bowed keeps this one: its
/// output stays bit for bit.
#[inline(always)]
fn exp2_fast(x: f32) -> f32 {
	let x = fmin(fmax(x, -60.0), 60.0);
	math::fastpow2(x + 64.0) * 5.421010862e-20 // 2^-64
}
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
/// sin(2 pi ph) for ph in [0, 1)
fn sin_turn(ph: f32) -> f32 {
	let x = if ph < 0.5 { 1.0 - 4.0 * (ph - 0.25).abs() } else { 4.0 * (ph - 0.75).abs() - 1.0 };
	sin_poly(1.5707963 * x)
}
/// atan(y/x) for x > 0, y >= 0 (Abramowitz-Stegun 4.4.49, error 1e-5)
fn atan_pos(y: f32, x: f32) -> f32 {
	let inv = y > x;
	let t = if inv { x / y } else { y / x };
	let t2 = t * t;
	let a = t * (0.9998660 + t2 * (-0.3302995 + t2 * (0.1801410 + t2 * (-0.0851330 + t2 * 0.0208351))));
	if inv { 1.5707963 - a } else { a }
}
/// 3rd order Lagrange interpolator for the delay (base + 1 + fr), taps at base .. base + 3
#[inline(always)]
fn lagrange(fr: f32) -> [f32; 4] {
	let (fm1, fm2, fp1) = (fr - 1.0, fr - 2.0, fr + 1.0);
	let (cd, ab) = (fm1 * fm2, fp1 * fr);
	[(-1.0 / 6.0) * fr * cd, 0.5 * fp1 * cd, -0.5 * ab * fm2, (1.0 / 6.0) * ab * fm1]
}
/// also true for NaN
#[inline(always)]
fn bad(x: f32, lim: f32) -> bool {
	!(x.abs() < lim)
}

/// body modes of a violin: frequency (Hz), Q, gain; the last one is the bridge hill
const MODE_F: [f32; NB] = [275.0, 460.0, 565.0, 1150.0, 2700.0];
const MODE_Q: [f32; NB] = [12.0, 16.0, 14.0, 6.0, 1.8];
const MODE_G: [f32; NB] = [0.8, 1.0, 0.9, 0.55, 1.0];

/// a voice's state from silence (what lasts across notes kept); its string lines are cleared before
/// it plays (clear_lines), not here: a switch to the engine (init) and a reset would clear every
/// voice's 10 KB in one block, over a board's block budget
fn reset_voice(s: &mut VoiceState) {
	let keep = *s;
	*s = VOICE_ZERO;
	s.active = keep.active;
	s.seed = keep.seed;
	s.lrng = keep.lrng;
	s.lkf = 1.0;
	s.ltau = 1.0;
	s.lnn = 1.0;
	s.starts = keep.starts;
	s.note_body = keep.note_body;
	s.dn = keep.dn;
	s.corr = keep.corr;
	s.dcr = keep.dcr;
	s.vib_ph = keep.vib_ph;
}

/// a voice's string lines cleared, if they aren't yet (reset_voice leaves them)
fn clear_lines(s: &mut VoiceState, neck: &mut [f32; NECK_LEN], bridge: &mut [f32; BRIDGE_LEN]) {
	if !s.clean {
		neck.fill(0.0);
		bridge.fill(0.0);
		s.clean = true;
	}
}

/// a delay line's slot: with FAST, the plain index `fast` (the block's slots don't wrap: the caller
/// proved them in range), else the masked index of `slot`. Both name the same slot.
#[inline(always)]
fn at<const FAST: bool, const N: usize>(buf: &[f32; N], fast: i32, slot: u32) -> f32 {
	if FAST {
		debug_assert!(fast >= 0 && (fast as usize) < N);
		// SAFETY: in range (process_voice's fast check, as voice_bowed.h's)
		unsafe { *buf.get_unchecked(fast as usize) }
	} else {
		buf[slot as usize & (N - 1)]
	}
}
#[inline(always)]
fn put<const FAST: bool, const N: usize>(buf: &mut [f32; N], fast: i32, slot: u32, v: f32) {
	if FAST {
		debug_assert!(fast >= 0 && (fast as usize) < N);
		// SAFETY: in range (process_voice's fast check)
		unsafe { *buf.get_unchecked_mut(fast as usize) = v }
	} else {
		buf[slot as usize & (N - 1)] = v;
	}
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the parameters' glide (~20 ms; the string's shape ~150 ms); r48: a glide's least step is a
	/// share of the range per block of 48 kHz
	glide: f32,
	glide_slow: f32,
	r48: f32,
	/// the bow's pressure, the position and corner following it (~40 ms), the lift's decay, the
	/// timbre, the body's note, the DC reflection (~60 ms)
	pressure: f32,
	pressure_slow: f32,
	lift: f32,
	timbre: f32,
	body: f32,
	dc: f32,
	/// the shake
	shake: f32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			glide: step48(0.03, r48),
			glide_slow: step48(0.006, r48),
			r48,
			pressure: step48(0.3, r48),
			pressure_slow: step48(0.025, r48),
			lift: decay48(0.95, r48),
			timbre: step48(0.15, r48),
			body: step48(0.005, r48),
			dc: step48(0.016, r48),
			shake: step48(0.3, r48),
		}
	}
}

struct Ctx<'a> {
	p: &'a [f32; NPARAMS],
	st: Steps,
	block_dt: f32,
	l_max: f32,
	b_max: f32,
	c_period: f32,
	two_pi_sr: f32,
	pi_sr: f32,
	inv_sr: f32,
	dc_k: f32,
	hp_k: f32,
	ts_k: f32,
	sustain: f32,
}

/// the string loop's block values, the same for its sample loop's every variant
struct Loop {
	dvb: f32,
	dds: f32,
	dcw: f32,
	dnz: f32,
	ddn: f32,
	lramp: bool,
	ilr: i32,
	lh: [f32; 4],
	ldh: [f32; 4],
	ib: i32,
	fb: f32,
	gp: f32,
	pole: f32,
	polen: f32,
	polen1: f32,
	dcg: f32,
	dck: f32,
	cmin: i32,
	clo: i32,
	chi: i32,
	dgn: f32,
	pza: f32,
	pzcw: f32,
	pzsw: f32,
}
/// what the sample loop leaves
struct LoopOut {
	peak: f32,
	tsum: i32,
	tn: i32,
}

/// the string and bow over the block: the string output into sb (PIZZ: k.pizz, as a constant, so
/// the plucked string's loop leaves out the bow's force it doesn't use)
#[inline(always)]
fn run_string<const FAST: bool, const PIZZ: bool>(
	s: &mut VoiceState,
	k: &Loop,
	(cn, cb, an, ab): (i32, i32, i32, i32),
	nbuf: &mut [f32; NECK_LEN],
	bbuf: &mut [f32; BRIDGE_LEN],
	sb: &mut [f32; BLOCK],
) -> LoopOut {
	let (mut w, mut seed, mut slip, mut cnt) = (s.w, s.seed, s.slip, s.cnt);
	let (mut tsum, mut tn) = (0i32, 0i32);
	let (mut ydc, mut yn, mut y) = (s.ydc, s.yn, s.y);
	let (mut vbn, mut dsn, mut cwn, mut nzn, mut dn) = (s.vb, s.ds, s.cw, s.nz, s.dn);
	let (fa, fa1) = (FRIC_A, 1.0 - FRIC_A);
	let (mut peak, mut xprev) = (0.0f32, s.xprev);
	let mut gn = s.gout;
	let mut pzn = s.pzn;
	let (mut pzc, mut pzs) = (s.pzc, s.pzs);
	let mut lh = k.lh;
	for (n, so) in sb.iter_mut().enumerate() {
		let n = n as i32;
		vbn += k.dvb;
		dsn += k.dds;
		cwn += k.dcw;
		nzn += k.dnz;
		dn += k.ddn;
		// neck side: 3rd order Lagrange at delay dn (taps at i-1 .. i+2, d = fr + 1)
		let nut_in = if FAST || k.lramp {
			lh[0] += k.ldh[0];
			lh[1] += k.ldh[1];
			lh[2] += k.ldh[2];
			lh[3] += k.ldh[3];
			let r0 = w.wrapping_sub((k.ilr - 1) as u32);
			let t = cn + n + an;
			lh[0] * at::<FAST, NECK_LEN>(nbuf, t + 3, r0)
				+ lh[1] * at::<FAST, NECK_LEN>(nbuf, t + 2, r0.wrapping_sub(1))
				+ lh[2] * at::<FAST, NECK_LEN>(nbuf, t + 1, r0.wrapping_sub(2))
				+ lh[3] * at::<FAST, NECK_LEN>(nbuf, t, r0.wrapping_sub(3))
		} else {
			let i = dn as i32;
			let h = lagrange(dn - i as f32);
			let r0 = w.wrapping_sub((i - 1) as u32);
			h[0] * nbuf[(r0 & NECK_MASK) as usize]
				+ h[1] * nbuf[(r0.wrapping_sub(1) & NECK_MASK) as usize]
				+ h[2] * nbuf[(r0.wrapping_sub(2) & NECK_MASK) as usize]
				+ h[3] * nbuf[(r0.wrapping_sub(3) & NECK_MASK) as usize]
		};
		// bridge side: linear interpolation at the block-constant delay Db
		let b0 = at::<FAST, BRIDGE_LEN>(bbuf, cb + n + ab + 1, w.wrapping_sub(k.ib as u32));
		let b1 = at::<FAST, BRIDGE_LEN>(bbuf, cb + n + ab, w.wrapping_sub(k.ib as u32).wrapping_sub(1));
		let br_in = b0 + k.fb * (b1 - b0);
		y = k.gp * br_in + k.pole * y; // loss filter
		ydc += k.dck * (br_in - ydc); // its DC gain is restored to 1 (rigid bridge at DC)
		yn = k.polen * yn + k.polen1 * nut_in; // finger
		let (bref, nref) = (k.dcg * ydc - y, -yn);
		let delta = vbn - (bref + nref);
		// friction with bow noise (jitter of the static friction)
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		let dse = dsn * (1.0 + nzn * seed as i32 as f32 * 4.6566129e-10);
		// slip branch: relative speed u >= 0 with x = u + dse*(a + (1-a)*c/(c+u))
		let x = delta.abs();
		let a_ = x - fa * dse;
		let b_ = a_ - cwn;
		let disc = b_ * b_ + 4.0 * cwn * (a_ - fa1 * dse);
		let u = 0.5 * (b_ + math::sqrt(fmax(disc, 0.0)));
		let slip_new = ((x > dse) | ((slip != 0) & (disc >= 0.0) & (u > 0.0))) as i32;
		cnt += 1;
		let mut alpha = 1.0f32;
		if slip_new != 0 && slip == 0 {
			// slip onset: one per period in Helmholtz motion
			if cnt > k.cmin {
				if cnt >= k.clo && cnt <= k.chi {
					tsum += cnt;
					tn += 1;
				}
				cnt = 0;
			}
			// the slip starts somewhere between two samples: at the onset sample the force is
			// blended between stick and slip by the fraction of the interval spent beyond the
			// threshold (first order anti-aliasing of the jump: onsets don't snap to the grid)
			alpha = fmin((x - dse) / fmax(x - xprev, 1e-12), 1.0);
		}
		let fslip = if delta > 0.0 { x - u } else { u - x };
		// (and at the capture, where the slip branch ends, half of the remaining slip on average)
		let ucap = if slip != 0 && slip_new == 0 { 0.25 * fmax(b_, 0.0) } else { 0.0 };
		slip = slip_new;
		xprev = x;
		let mut f = if slip != 0 {
			delta + alpha * (fslip - delta)
		} else if delta > 0.0 {
			delta - ucap
		} else {
			delta + ucap
		};
		if PIZZ {
			f = 0.0; // no bow on the string
		}
		if pzn > 0 {
			// pluck pulse
			pzn -= 1;
			let ns = pzs * k.pzcw + pzc * k.pzsw;
			pzc = pzc * k.pzcw - pzs * k.pzsw;
			pzs = ns;
			f += k.pza * pzs;
		}
		put::<FAST, NECK_LEN>(nbuf, cn + n, w, bref + f);
		put::<FAST, BRIDGE_LEN>(bbuf, cb + n, w, nref + f);
		w = w.wrapping_add(1);
		gn += k.dgn;
		*so = br_in * gn;
		peak = fmax(peak, (br_in - ydc).abs()); // (the DC is not heard)
	}
	s.w = w;
	s.seed = seed;
	s.y = y;
	s.slip = slip;
	s.cnt = if cnt < 1_000_000 { cnt } else { 1_000_000 };
	s.ydc = ydc;
	s.yn = yn;
	s.xprev = xprev;
	s.pzn = pzn;
	s.pzc = pzc;
	s.pzs = pzs;
	s.gout = gn;
	s.vb = vbn;
	s.ds = dsn;
	s.cw = cwn;
	s.nz = nzn;
	s.dn = dn;
	LoopOut { peak, tsum, tn }
}

/// one voice over a block, added into out
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn process_voice(
	s: &mut VoiceState,
	c: &NoteControls,
	e: &Ctx,
	trem: f32,
	body_shift: f32,
	seed_budget: &mut i32,
	nbuf: &mut [f32; NECK_LEN],
	bbuf: &mut [f32; BRIDGE_LEN],
	sb: &mut [f32; BLOCK],
	out: &mut [f32; BLOCK],
) {
	let p = e.p;
	let pizz = p[PIZZ] >= 0.5;
	let pres = clampf(c.pressure, 0.0, 2.0); // (also maps NaN to 0)
	let vp = clampf(c.pressure_rate, -1.5, 1.5);
	let note0 = clampf(c.pitch, 18.0, 116.0); // (the strings' range: beyond it, its end)
	let wake = s.active == 0;
	if wake {
		// (a silent voice starting a bowed note needs a seed; the seeds share a per-block budget,
		// so a big low chord spreads its seeds over a few blocks instead of one long block)
		let need_seed = pres > 0.0 && p[PIZZ] < 0.5;
		if pres <= 0.0 || (need_seed && *seed_budget <= 0) {
			s.starts = c.starts; // (a silent voice follows the count: it wakes as a new note)
			s.pres_prev = 0.0;
			s.vp_prev = vp;
			return;
		}
		s.active = 1;
		s.quiet = 0;
	}
	clear_lines(s, nbuf, bbuf); // (a voice from silence: its lines before it plays)
	// a new note: the voice wakes from silence, or the host's count of the notes started on it moved
	// (NoteControls::starts), also at the same pitch or on a voice still ringing; a pitch that jumps
	// without it is the same note slid or bent
	let new_note = wake || c.starts != s.starts;
	s.starts = c.starts;
	let onset = pres > 0.0 && s.pres_prev <= 0.0;
	if onset || new_note {
		s.age = 0.0;
		s.seeded = (onset && !pizz && *seed_budget > 0) as i32;
	}
	s.age = fmin(s.age + e.block_dt, 100.0);
	// life (micro-randomness, never a vibrato): every note draws a start pitch offset (+-2 cents x
	// life, settling in ~0.1 s), its bow force (+-6%), corner sharpness (+-8%) and bow noise (+-30%);
	// the bow pressure flickers (force and level together, ~60 ms one-pole noise, ~0.35 dB at life
	// 1) and the bow noise too (~40 ms). Off (life 0): the voice as without it.
	let life = clampf(p[LIFE], 0.0, 1.0);
	let life_on = life > 0.0;
	let (mut l_cents, mut l_kap, mut l_tau, mut l_nz, mut l_lv) = (0.0f32, 1.0f32, 1.0f32, 1.0f32, 1.0f32);
	if life_on {
		let mut r = s.lrng;
		let mut rnd = || {
			r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			r as i32 as f32 * (1.0 / 2147483648.0)
		};
		if onset || new_note {
			s.lpo = 2.0 * rnd();
			s.lkf = 1.0 + 0.06 * rnd();
			s.ltau = 1.0 + 0.08 * rnd();
			s.lnn = 1.0 + 0.3 * rnd();
		}
		let dt = e.block_dt;
		s.lpo *= 1.0 - dt * 10.0;
		let mut flick = |x: &mut f32, tau: f32| {
			let a = fmin(dt / tau, 1.0);
			*x = clampf(*x + a * (1.732 * math::sqrt(2.0 / a) * rnd() - *x), -3.0, 3.0);
		};
		flick(&mut s.lbp, 0.06);
		flick(&mut s.lnz, 0.04);
		s.lrng = r;
		l_cents = life * s.lpo;
		l_kap = 1.0 + life * (s.lkf - 1.0 + 0.03 * s.lbp);
		l_lv = 1.0 + 0.04 * life * s.lbp;
		l_tau = 1.0 + life * (s.ltau - 1.0);
		l_nz = fmax(1.0 + life * (s.lnn - 1.0 + 0.35 * s.lnz), 0.0);
	}

	// --- block rate control
	// a bowed note starts at once: at a key press the bow is set to the pressure
	let bow_onset = onset && !pizz;
	if bow_onset {
		s.p = pres;
	}
	s.p += e.st.pressure * (pres - s.p);
	// the bow position and the corner rounding follow the pressure slowly (~40 ms): they move the
	// delay taps, and a fast press would shake the string's motion right at the start
	if bow_onset {
		s.ps = fmin(pres + 0.4 * fmax(vp, 0.0), 1.0);
	}
	s.ps += e.st.pressure_slow * (fmin(s.p, 1.0) - s.ps);
	if pres <= 0.0 && s.p < 1e-4 {
		s.p = 0.0;
	}
	let pp = s.p;
	let pn = fmin(pp, 1.0);
	// accent envelope from the pressure velocity: a deadband, then a soft saturating curve (0 ..
	// 0.8). It only listens at a note start (first 100 ms) or to a real strike while held.
	{
		let vin = if s.age < 0.1 || vp > 0.6 { fmax(vp - 0.12, 0.0) } else { 0.0 };
		s.acc = fmax(s.acc * exp2_fast(-1.442695 * e.block_dt / fmax(p[ACC_TIME], 0.002)), vin / (vin + 0.4));
	}
	let lift_now = fmax(-vp - 0.04, 0.0);
	s.lift = if pres > 0.0 { fmax(s.lift * e.st.lift, lift_now) } else { fmax(s.lift, lift_now) };
	s.by += e.st.timbre * (clampf(c.timbre, -1.0, 1.0) - s.by);
	if new_note {
		s.note_body = note0;
	}
	s.note_body += e.st.body * (note0 - s.note_body); // slow: vibrato doesn't move the body

	// automatic vibrato, fading in after vib_delay
	s.vib_ph += clampf(p[VIB_HZ], 0.0, 12.0) * e.block_dt;
	s.vib_ph -= s.vib_ph as i32 as f32;
	let vib_amt = clampf((s.age - p[VIB_DELAY]) * 3.0, 0.0, 1.0) * clampf(p[VIB], 0.0, 60.0) * 0.01;
	let note = if life_on { note0 + vib_amt * sin_turn(s.vib_ph) + 0.01 * l_cents } else { note0 + vib_amt * sin_turn(s.vib_ph) };

	let p2 = math::fastpow2(note * (1.0 / 12.0));
	let f0 = 8.1757989156 * p2;
	let l = fmin(e.c_period / p2, e.l_max);
	let w0 = e.two_pi_sr * f0; // <= 0.86 rad
	// bow position: timbre above 0 = towards the bridge (sul ponticello), below 0 = sul tasto; a
	// light bow drifts towards the fingerboard (flautando), a heavy one towards the bridge
	let eb = clampf(-p[POS_TILT] * s.by + p[POS_PRESS] * (0.5 - s.ps), -0.75, 0.9);
	// 0.055 .. 0.2, at least 2 samples from the bridge (the highest notes), and on the longest
	// strings not too close to it (pizzicato: plucked over the end of the fingerboard, 0.15 .. 0.3)
	let beta = if pizz {
		clampf(0.21 * exp2_fast(-0.5 * s.by), fmax(4.0 / l, 0.15), 0.3)
	} else {
		clampf(fmax(clampf(p[POS], 0.05, 0.2) * exp2_fast(eb), fmax(2.2 / l, 0.03 + 6e-5 * l)), 0.055, 0.2)
	};
	// string losses: corner rounding time (one pole time constant) as a fraction of the period, like
	// the finite bow width; a heavier bow gives sharper corners (brighter); a plucked string has no
	// bow to re-sharpen its corners: much less rounding, and no floor of a third of a sample
	let tau = fmax(
		(if pizz { 0.3 * EPS_HI } else { EPS_LO + (EPS_HI - EPS_LO) * pn }) / clampf(p[BRIGHT], 0.3, 3.0)
			* l
			* (if life_on { l_tau } else { 1.0 }),
		if pizz { 0.05 } else { 0.3 },
	);
	let pole = tau / (1.0 + tau);
	let t60s = if pizz {
		clampf(p[PIZZ_DECAY] * exp2_fast((60.0 - note) * (1.0 / 36.0)), 0.05, 8.0)
	} else {
		clampf(p[DAMP] * exp2_fast((40.0 - note) * (1.0 / 24.0)), 0.3, 8.0)
	};
	let mut t60 = t60s;
	if pres <= 0.0 {
		let ped = clampf(e.sustain, 0.0, 1.0);
		t60 = fmin(t60s, clampf(p[REL] + p[REL_PED] * ped * ped, 0.02, 20.0) * (1.0 + clampf(p[REL_LIFT], 0.0, 20.0) * fmin(s.lift, 1.0)));
	}
	let mut gl = exp2_fast(-9.9657843 / (f0 * t60)); // loop gain per period for t60
	let (sw0, cw0) = (sin_poly(w0), cos_poly(w0));
	// tuning: subtract the loss filters' phase delay at the fundamental (the finger, nut side,
	// rounds the corners like the bridge: a second one pole lowpass there)
	let polen = pole;
	let dfilt = 2.0 * atan_pos(pole * sw0, 1.0 - pole * cw0) / w0;
	// The bow itself shifts the pitch; the slip onsets mark the periods: an adaptive correction
	// keeps the measured period at L, kept across notes. A plucked string has no correction.
	if new_note {
		s.cnt = 0;
	}
	let lstr = fmax(l - dfilt - (if pizz { 0.0 } else { s.corr }) * l, 3.4);
	let mut db = fmin(fmax(beta * lstr, 1.0), fmin(lstr - 2.2, e.b_max));
	if pizz {
		db = (db + 0.5) as i32 as f32; // whole samples: no interpolation loss on a free string
	}
	let dn_t = lstr - db;
	let ib = db as i32;
	let fb = db - ib as f32;
	// A free string (plucked, or ringing after the bow left) decays at t60 exactly: the loss of the
	// corner rounding filters and of the two fractional delays at the fundamental is made up.
	if pizz || pres <= 0.0 {
		let h2 = (1.0 - pole) * (1.0 - pole) / (1.0 - 2.0 * pole * cw0 + pole * pole); // |H(w0)|^2
		let hlin2 = 1.0 - 2.0 * fb * (1.0 - fb) * (1.0 - cw0); // linear interp.
		let dl = dn_t - dn_t as i32 as f32;
		let hl = lagrange(dl);
		let (c2, s2) = (2.0 * cw0 * cw0 - 1.0, 2.0 * sw0 * cw0);
		let (c3, s3) = (c2 * cw0 - s2 * sw0, s2 * cw0 + c2 * sw0);
		let lre = hl[0] + hl[1] * cw0 + hl[2] * c2 + hl[3] * c3;
		let lim = hl[1] * sw0 + hl[2] * s2 + hl[3] * s3;
		let loss = h2 * math::sqrt(fmax(hlin2, 0.25) * fmax(lre * lre + lim * lim, 0.25));
		gl = fmin(gl / fmax(loss, 0.5), 0.9995); // (every reflection stays below 1)
	}
	let gp = gl * (1.0 - pole);

	// bow speed and force (homogeneous: the ratio sets the timbre, the speed the loudness);
	// beyond pressure 1 the bow gets faster (louder, fuller), saturating softly
	let scur = clampf(p[SPEED_CURVE], 0.0, 1.0);
	let over = fmax(pp - 1.0, 0.0);
	let osat = over / (1.0 + over);
	let pe = pn + 0.35 * osat;
	// Loudness is an output gain, not the bow speed: the string always runs at a nominal bow speed
	// (1, or 0 once the bow has left)
	let amp_t = if life_on { pe * (1.0 - scur + scur * pe) * l_lv } else { pe * (1.0 - scur + scur * pe) };
	let amp = if pizz {
		0.0
	} else if pres > 0.0 {
		1.0
	} else {
		0.0
	};
	let acc = fmin(s.acc, 1.0);
	let vb = amp * trem; // (constant while bowing: the accent is force and output gain)
	// bow force: kappa = force/speed*beta, between a minimum that grows towards the bridge and a
	// maximum ~1.1 (above it: raucous, scratchy)
	let bq = math::sqrt(BETA_REF / beta);
	let khi = clampf(p[FORCE_HI], 0.3, 1.6) * fmin(bq * math::sqrt(math::sqrt(bq)), 1.0); // (ref/beta)^1.375
	let kfl = fmin(clampf(p[FORCE_LO], 0.3, 1.6) * bq, khi - 0.1);
	// grit (force_over): beyond pressure 1 the force rises gradually towards the raucous limit and
	// the bow noise grows with it, so scratch fades in instead of switching on
	let grit = clampf(p[FORCE_OVER], 0.0, 2.0) * 0.6 * osat;
	let kap = fmax(
		(kfl + (khi - kfl) * pn * math::sqrt(pn) + fmin(0.4 * grit, fmax(1.25 - khi, 0.0))) * (if life_on { l_kap } else { 1.0 }),
		0.1,
	);
	// the accent firms the bow up towards, never past, the top of the clean (Helmholtz) range
	let of = clampf(1.0 - s.age * (1.0 / ONSET_T), 0.0, 1.0) * clampf(ONSET_TASTO * (bq - 1.0) + 1.0, 0.0, 1.0);
	let kon = kap + fmax(khi * ONSET_KK - kap, 0.0) * of;
	let mut kacc = fmax(fmin(kap + 0.25 * clampf(p[ACC_FORCE], 0.0, 3.0) * acc, fmax(khi * 1.12, kap)), kon);
	{
		// seeded start: the first corner arrives before the bow has built its usual stick force (the
		// seed is the lossless motion): ease the force for the first ~2 periods so that corner
		// releases the slip on time
		let ofe = if s.seeded != 0 { clampf(1.0 - s.age / (2.0 * l * e.inv_sr), 0.0, 1.0) } else { 0.0 };
		kacc *= 1.0 - ONSET_EASE * ofe;
	}
	let accf = kacc / kap;
	let ds = kacc / beta * amp;
	// friction curve width: steep (hysteresis) on long strings, smooth on short ones and near the
	// bridge, smoother still in the top octave; wider for the bass register
	let soft = fmin(fmax((90.0 - l) * 0.02, 0.0), 1.0) * fmin(fmax(fmax((0.2 - beta) * 10.0, (24.0 - l) * 0.125), 0.0), 1.0);
	let soft2 = soft + fmin(fmax((15.0 - l) * 0.3, 0.0), 2.5);
	let cw = FRIC_C * fmax(l * (1.0 / 250.0), 1.0) * amp + FRIC_CD * soft2 * ds + 1e-7;
	// bow noise: jitter of the static friction (on long strings the same jitter shakes the slip
	// timing much more)
	let nz = fmin(
		(clampf(p[ROSIN], 0.0, 0.2) * fmin(200.0 / l, 1.0) + clampf(p[ACC_NOISE], 0.0, 1.0) * acc + 0.15 * grit)
			* (if life_on { l_nz } else { 1.0 }),
		0.9,
	);

	// pizzicato: pluck at a key press, a strike while held, or a new note while held
	if pizz && pres > 0.0 && (onset || new_note || (vp > 0.6 && s.vp_prev <= 0.3)) {
		// (narrower than the bridge segment: the pulse and its inverted reflection would cancel)
		let width = clampf(0.06 / clampf(p[PIZZ_BRIGHT], 0.2, 5.0) * l, fmin(6.0, 0.8 * beta * l), fmin(300.0, 0.8 * beta * l));
		s.pzn = width as i32;
		let dw = 3.14159265 / (if s.pzn > 0 { s.pzn } else { 1 }) as f32; // (no pulse when under a sample)
		s.pzcw = cos_poly(dw);
		s.pzsw = sin_poly(dw);
		s.pzc = 1.0;
		s.pzs = 0.0;
		// plucked velocity pulse: louder with a faster key press; the area grows as width^0.75
		s.pza = (0.35 + 0.65 * fmin(fmax(vp, 0.0) + 0.4 * pres, 1.0)) * 22.0 * math::sqrt(math::sqrt(dw)) / beta * BETA_REF;
	}
	s.pres_prev = pres;
	s.vp_prev = vp;

	// tone shelf above the corner rounding: a light bow (flautando) and the fingerboard are dark, a
	// heavy bow, the bridge (ponticello) and a strike are bright
	let (tlo, thi) = (clampf(p[TONE_LO], 0.0, 3.0), clampf(p[TONE_HI], 0.0, 3.0));
	let shelf = fmin(
		(tlo + (thi - tlo) * (if pizz { 0.6 } else { pn * math::sqrt(pn) }))
			* math::sqrt(bq)
			* (1.0 + 0.5 * osat)
			* (1.0 + clampf(p[ACC_BRIGHT], 0.0, 2.0) * acc),
		4.0,
	);

	// body coefficients (band-passes, transposed direct form II, peak gain = mode gain)
	let mut bc = [BodyCoef::default(); NB];
	{
		let track = clampf(p[BODY_TRACK], 0.0, 1.0);
		let sz = clampf(p[BODY_SIZE], 0.2, 1.5) * fmin(exp2_fast((s.note_body - 55.0) * 0.055 * track), 1.0) * body_shift;
		let (bamt, qs) = (clampf(p[BODY_AMT], 0.0, 2.0), clampf(p[BODY_Q], 0.3, 3.0));
		for (k, b) in bc.iter_mut().enumerate() {
			// the bridge hill scales less with the size
			let f = MODE_F[k] * (if k == NB - 1 { math::sqrt(sz) } else { sz });
			let kk = math::tan0(fmin(e.pi_sr * f, 1.2));
			let kq = kk / (MODE_Q[k] * (if k == NB - 1 { 1.0 } else { qs }));
			let norm = 1.0 / (1.0 + kq + kk * kk);
			let gk = if k == NB - 1 { clampf(p[HILL], 0.0, 3.0) } else { MODE_G[k] * bamt };
			*b = BodyCoef { b0: gk * kq * norm, a1: 2.0 * (kk * kk - 1.0) * norm, a2: (1.0 - kq + kk * kk) * norm };
		}
	}

	// --- string and bow, per sample
	let r = 1.0 / BLOCK as f32;
	if new_note || bow_onset {
		s.dn = dn_t; // a new note: the string at its length at once (a slide glides)
	}
	// Seed: a bowed note starts already in Helmholtz motion. With the slip just ended (the stick
	// phase starts now), the waves written into the two delay lines are sawtooths:
	//   neck   a(t) - a(t - Dn) = v(t),  bridge  b(t) - b(t - Db) = v(t)
	// for the bow-point velocity v = vb in the stick phase and -vb (1-beta)/beta in the slip phase.
	// The bow state starts sticking at the bow speed; the bow then sustains the motion.
	if bow_onset && *seed_budget > 0 && vb > 1e-6 && !dn_t.is_nan() && !db.is_nan() {
		// (the delays include the two corner filters' delay, half each: the loop's period)
		let dbe = db + 0.5 * clampf(dfilt, 0.0, 8.0);
		let ls = fmax(dn_t + dbe + 0.5 * clampf(dfilt, 0.0, 8.0), 4.0);
		let bt = dbe / ls;
		let h = 0.5 * vb / bt;
		let sl = vb / (bt * ls);
		let w0 = s.w;
		// the history the reads can reach: the neck taps up to Dn + 3, the bridge up to Db + 2
		let na = clampf(dn_t + 4.0, 0.0, (NECK_LEN - 1) as f32) as i32;
		let nbr = clampf(db + 3.0, 0.0, (BRIDGE_LEN - 1) as f32) as i32;
		*seed_budget -= na + nbr;
		// a(t0 - k) = -h + sl u, u = time since a's last jump (a jumps at t0): k, wrapped into (0, Ls]
		let mut u = 0.0f32;
		for k in 1..=na {
			u += 1.0;
			if u > ls {
				u -= ls;
			}
			nbuf[(w0.wrapping_sub(k as u32) & NECK_MASK) as usize] = -h + sl * u;
		}
		// b(t0 - k) = -h + sl (Ls - u), u = k - Dbe wrapped into (0, Ls] (b jumped at t0 - Dbe)
		u = -dbe;
		while u <= 0.0 {
			u += ls; // (at most one pass: Dbe < Ls)
		}
		for k in 1..=nbr {
			u += 1.0;
			if u > ls {
				u -= ls;
			}
			bbuf[(w0.wrapping_sub(k as u32) & BRIDGE_MASK) as usize] = -h + sl * (ls - u);
		}
		s.y = gl * (-h + sl * (db - (ib + 1) as f32 + 1.0));
		s.yn = -h + sl * (dn_t as i32 + 1) as f32;
		s.ydc = 0.0;
		s.slip = 0;
		s.xprev = 0.0;
		s.cnt = 0;
		s.vb = vb;
		s.ds = ds;
		s.cw = cw;
		s.nz = nz;
		s.hp = 0.0;
	}
	let (dvb, dds, dcw, dnz) = ((vb - s.vb) * r, (ds - s.ds) * r, (cw - s.cw) * r, (nz - s.nz) * r);
	let ddn = (dn_t - s.dn) * r;
	// Lagrange coefficients: with the delay moving less than ~0.8 samples in the block the taps stay
	// put for the block and the coefficients are ramped linearly between their values at the first
	// and last sample
	let lramp = (dn_t - s.dn).abs() < 0.8;
	let ilr = (0.5 * (s.dn + dn_t)) as i32;
	let (mut lh, mut ldh) = ([0.0f32; 4], [0.0f32; 4]);
	{
		let ha = lagrange(s.dn + ddn - ilr as f32);
		let hb = lagrange(dn_t - ilr as f32);
		let rr = 1.0 / (BLOCK - 1) as f32;
		for k in 0..4 {
			ldh[k] = (hb[k] - ha[k]) * rr;
			lh[k] = ha[k] - ldh[k];
		}
	}
	// onsets closer than 0.8 L to the last one are ignored (extra slips); periods between
	// floor(0.93 L) and ceil(1.08 L) are measured (both neighbours of a fractional period)
	let (cmin, clo, chi) = ((0.8 * l) as i32, (0.93 * l) as i32, (1.08 * l) as i32 + 1);
	// DC reflection -0.999: (almost) rigid. Released, the leftover DC drains faster (for the
	// gating); slewed over ~60 ms so bow bouncing doesn't click
	s.dcr += e.st.dc * ((if pres > 0.0 { 0.999 } else { 0.5 }) - s.dcr);
	let dcg = gl - s.dcr;
	// dynamics: the output gain follows the pressure (bowed) and holds after a release
	let gtarget = if pizz {
		1.0
	} else if pres > 0.0 {
		amp_t * (1.0 + 0.3 * acc)
	} else {
		s.gout
	};
	if bow_onset {
		s.gout = 0.0;
	}
	let dgn = (gtarget - s.gout) * r;
	let k = Loop {
		dvb,
		dds,
		dcw,
		dnz,
		ddn,
		lramp,
		ilr,
		lh,
		ldh,
		ib,
		fb,
		gp,
		pole,
		polen,
		polen1: 1.0 - polen,
		dcg,
		dck: e.dc_k,
		cmin,
		clo,
		chi,
		dgn,
		pza: s.pza,
		pzcw: s.pzcw,
		pzsw: s.pzsw,
	};
	// The delay slots: the neck writes at w & NECK_MASK, its (block constant, lramp) Lagrange taps
	// read at (w - ilr + 1 .. w - ilr - 2) & NECK_MASK; the bridge writes at w & BRIDGE_MASK and
	// reads at (w - ib, w - ib - 1) & BRIDGE_MASK; w rises by one per sample. When none of them wraps
	// around its buffer's end in this block (most blocks), the loop addresses the same slots as
	// plain indices (the same reads and writes in the same order: identical results).
	let w = s.w;
	let (cn, cb) = ((w & NECK_MASK) as i32, (w & BRIDGE_MASK) as i32);
	let nlo = (w.wrapping_sub((ilr + 2) as u32) & NECK_MASK) as i32;
	let blo = (w.wrapping_sub((ib + 1) as u32) & BRIDGE_MASK) as i32;
	let bk = BLOCK as i32;
	let fast = lramp
		&& cn + bk <= NECK_LEN as i32
		&& cb + bk <= BRIDGE_LEN as i32
		&& nlo + (bk - 1) + 3 < NECK_LEN as i32
		&& blo + (bk - 1) + 1 < BRIDGE_LEN as i32;
	let slots = (cn, cb, nlo - cn, blo - cb);
	let lo = match (fast, pizz) {
		(true, false) => run_string::<true, false>(s, &k, slots, nbuf, bbuf, sb),
		(false, false) => run_string::<false, false>(s, &k, slots, nbuf, bbuf, sb),
		(true, true) => run_string::<true, true>(s, &k, slots, nbuf, bbuf, sb),
		(false, true) => run_string::<false, true>(s, &k, slots, nbuf, bbuf, sb),
	};
	let mut peak = lo.peak;
	if !pizz && lo.tn > 0 && kap * accf < 1.3 {
		// not in raucous motion
		let kad = fmin(0.25, l * e.inv_sr * 25.0); // per period: T / 40 ms
		s.corr = fmin(fmax(s.corr + kad * (lo.tsum as f32 - lo.tn as f32 * l) / l, -0.02), 0.04);
	}

	// --- body, per sample. The output is scaled with beta so the bow position is a timbre control
	// rather than a loudness one (the string velocity grows as 1/beta)
	{
		let gain = 5.0 * clampf(p[GAIN], 0.0, 4.0) * beta;
		let dir = clampf(p[DIRECT], 0.0, 2.0);
		let hk = e.hp_k;
		let (mut hp, mut ts, mut sh) = (s.hp, s.ts, s.shelf);
		let (dsh, tk) = ((shelf - sh) * r, e.ts_k);
		let mut q = s.bd;
		let mut opeak = 0.0f32;
		for x in sb.iter_mut() {
			let xdc = *x - hp;
			hp += hk * xdc;
			// tone: high shelf above ~1.3 kHz
			ts += tk * (xdc - ts);
			sh += dsh;
			let xin = ts + sh * (xdc - ts);
			// band-passes: y = b0 x + s1, s1 = s2 - a1 y, s2 = -b0 x - a2 y
			let mut acc_o = dir * xin;
			for (b, qk) in bc.iter().zip(q.iter_mut()) {
				let bx = b.b0 * xin;
				let yk = bx + qk[0];
				qk[0] = qk[1] - b.a1 * yk;
				qk[1] = -bx - b.a2 * yk;
				acc_o += yk;
			}
			let o = gain * acc_o;
			*x = o;
			opeak = fmax(opeak, o.abs());
		}
		s.hp = hp;
		s.ts = ts;
		s.shelf = sh;
		s.bd = q;
		peak = fmax(peak, opeak);
	}

	// --- safety: non-finite or runaway state resets the voice (cannot happen in normal operation)
	let bd = &s.bd;
	if bad(s.y + s.ydc + s.yn, 1e3)
		|| bad(s.hp + s.ts + bd[0][0] + bd[1][0] + bd[2][0] + bd[3][0] + bd[4][0], 1e4)
		|| bad(peak, 1e3)
		|| bad(s.pzc + s.pzs, 4.0)
	{
		reset_voice(s);
		return;
	}
	for (o, x) in out.iter_mut().zip(sb.iter()) {
		*o += *x;
	}
	// --- gating: idle once released and the whole loop has decayed
	if pres <= 0.0 && peak < 1e-5 && s.pzn == 0 {
		// -100 dB re full level
		s.quiet += 1;
		if s.quiet * BLOCK as i32 > l as i32 + 2 * BLOCK as i32 {
			s.active = 0;
		}
	} else {
		s.quiet = 0;
	}
}

impl Bowed {
	/// every voice, the strings, the section and the instrument's state as init() leaves them:
	/// silence (the parameters, their smoothed copy, the section's level and the preset are the
	/// sound's, kept)
	fn silence(&mut self) {
		self.shake = 1.0;
		self.g = INSTRUMENT_AT_REST;
		self.ew = 0;
		self.e_ph = [0.0, 0.43];
		self.e_d = [600.0, 600.0];
		// SAFETY: the host's bulk region, the engine's until the next init
		unsafe { (*self.bulk).ens.fill(0.0) };
		for (v, (c, s)) in self.vc.iter_mut().zip(self.vs.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			*s = VOICE_ZERO;
			s.seed = 0x9e37_79b9u32.wrapping_mul(v as u32 + 1);
			s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
			s.note_body = 69.0;
			s.dn = 100.0;
			s.corr = 0.003;
			s.dcr = 0.999;
			s.vib_ph = 0.137 * v as f32 - (0.137 * v as f32) as i32 as f32;
			reset_voice(s);
		}
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name).
	/// Sounding voices continue with it: they glide in through the smoothed copy; when silent it
	/// switches at once.
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		if !self.vs.iter().any(|s| s.active != 0) {
			self.ps = self.p;
			self.e_lvl = clampf(self.p[ENS], 0.0, 1.5);
		}
	}
	/// section: two more players read from a delay of the mix, each with its own slow delay wander
	/// (pitch wander = the delay's slope) and timing offset
	fn process_section(&mut self, output: &mut [f32; BLOCK]) {
		// SAFETY: the host's bulk region (init)
		let ens = unsafe { &mut (*self.bulk).ens };
		let p = &self.ps;
		// the level follows the smoothed copy (its glide), a ramp across the block
		let target = clampf(p[ENS], 0.0, 1.5);
		let lvl0 = self.e_lvl;
		self.e_lvl = target;
		let mut w = self.ew;
		if lvl0 < 1e-4 && target <= 0.0 {
			// solo: keep the delay line filled, nothing else
			for (n, o) in output.iter().enumerate() {
				ens[(w.wrapping_add(n as u32) & ENS_MASK) as usize] = *o;
			}
			self.ew = w.wrapping_add(BLOCK as u32);
			return;
		}
		// delay wander: d(t) = base + A sin(2 pi f t), pitch deviation ~ 1731 * 2 pi f A / sr cents
		const HZ: [f32; 2] = [0.37, 0.53];
		const BASE_K: [f32; 2] = [0.6, 1.15];
		let (mut dd, mut d0) = ([0.0f32; 2], [0.0f32; 2]);
		for k in 0..2 {
			self.e_ph[k] += HZ[k] * self.block_dt;
			self.e_ph[k] -= self.e_ph[k] as i32 as f32;
			let a = clampf(p[ENS_DETUNE], 0.0, 25.0) * self.sr / (1731.0 * 6.2831853 * HZ[k]);
			let base = clampf(p[ENS_SPREAD], 2.0, 25.0) * 0.001 * self.sr * BASE_K[k];
			let d = clampf(base + fmin(a, base - 4.0) * sin_turn(self.e_ph[k]), 4.0, self.ens_max);
			d0[k] = self.e_d[k];
			dd[k] = (d - d0[k]) * (1.0 / BLOCK as f32);
			self.e_d[k] = d;
		}
		let dl = (self.e_lvl - lvl0) * (1.0 / BLOCK as f32);
		let mut lvl = lvl0;
		for o in output.iter_mut() {
			let x = *o;
			ens[(w & ENS_MASK) as usize] = x;
			let mut sum = 0.0f32;
			for k in 0..2 {
				d0[k] += dd[k];
				let id = d0[k] as i32;
				let fr = d0[k] - id as f32;
				let a = ens[(w.wrapping_sub(id as u32) & ENS_MASK) as usize];
				let b = ens[(w.wrapping_sub(id as u32).wrapping_sub(1) & ENS_MASK) as usize];
				sum += a + fr * (b - a);
			}
			lvl += dl;
			// players add up partly incoherently: x (1 + 0.6 lvl) keeps the level about constant
			*o = (x + 0.7 * lvl * sum) / (1.0 + 0.6 * lvl);
			w = w.wrapping_add(1);
		}
		self.ew = w;
	}
}

// SAFETY: plain data (numbers, arrays and structs of them, raw pointers): zeroed memory is a value
unsafe impl Engine for Bowed {
	const INFO: EngineInfo = EngineInfo {
		name: c"bowed",
		title: Some(c"Bowed Strings"),
		short_name: c"bowed",
		summary: c"bowed strings: friction-driven waveguide strings, modal body, section (9 presets)",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::ACCEL | input::SPIN | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 2.0,
		cost: 100.0,
		led: 0x400000,
		mono: MonoFamily::Glide, // (a finger slides on the string)
		heroes: heroes([c"force_hi", c"pos", c"rosin", c"bright", c"body_amt", c"damp", c"vibrato", c"ensemble"]),
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// (init() leaves the strings' lines to the blocks after it: a voice's are cleared before it
	// plays, one silent voice's a block; so the stream region's bytes after init are what they were,
	// and the sound is as over zeros)
	type Stream = StreamMemory;
	type Bulk = BulkMemory;

	// (the regions are the host's, valid until the next init: the Engine contract)
	#[allow(clippy::not_unsafe_ptr_arg_deref)]
	fn init(&mut self, stream: *mut StreamMemory, bulk: *mut BulkMemory, sample_rate: i32, voices: usize) {
		self.stream = stream;
		self.bulk = bulk;
		self.sr = sample_rate as f32;
		self.inv_sr = 1.0 / self.sr;
		self.block_dt = BLOCK as f32 / self.sr;
		self.st = Steps::at(r48(self.sr));
		let x48 = self.sr / 48000.0;
		(self.l_max, self.b_max, self.ens_max) = (delay_max(NECK48, 8, x48), delay_max(BRIDGE48, 4, x48), delay_max(ENS48, 4, x48));
		self.c_period = self.sr / 8.1757989156;
		self.two_pi_sr = 6.2831853 / self.sr;
		self.pi_sr = 3.14159265 / self.sr;
		self.hp_k = 6.2831853 * 25.0 / self.sr; // DC blocker, 25 Hz
		self.dc_k = 6.2831853 * 4.0 / self.sr; // loss filter DC path, 4 Hz
		self.ts_k = 6.2831853 * 1300.0 / self.sr; // tone shelf corner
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
		// smooth the parameters towards the set values (live edits glide in ~20 ms); the values that
		// reshape the string's motion (force window, bow position, corner rounding) and the body size
		// move slower (~150 ms). A glide arrives (params.h glide_param); pizz switches.
		for (i, ((ps, &pt), d)) in self.ps.iter_mut().zip(&self.p).zip(&PARAMS).enumerate() {
			let slow = i == FORCE_LO || i == FORCE_HI || i == POS || i == BRIGHT || i == BODY_SIZE;
			*ps = glide_value(*ps, pt, if slow { self.st.glide_slow } else { self.st.glide }, (d.max - d.min) * self.st.r48);
		}
		self.ps[PIZZ] = if self.p[PIZZ] >= 0.5 { 1.0 } else { 0.0 };
		*output = [0.0; BLOCK];
		// shaking the instrument moves the bow: speed modulation, strong shakes reverse it (tremolo)
		let acc_abs = clampf(self.g.motion.accel_g, 0.0, 4.0);
		self.shake += self.st.shake * (acc_abs - self.shake);
		if bad(self.shake, 10.0) {
			self.shake = 1.0;
		}
		let trem = 1.0 - clampf(self.ps[TREM], 0.0, 2.0) * fmin(fmax(self.shake - 1.08, 0.0), 1.4);
		// rotation shifts the body resonances
		let sp = &self.g.motion.spin;
		let rot = clampf(sp[0] + sp[1] + sp[2], -1.0, 1.0);
		let body_shift = exp2_fast(clampf(self.ps[BODY_ROT], -2.0, 2.0) * rot);
		self.seed_budget = SEED_BUDGET;
		let ctx = Ctx {
			p: &self.ps,
			st: self.st,
			block_dt: self.block_dt,
			l_max: self.l_max,
			b_max: self.b_max,
			c_period: self.c_period,
			two_pi_sr: self.two_pi_sr,
			pi_sr: self.pi_sr,
			inv_sr: self.inv_sr,
			dc_k: self.dc_k,
			hp_k: self.hp_k,
			ts_k: self.ts_k,
			sustain: self.g.sustain,
		};
		// SAFETY: the host's stream region (init)
		let st = unsafe { &mut *self.stream };
		let nv = self.nvoices;
		for ((s, c), (neck, bridge)) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]).zip(st.neck.iter_mut().zip(st.bridge.iter_mut())) {
			process_voice(s, c, &ctx, trem, body_shift, &mut self.seed_budget, neck, bridge, &mut self.sbuf, output);
		}
		// one silent voice's lines cleared a block (reset_voice leaves them), so a voice that wakes
		// finds them clear and no block clears them all
		if let Some(v) = self.vs[..nv].iter().position(|s| !s.clean) {
			clear_lines(&mut self.vs[v], &mut st.neck[v], &mut st.bridge[v]);
		}
		self.process_section(output);
		// safety soft limiter: linear up to 4, then smoothly towards 8 (C1 at the knee)
		for o in output.iter_mut() {
			let mut x = *o;
			if x.is_nan() {
				x = 0.0;
			}
			let a = fmax(x.abs() - 4.0, 0.0) * 0.25;
			// (below the knee, a = 0, the expression is exactly x * 1 / 1 = x: the division is skipped)
			*o = if a > 0.0 { x * (1.0 + 2.0 * a) / ((1.0 + a) * (1.0 + a)) } else { x };
		}
		if bad(self.e_d[0] + self.e_d[1] + self.e_lvl, 1e5) {
			// (cannot happen) reset the section
			self.e_d = [600.0, 600.0];
			self.e_lvl = 0.0;
			// SAFETY: the host's bulk region (init)
			unsafe { (*self.bulk).ens.fill(0.0) };
		}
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
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Bowed, "bowed");
awva_component::nsc_component!(Bowed, awva_bowed_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Bowed, awva_bowed_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Bowed, awva_bowed_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Bowed, awva_bowed_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_bowed_embedded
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

	/// the shake follows in the same time at every rate (the per-block steps given at 48 kHz:
	/// step48)
	#[test]
	fn the_shake_follows_in_the_same_time_at_every_rate() {
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the regions
			let mut e: std::boxed::Box<Bowed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, rate, 1);
			let mut g = INSTRUMENT_AT_REST;
			g.motion.accel_g = 3.0;
			let mut out = [0.0f32; BLOCK];
			let s0 = e.shake;
			for _ in 0..3 {
				e.process(&[NOTE_AT_REST], &g, &mut out);
			}
			-3.0 * BLOCK as f32 / rate as f32 / ((3.0 - e.shake) / (3.0 - s0)).ln()
		};
		let t48 = tau(48000);
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// a pitch beyond the strings' range plays as the range's end (18 or 116), held: no new note on
	/// every block (a pizzicato re-plucked at the block rate, a bowed note's age and life redrawn)
	#[test]
	fn a_pitch_out_of_range_holds_as_the_range_end() {
		let play = |preset: i32, pitch: f32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the regions
			let mut e: std::boxed::Box<Bowed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(preset);
			let mut c = NOTE_AT_REST;
			(c.pitch, c.velocity, c.gate, c.starts) = (pitch, 0.7, 1, 1);
			let mut out = std::vec::Vec::new();
			let mut buf = [0.0f32; BLOCK];
			for b in 0..750 {
				let p = (b as f32 * 0.05).min(0.8);
				(c.pressure_rate, c.pressure) = (p - c.pressure, p);
				e.process(&[c], &INSTRUMENT_AT_REST, &mut buf);
				out.extend_from_slice(&buf);
			}
			out
		};
		for preset in 0..NUM_PRESETS as i32 {
			for (out, end) in [(10.0, 18.0), (125.0, 116.0)] {
				let (a, b) = (play(preset, out), play(preset, end));
				assert!(b.iter().any(|x| *x != 0.0), "preset {preset}, pitch {end}: sounds");
				let first = a.iter().zip(&b).position(|(x, y)| x.to_bits() != y.to_bits());
				assert!(first.is_none(), "preset {preset}: pitch {out} differs from {end} at sample {first:?}");
			}
		}
	}

	/// A new note is the host's count of the notes started on the voice moving
	/// (NoteControls::starts), never the pitch: a held note slid two semitones a block, up an octave
	/// and back, keeps its age (the vibrato's delay, the onset's force) and its life's draws, as a
	/// slower slide does; a new note half a semitone from a ringing one, or at its pitch, starts
	/// afresh (both redrawn).
	#[test]
	fn a_new_note_is_the_count_not_the_pitch() {
		for preset in 0..NUM_PRESETS as i32 {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the regions
			let mut e: std::boxed::Box<Bowed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(preset);
			(e.p[LIFE], e.ps[LIFE]) = (1.0, 1.0);
			let mut c = NOTE_AT_REST;
			(c.pitch, c.velocity, c.gate, c.starts, c.pressure, c.pressure_rate) = (50.0, 0.7, 1, 1, 0.7, 0.5);
			let mut out = [0.0f32; BLOCK];
			let mut block = |e: &mut Bowed, c: &mut NoteControls| {
				e.process(&[*c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				let s = &e.vs[0];
				(s.age, [s.lkf, s.ltau, s.lnn])
			};
			for _ in 0..300 {
				block(&mut e, &mut c);
			}
			let (mut age, draws) = block(&mut e, &mut c);
			for k in 0..24 {
				c.pitch += if k < 12 { 2.0 } else { -2.0 };
				let (a, d) = block(&mut e, &mut c);
				assert!(a > age, "preset {preset}: the slide's block {k} started a new note (age {a} after {age})");
				assert_eq!(d, draws, "preset {preset}: the slide's block {k} redrew the life");
				age = a;
			}
			let mut prev = draws;
			for pitch in [50.5, 50.5] {
				(c.pitch, c.starts) = (pitch, c.starts.wrapping_add(1));
				let (a, d) = block(&mut e, &mut c);
				assert!(a <= e.block_dt, "preset {preset}: a new note at {pitch} kept the age {a}");
				assert_ne!(d, prev, "preset {preset}: a new note at {pitch} kept the life's draws");
				prev = d;
			}
		}
	}

	/// A switch to the engine clears no string line in init (the board's block budget): a voice
	/// clears its own when it plays, and the blocks after init one silent voice's each; so the engine
	/// plays the same bits over a stream region another engine left (bytes of 0x5a, a NaN's) as over
	/// zeros, ten notes at once in the first block too
	#[test]
	fn init_leaves_the_lines_to_the_blocks_and_plays_as_over_zeros() {
		for preset in 0..NUM_PRESETS as i32 {
			let play = |fill: u8| {
				// SAFETY: plain data, zeroed is a value (the Engine contract); the regions of any bytes
				let mut e: std::boxed::Box<Bowed> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				// SAFETY: plain f32 data: any bytes are a value
				unsafe {
					core::ptr::write_bytes(&mut *stream as *mut StreamMemory, fill, 1);
					core::ptr::write_bytes(&mut *bulk as *mut BulkMemory, fill, 1);
				}
				e.init(&mut *stream, &mut *bulk, 48000, MAX_VOICES);
				e.set_preset(preset);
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
