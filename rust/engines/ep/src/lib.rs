// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! ep: physically inspired electric piano (Rhodes first, Wurlitzer and friends as presets).
//!
//! Per voice:
//!   tine     four damped modal resonators (coupled form, exact frequency, stable for any decay):
//!              0 tine fundamental, with a two-stage decay (fast "prompt" part after the strike,
//!                then the long tonebar-fed sustain)
//!              1 tonebar partner: the coupled tine + tonebar pair splits into two normal modes a
//!                cent or two apart, heard as a slow bloom / waver of the sustain
//!              2 the tine's second bending mode (inharmonic, ~7x): the "bell", kept modest
//!              3 the third mode (~19x): a short attack tick
//!   hammer   a velocity impulse into the modes at the strike (displacement starts at 0, no click).
//!            The neoprene tip's contact time shortens with velocity and hardness; the upper modes
//!            are weighted by the contact pulse spectrum, so harder strikes ring brighter.
//!   pickup   the Rhodes magnetic pickup: flux through the coil as a function of the tine tip
//!            position, a Lorentzian bump  phi(u) = 1/(1+u^2),  u = drive * x - align. Small tine
//!            motion stays almost linear (round, pure); a hard strike swings the tip across the
//!            pole piece and the curve's asymmetry turns it into harmonics and bark. align is the
//!            tine's offset from the pole (0.58 = inflection, sweetest; > 0.8 barky; < 0.5 hollow,
//!            octave-ish). The Wurlitzer's electrostatic pickup is a biased soft clip instead
//!            (square, nasal); "wurli" morphs between the two. The output is normalised by the
//!            pickup's small-signal slope, so align/drive change the timbre, not the soft level.
//!   damper   on release a felt damper engages (smoothed, stronger on the upper modes); the
//!            pedal lifts it (sustain pedal).
//! Master: body EQ (band-pass boost/cut), amp grit (asymmetric soft clip), tone low-pass, DC
//! blocker, soft safety ceiling at 4.0 (full scale at the usual x0.25 output volume). Optional
//! tape wobble (wow + flutter) on all voices.
//!
//! Playing:
//!   strike (pressure_rate at key-down)  velocity: soft = warm and round, hard = bright, barking
//!   pressure while holding              digging in adds a little pickup drive (bark); and, from a
//!                                       light hold (0.35) to full pressure, per note: swell (the
//!                                       tine's decay slows, with firm pressure it swells back up),
//!                                       the note's own vibrato (pvib) and tremolo (ptrem) at modhz
//!   timbre                              pickup alignment: below 0 = sweeter/rounder, above 0 =
//!                                       barkier; and bright: above 0 the tine's 2nd and 3rd
//!                                       harmonics, at any level of the note, below 0 a low-pass
//!                                       towards 2.5 times the note
//!   release / pedal                     damper; pedal 0..1 is a sustain pedal (fully lifted at 0.8)
//!   repeated strikes                    lifting a held key a little and striking again re-strikes
//!   life (a dial)                       micro-randomness, never a vibrato or tremolo: every strike a
//!                                       little different (velocity, hardness, bell / tick, decay,
//!                                       pickup alignment, a start pitch offset of a few cents that
//!                                       settles), a tiny broadband pitch and pickup (brightness)
//!                                       flicker, each voice its own
//!
//! Cost: the per-sample loop is 43 instructions per voice-sample (30 FP, 1 division, all in
//! registers; 49 for the Wurlitzer curve, 67 with 2 divisions while morphing between the two),
//! coefficients once per block. The expression adds per voice-sample: tremolo 2, the brightening
//! harmonics 6, the darkening low-pass 5 instructions, each only while on; at their 0 the loops
//! are as without them. No libm, no doubles. Per-voice NaN/energy guard, energy cap, slewed
//! frequency-ratio parameters, master ceiling.
#![no_std]
// (the constants as the model was tuned: 3.1415927 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, PresetTuning, Tuning};
use awva_component::dsp::{
	BLOCK, BandTop, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoteControls, ParamDesc, ParamKind, ParamText,
	SvfCoef, blocks48, glide_value, input,
	math::{self, clamp as clampr, fmax},
	r48, step48, svf_from_g, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, Heroes, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
/// modes per voice
const NM: usize = 4;

/// the factory presets (presets/ep: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

// --- sound design parameters (the live parameters, in their order)
// hammer
/// hammer hardness (shorter contact -> brighter, more bell/tick)
const HARD: usize = 0;
/// velocity sensitivity: vel = (pressure_rate - 0.02) * vsens
const VSENS: usize = 1;
/// dynamic range: amplitude = vel * ((1 - dyn) + dyn * vel)
const DYN: usize = 2;
// tine
/// T60 of the fundamental at C4 (s)
const DECAY: usize = 3;
/// decay keytracking: T60 ~ 2^(-(note-60)/12 * dkey)
const DKEY: usize = 4;
/// amount of the fast initial decay (0..1, about 0..20 dB in the first 0.3 s)
const PROMPT: usize = 5;
/// level of the 2nd tine mode (relative displacement at a medium strike)
const BELL: usize = 6;
/// its frequency ratio
const BRATIO: usize = 7;
/// its T60 at C4 (s)
const BDECAY: usize = 8;
/// level of the 3rd tine mode (attack tick)
const TICK: usize = 9;
/// its frequency ratio
const TRATIO: usize = 10;
// tonebar
/// level of the tonebar partner mode
const BEAT: usize = 11;
/// its detune (cents): bloom / waver speed
const BCENTS: usize = 12;
// pickup
/// tine offset from the pole piece (0.58 sweet, > 0.8 bark, < 0.5 hollow)
const ALIGN: usize = 13;
/// timbre -> align depth
const TILT: usize = 14;
/// tine displacement into the pickup (more = more bark at the same velocity)
const DRIVE: usize = 15;
/// pressure while holding -> extra drive
const DIG: usize = 16;
/// 0 magnetic (Rhodes) .. 1 electrostatic (Wurlitzer) pickup curve
const WURLI: usize = 17;
// damper
/// damper strength (0 = no dampers)
const DAMPER: usize = 18;
// amp
/// output level
const GAIN: usize = 19;
/// amp drive 0..1
const GRIT: usize = 20;
/// amp/speaker low-pass (Hz)
const TONE: usize = 21;
/// body EQ centre (Hz)
const BODYHZ: usize = 22;
/// body EQ gain (-0.9 cut .. 2 boost)
const BODY: usize = 23;
// mod
/// tape wow + flutter depth (cents)
const WOBBLE: usize = 24;
/// micro-randomness (0 = none)
const LIFE: usize = 25;
// expression while holding (each 0 = off: the engine as without it)
/// pressure -> sustain: the fundamental's decay slows, and with firm pressure swells back up
const SWELL: usize = 26;
/// pressure -> the note's own vibrato depth (cents at full pressure)
const PVIB: usize = 27;
/// pressure -> the note's own tremolo depth (0..1 at full pressure)
const PTREM: usize = 28;
/// rate of the per-note vibrato and tremolo (Hz)
const MODHZ: usize = 29;
/// timbre -> the note's brightness: above 0 its 2nd and 3rd harmonics, below 0 a low-pass
const BRIGHT: usize = 30;
const NUM_PARAMS: usize = 31;

// --- constants
/// upper modes fade out between these (at 48 kHz; BandTop brings them under a lower rate's max_hz)
const F_HI0: f32 = 14000.0;
const F_HI1: f32 = 19000.0;
/// pressure_rate re-striking a held (re-armed) key
const STRIKE_THR: f32 = 0.15;
/// below this key pressure the damper starts to touch
const DAMP_PRES: f32 = 0.06;
/// strike fires at the pressure_rate peak, at most 2 blocks (of 48 kHz) later
const ARM_BLOCKS: i32 = 2;
/// fade-out of a sounding voice a new note takes over (2 ms: blocks of 48 kHz)
const FADE_BLOCKS: i32 = 3;
/// softest note (a very slow press still sounds)
const VEL_MIN: f32 = 0.06;
/// extra decay rate (1/s) of the prompt stage at prompt = 1
const PROMPT_SIG: f32 = 7.0;
/// prompt stage time constant at C4 (s)
const PROMPT_TAU: f32 = 0.3;
/// damper decay rate (1/s, T60 0.17 s) at C4, damper = 1
const DAMP_SIG: f32 = 40.0;
/// pressure -> drive: up to +60 % at dig = 1
const DIG_MAX: f32 = 0.6;
/// f0 * contact time at vel 0 is HAMMER_C * 1.5 / hard
const HAMMER_C: f32 = 0.25;
/// f0 * contact time of the reference strike (vel 0.6)
const U_REF: f32 = 0.225;
/// soft cap on the mode energy (sum |z|^2) of a voice
const ENERGY_CAP: f32 = 12.0;
/// above this (or NaN) the voice is reset
const ENERGY_BAD: f32 = 1e4;
/// a voice below this goes idle (about -110 dB)
const GATE_ENERGY: f32 = 1e-11;
// expression while holding: the amount is the smoothed pressure from EXPR_P0 (a light hold: none) to 1
const EXPR_P0: f32 = 0.35;
/// swell = 1, full pressure: the fundamental decays 10x slower
const SWELL_HOLD: f32 = 0.9;
/// its growth rate (1/s, at most 17 dB/s) when it swells back up
const SWELL_SIG: f32 = 2.0;
/// ... towards this share of the strike's energy (-3 dB)
const SWELL_LVL: f32 = 0.5;
/// bright = 1, timbre +1: the tine's 2nd harmonic at -6 dB of its fundamental
const BRIGHT_H2: f32 = 0.5;
/// ... and its 3rd at -10 dB, at any level of the note
const BRIGHT_H3: f32 = 0.3;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
/// the live parameters, in their order (their defaults: the default preset's)
const DESCS: [ParamDesc; NUM_PARAMS] = [
	d(c"hard", c"hammer", 0.3, 3.0, param_text::HARD),
	d(c"vsens", c"hammer", 0.5, 4.0, param_text::VSENS),
	d(c"dyn", c"hammer", 0.0, 1.0, param_text::DYN),
	d(c"decay", c"tine", 0.2, 30.0, param_text::DECAY),
	d(c"dkey", c"tine", 0.0, 1.5, param_text::DKEY),
	d(c"prompt", c"tine", 0.0, 1.0, param_text::PROMPT),
	d(c"bell", c"tine", 0.0, 2.0, param_text::BELL),
	d(c"bratio", c"tine", 2.0, 16.0, param_text::BRATIO),
	d(c"bdecay", c"tine", 0.05, 5.0, param_text::BDECAY),
	d(c"tick", c"tine", 0.0, 1.5, param_text::TICK),
	d(c"tratio", c"tine", 6.0, 30.0, param_text::TRATIO),
	d(c"beat", c"tonebar", 0.0, 0.5, param_text::BEAT),
	d(c"bcents", c"tonebar", 0.0, 25.0, param_text::BCENTS),
	d(c"align", c"pickup", 0.3, 1.6, param_text::ALIGN),
	d(c"tilt", c"pickup", 0.0, 0.6, param_text::TILT),
	d(c"drive", c"pickup", 0.2, 4.0, param_text::DRIVE),
	d(c"dig", c"pickup", 0.0, 1.0, param_text::DIG),
	d(c"wurli", c"pickup", 0.0, 1.0, param_text::WURLI),
	d(c"damper", c"damper", 0.0, 3.0, param_text::DAMPER),
	d(c"gain", c"amp", 0.0, 8.0, param_text::GAIN),
	d(c"grit", c"amp", 0.0, 1.0, param_text::GRIT),
	d(c"tone", c"amp", 800.0, 16000.0, param_text::TONE),
	d(c"bodyhz", c"amp", 60.0, 4000.0, param_text::BODYHZ),
	d(c"body", c"amp", -0.9, 2.0, param_text::BODY),
	d(c"wobble", c"mod", 0.0, 40.0, param_text::WOBBLE),
	d(c"life", c"mod", 0.0, 1.0, param_text::LIFE),
	d(c"swell", c"expression", 0.0, 1.0, param_text::SWELL),
	d(c"pvib", c"expression", 0.0, 50.0, param_text::PVIB),
	d(c"ptrem", c"expression", 0.0, 1.0, param_text::PTREM),
	d(c"modhz", c"expression", 0.5, 12.0, param_text::MODHZ),
	d(c"bright", c"expression", 0.0, 1.0, param_text::BRIGHT),
];
/// every factory preset's values, read from its file at compile time
static FACTORY: [[f32; NUM_PARAMS]; NUM_PRESETS] = FACTORY_VALUES;
const FACTORY_VALUES: [[f32; NUM_PARAMS]; NUM_PRESETS] =
	awva_component::factory::factories::<NUM_PARAMS, NUM_PRESETS>(&presets::FILES, &presets::NAMES, &DESCS);
const PARAMS: [ParamDesc; NUM_PARAMS] = awva_component::factory::with_defaults(DESCS, &FACTORY_VALUES[DEFAULT_PRESET]);
const fn heroes(h: [&'static CStr; 8]) -> Heroes {
	[Some(h[0]), Some(h[1]), Some(h[2]), Some(h[3]), Some(h[4]), Some(h[5]), Some(h[6]), Some(h[7])]
}
/// the presets whose character lives elsewhere have heroes of their own
const PRESET_HEROES: [(&CStr, Heroes); 1] =
	[(c"wurli", heroes([c"wurli", c"hard", c"decay", c"drive", c"grit", c"tone", c"wobble", c"dyn"]))];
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
	/// mode states; im is the displacement
	re: [f32; NM],
	im: [f32; NM],
	/// rotation coefficients of the last block (r cos w, r sin w)
	cc: [f32; NM],
	ss: [f32; NM],
	/// smoothed per-sample decay of each mode
	a: [f32; NM],
	/// prompt-stage envelope (1 at the strike)
	pk: f32,
	/// smoothed damper engagement 0..1
	damp: f32,
	/// smoothed timbre and pressure
	ty: f32,
	ps: f32,
	/// pickup values at the end of the last block
	p_d: f32,
	p_a: f32,
	p_b: f32,
	p_p0: f32,
	p_ng: f32,
	p_w: f32,
	/// pressure_rate peak while arming
	vpk: f32,
	/// pressure peak since the strike
	ppk: f32,
	/// the host's count of notes started on the voice, as of the last block (NoteControls::starts)
	starts: u32,
	/// blocks until the armed strike fires (0: none)
	arm: i32,
	/// a held key may strike again
	rearm: i32,
	held_prev: i32,
	active: i32,
	/// pickup interpolation starts from this block's values
	fresh: i32,
	/// blocks left of the fade-out of a stolen voice
	fade: i32,
	// life: per strike (start pitch offset, decaying; velocity, hardness, bell / tick, decay
	// factors; alignment offset) and flicker noises (pitch fast / slow, alignment)
	lpo: f32,
	lva: f32,
	lhd: f32,
	lbt: f32,
	ldc: f32,
	lal: f32,
	lnf: f32,
	lns: f32,
	lna: f32,
	lrng: u32,
	// expression: the strike's energy of the fundamental pair (swell's target), the per-note
	// vibrato / tremolo phase, the tremolo gain and the darkening blend at the end of the last
	// block, the darkening low-pass's state and coefficient, the brightening harmonics' coefficients
	e01: f32,
	mph: f32,
	tg: f32,
	bg: f32,
	blp: f32,
	bc: f32,
	hk: [f32; 3],
	/// the voice's expression isn't neutral (it ramps back after its parameters go to 0)
	xact: i32,
}

// SAFETY: plain data (numbers and arrays of them): zeroed memory is a value
const VOICE_ZERO: VoiceState = unsafe { core::mem::zeroed() };

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Ep {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	st: Steps,
	p: [f32; NUM_PARAMS],
	sr: f32,
	inv_sr: f32,
	w_hz: f32,
	top: BandTop,
	block_dt: f32,
	// master
	body_c: SvfCoef,
	tone_c: SvfCoef,
	b1: f32,
	b2: f32,
	t1: f32,
	t2: f32,
	dc: f32,
	dc_c: f32,
	grit_l: f32,
	grit_il: f32,
	grit_b: f32,
	grit_sb: f32,
	// tape wobble
	wph1: f32,
	wph2: f32,
	wob: f32,
	// frequency-ratio parameters, slewed so live writes glide instead of jumping partials
	sm_beat: f32,
	sm_boct: f32,
	sm_bratio: f32,
	sm_tratio: f32,
	/// an expression parameter is on (this block)
	xon: i32,
	out: [f32; BLOCK],
	mix: [f32; BLOCK],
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
	let mut x = 6.2831853 * p - 3.1415927;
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
/// soft clipper: x - 4/27 x^3 on |x| <= 1.5, +-1 beyond (C1, slope 1 at 0)
#[inline(always)]
fn sat(x: f32) -> f32 {
	let x = clampr(x, -1.5, 1.5);
	x * (1.0 - 0.148148148 * x * x)
}
/// electrostatic pickup curve: tanh Pade x(27+x^2)/(27+9x^2), +-1 at |x| >= 3 (C1)
#[inline(always)]
fn wcurve(x: f32) -> f32 {
	let x = clampr(x, -3.0, 3.0);
	let x2 = x * x;
	x * (27.0 + x2) / (27.0 + 9.0 * x2)
}
fn wslope(x: f32) -> f32 {
	let x = clampr(x, -3.0, 3.0);
	let x2 = x * x;
	let d = 27.0 + 9.0 * x2;
	((27.0 + 3.0 * x2) * d - (27.0 + x2) * 18.0 * x2) / (d * d)
}
/// hammer contact spectrum weight of a mode at f * contact time u (smooth low-pass)
fn hammer_w(u: f32) -> f32 {
	let u2 = u * u;
	1.0 / (1.0 + u2 * (4.0 + u2))
}
/// level of a mode with frequency ratio relative to the reference strike, soft-limited to 3x (a
/// very hard hammer cannot make the upper modes louder without bound)
fn hammer_rel(ratio: f32, u1: f32) -> f32 {
	let h = hammer_w(ratio * u1) / hammer_w(ratio * U_REF);
	3.0 * h / (h + 2.0)
}

fn reset_voice(s: &mut VoiceState) {
	s.re = [0.0; NM];
	s.im = [0.0; NM];
	s.cc = [0.0; NM];
	s.ss = [0.0; NM];
	s.a = [0.0; NM];
	s.pk = 0.0;
	s.damp = 0.0;
	s.fresh = 1;
	s.fade = 0;
	s.active = 0;
	s.e01 = 0.0;
	s.mph = 0.0;
	s.tg = 1.0;
	s.bg = 0.0;
	s.blp = 0.0;
	s.hk = [0.0; 3];
	s.xact = 0;
}

/// targets of the slewed frequency-ratio values: beat, boct, bratio, tratio
fn ratio_targets(p: &[f32; NUM_PARAMS]) -> (f32, f32, f32, f32) {
	let beat = clampr(p[BEAT], 0.0, 1.0);
	let boct = clampr(p[BCENTS], 0.0, 50.0) * (1.0 / 1200.0) / (1.0 + beat);
	(beat, boct, clampr(p[BRATIO], 1.5, 30.0), clampr(p[TRATIO], 2.0, 40.0))
}

/// pickup values for alignment a and drive scale
#[derive(Clone, Copy)]
struct Pick {
	d: f32,
	a: f32,
	b: f32,
	p0: f32,
	ng: f32,
	w: f32,
}
fn pickup_vals(p: &[f32; NUM_PARAMS], a: f32, dig_gain: f32, reg: f32, rs_reg: f32) -> Pick {
	let w = clampr(p[WURLI], 0.0, 1.0);
	let b = 0.9 * (a - 0.45); // Wurlitzer bias from the same alignment
	let d0 = clampr(p[DRIVE], 0.05, 8.0) * reg;
	let d = d0 * dig_gain;
	let rh = 1.0 / (1.0 + a * a);
	let slr = 2.0 * a * rh * rh; // phi'(-a), > 0.25 for a in [0.3, 1.6]
	let p0 = rh + w * (wcurve(b) - rh);
	let sl = slr + w * (wslope(b) - slr);
	// small-signal gain: gain * x * reg^(1/4) (lower notes a little louder, as on the real thing)
	let ng = clampr(p[GAIN], 0.0, 10.0) * rs_reg / (d0 * fmax(sl, 0.1));
	Pick { d, a, b, p0, ng, w }
}
fn last_pick(s: &VoiceState) -> Pick {
	Pick { d: s.p_d, a: s.p_a, b: s.p_b, p0: s.p_p0, ng: s.p_ng, w: s.p_w }
}

/// the modes and the pickup over one block; returns the sum of the output. H: plus the brightening
/// harmonics of the fundamental mode z0 = r0 + i q0 (s.hk): its 2nd, |z0| sin 2th = 2 r0 q0 / |z0|,
/// and its 3rd, |z0| sin 3th = q0 (3 - 4 q0^2 / |z0|^2), so their level follows the note's at any
/// loudness. MODE 0: magnetic only, 1: electrostatic only, 2: both (morph)
#[inline(always)]
fn render<const MODE: u8, const H: bool>(s: &mut VoiceState, p0: &Pick, p1: &Pick, out: &mut [f32; BLOCK]) -> f32 {
	let [mut r0, mut r1, mut r2, mut r3] = s.re;
	let [mut q0, mut q1, mut q2, mut q3] = s.im;
	let [c0, c1, c2, c3] = s.cc;
	let [s0, s1, s2, s3] = s.ss;
	let ib = 1.0 / BLOCK as f32;
	let (mut dd, mut aa, mut bb, mut pp0, mut ng, mut ww) = (p0.d, p0.a, p0.b, p0.p0, p0.ng, p0.w);
	let (d_d, d_a, d_b) = ((p1.d - dd) * ib, (p1.a - aa) * ib, (p1.b - bb) * ib);
	let (d_p0, d_ng, d_w) = ((p1.p0 - pp0) * ib, (p1.ng - ng) * ib, (p1.w - ww) * ib);
	let (h2, h3, h33) = if H { (s.hk[0], s.hk[1], s.hk[2]) } else { (0.0, 0.0, 0.0) };
	let mut sum = 0.0f32;
	for o in out.iter_mut() {
		let (t0, t1) = (c0 * r0 - s0 * q0, c1 * r1 - s1 * q1);
		let (t2, t3) = (c2 * r2 - s2 * q2, c3 * r3 - s3 * q3);
		q0 = s0 * r0 + c0 * q0;
		q1 = s1 * r1 + c1 * q1;
		q2 = s2 * r2 + c2 * q2;
		q3 = s3 * r3 + c3 * q3;
		r0 = t0;
		r1 = t1;
		r2 = t2;
		r3 = t3;
		dd += d_d;
		pp0 += d_p0;
		ng += d_ng;
		let x = (q0 + q1) + (q2 + q3);
		let xd = dd * x;
		let phi = if MODE == 0 {
			aa += d_a;
			let u = xd - aa;
			1.0 / (1.0 + u * u)
		} else if MODE == 1 {
			bb += d_b;
			wcurve(xd + bb)
		} else {
			aa += d_a;
			bb += d_b;
			ww += d_w;
			let u = xd - aa;
			let rh = 1.0 / (1.0 + u * u);
			rh + ww * (wcurve(xd + bb) - rh)
		};
		let mut y = (phi - pp0) * ng;
		if H {
			y += r0 * q0 * h2 + q0 * (h3 - h33 * (q0 * q0));
		}
		*o = y;
		sum += y;
	}
	s.re = [r0, r1, r2, r3];
	s.im = [q0, q1, q2, q3];
	sum
}

fn render_any(s: &mut VoiceState, p0: &Pick, p1: &Pick, out: &mut [f32; BLOCK], h: bool) -> f32 {
	if h {
		if p0.w <= 0.0 && p1.w <= 0.0 {
			return render::<0, true>(s, p0, p1, out);
		}
		if p0.w >= 1.0 && p1.w >= 1.0 {
			return render::<1, true>(s, p0, p1, out);
		}
		return render::<2, true>(s, p0, p1, out);
	}
	if p0.w <= 0.0 && p1.w <= 0.0 {
		return render::<0, false>(s, p0, p1, out);
	}
	if p0.w >= 1.0 && p1.w >= 1.0 {
		return render::<1, false>(s, p0, p1, out);
	}
	render::<2, false>(s, p0, p1, out)
}

/// a voice's block into the mix with its expression gains: tremolo t (and darkening: a blend m
/// towards lp, a one-pole low-pass with coefficient c), each ramped from the last block's value to
/// this one's (s.tg, s.bg)
#[inline(always)]
fn mix_expr<const DARK: bool>(s: &mut VoiceState, out: &[f32; BLOCK], mix: &mut [f32; BLOCK], t1: f32, m1: f32, c: f32) {
	let ib = 1.0 / BLOCK as f32;
	let (mut t, mut m, mut lp) = (s.tg, s.bg, s.blp);
	let (dt, dm) = ((t1 - t) * ib, (m1 - m) * ib);
	for (mx, &o) in mix.iter_mut().zip(out) {
		t += dt;
		let mut y = o;
		if DARK {
			m += dm;
			lp += c * (y - lp);
			y += m * (lp - y);
		}
		*mx += t * y;
	}
	s.tg = t1;
	s.bg = m1;
	if DARK {
		s.blp = if lp.abs() > 1e-20 { lp } else { 0.0 };
	}
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// a note's timbre and pressure, its damper
	timbre: f32,
	pressure: f32,
	damper: f32,
	/// the wobble's depth, the frequency ratios' glide (~30 ms); r48: a glide's least step is a
	/// share of the range per block of 48 kHz
	wobble: f32,
	ratios: f32,
	r48: f32,
	/// blocks: a strike's arming window, a taken voice's fade (ARM_BLOCKS, FADE_BLOCKS at 48 kHz)
	arm: i32,
	fade: i32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			timbre: step48(0.08, r48),
			pressure: step48(0.05, r48),
			damper: step48(0.1, r48),
			wobble: step48(0.2, r48),
			ratios: step48(0.02, r48),
			r48,
			arm: blocks48(ARM_BLOCKS, r48),
			fade: blocks48(FADE_BLOCKS, r48),
		}
	}
}

struct Ctx<'a> {
	p: &'a [f32; NUM_PARAMS],
	st: Steps,
	xon: bool,
	block_dt: f32,
	inv_sr: f32,
	w_hz: f32,
	top: BandTop,
	wob: f32,
	sustain: f32,
	sm_beat: f32,
	sm_boct: f32,
	sm_bratio: f32,
	sm_tratio: f32,
}

fn process_voice(s: &mut VoiceState, c: &NoteControls, e: &Ctx, out: &mut [f32; BLOCK], mix: &mut [f32; BLOCK]) {
	let pp = e.p;
	let pres = clampr(c.pressure, 0.0, 1.5);
	let held = pres > 0.0;
	let vp = clampr(c.pressure_rate, -1.0, 1.5);
	let note = clampr(c.pitch, 0.0, 135.0);
	// a new note (the host's count moved on: NoteControls::starts), also at the same pitch or on a
	// voice still ringing; a pitch moving with the same count is the note bent or slid, however far
	let new_note = c.starts != s.starts;
	s.starts = c.starts;

	// --- key events and strike arming ------------------------------------------------------------
	let keydown = held && (s.held_prev == 0 || new_note);
	s.held_prev = held as i32;
	let mut fire = false;
	if keydown {
		s.arm = e.st.arm;
		s.vpk = vp;
		s.rearm = 0;
		s.ppk = pres;
	} else if held {
		// a clear lift (below 60 % of the held pressure, or a fast lift) re-arms the hammer, so
		// digging in never re-strikes but a quick lift-and-press repeats the note
		s.ppk = fmax(s.ppk, pres);
		if vp < -0.12 || pres < 0.6 * s.ppk {
			s.rearm = 1;
		}
		if s.arm > 0 {
			let peak_passed = s.vpk > 0.05 && vp < 0.75 * s.vpk;
			s.vpk = fmax(s.vpk, vp);
			s.arm -= 1;
			if s.arm <= 0 || peak_passed {
				fire = true;
				s.arm = 0;
			}
		} else if s.rearm != 0 && vp > STRIKE_THR {
			s.arm = e.st.arm;
			s.vpk = vp;
			s.rearm = 0;
			s.ppk = pres;
		}
	} else {
		if s.arm > 0 {
			// a tap shorter than the arming window
			fire = true;
			s.arm = 0;
		}
		s.rearm = 1;
	}

	// --- new note on a sounding voice: fade the old note out over its fade (2 ms) with its old
	// pitch, then start fresh; a strike arriving meanwhile waits for the end of the fade ----------
	if new_note && s.active != 0 && s.fade == 0 {
		s.fade = e.st.fade;
	}
	if s.fade > 0 {
		let pk = last_pick(s);
		let h = s.xact != 0 && s.hk[0] != 0.0;
		render_any(s, &pk, &pk, out, h);
		let j = e.st.fade - s.fade;
		let r = 1.0 / (e.st.fade * BLOCK as i32) as f32;
		if s.xact != 0 && (s.tg != 1.0 || s.bg != 0.0) {
			// the old note keeps its expression as it was
			for (n, o) in out.iter_mut().enumerate() {
				let g = 1.0 - (j * BLOCK as i32 + n as i32 + 1) as f32 * r;
				*o *= g * g * (3.0 - 2.0 * g);
			}
			let (tg, bg, bc) = (s.tg, s.bg, s.bc);
			if bg != 0.0 {
				mix_expr::<true>(s, out, mix, tg, bg, bc);
			} else {
				mix_expr::<false>(s, out, mix, tg, 0.0, 0.0);
			}
		} else {
			for (n, (mx, &o)) in mix.iter_mut().zip(out.iter()).enumerate() {
				let g = 1.0 - (j * BLOCK as i32 + n as i32 + 1) as f32 * r;
				*mx += o * (g * g * (3.0 - 2.0 * g));
			}
		}
		s.fade -= 1;
		if s.fade == 0 {
			reset_voice(s);
		}
		if fire {
			s.arm = 1; // fire after the fade
		}
		return;
	}
	if new_note {
		reset_voice(s);
	}

	// --- block-rate control values ---------------------------------------------------------------
	let by = clampr(c.timbre, -1.0, 1.0);
	if fire && s.active == 0 {
		s.ty = by;
		s.ps = pres;
		s.mph = 0.0;
	}
	s.ty += e.st.timbre * (by - s.ty);
	s.ps += e.st.pressure * (pres - s.ps);
	let dn = note - 60.0;
	// expression while holding: its amount, 0 at a light hold (EXPR_P0) .. 1 at full pressure; the
	// note's own vibrato (sine) and tremolo (a dip from full level, 1 - cos) both go with its square
	let xon = e.xon || s.xact != 0;
	let (mut xp, mut xp2, mut pvib, mut ptrem) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
	let (mut lfo_s, mut lfo_c) = (0.0f32, 1.0f32);
	if xon {
		xp = clampr((s.ps - EXPR_P0) * (1.0 / (1.0 - EXPR_P0)), 0.0, 1.0);
		xp2 = xp * xp;
		pvib = clampr(pp[PVIB], 0.0, 50.0);
		ptrem = clampr(pp[PTREM], 0.0, 1.0);
	}
	if pvib > 0.0 || ptrem > 0.0 {
		s.mph += clampr(pp[MODHZ], 0.5, 12.0) * e.block_dt;
		if s.mph >= 1.0 {
			s.mph -= 1.0;
		}
		lfo_s = sin_turn(s.mph);
		lfo_c = sin_turn(if s.mph < 0.75 { s.mph + 0.25 } else { s.mph - 0.75 });
	}
	// life (micro-randomness): every strike draws its own small offsets (start pitch +-3 cents x
	// life, settling in ~0.1 s; velocity +-5%, hardness +-10%, bell and tick +-15%, decay +-8%,
	// alignment +-0.03); one-pole noise flicker of unit spread: pitch (~10 ms and ~300 ms, ~1 cent
	// rms at life 1), alignment (~80 ms, +-0.01). Off (life 0): the voice as without it.
	let life = clampr(pp[LIFE], 0.0, 1.0);
	let life_on = life > 0.0;
	let (mut l_cents, mut l_al, mut l_va, mut l_hd, mut l_bt, mut l_dc) = (0.0f32, 0.0f32, 1.0f32, 1.0f32, 1.0f32, 1.0f32);
	if life_on {
		let mut r = s.lrng;
		let mut rnd = || {
			r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			r as i32 as f32 * 4.656613e-10
		};
		if fire {
			s.lpo = 3.0 * rnd();
			s.lva = 1.0 + 0.05 * rnd();
			s.lhd = 1.0 + 0.1 * rnd();
			s.lbt = 1.0 + 0.15 * rnd();
			s.ldc = 1.0 + 0.08 * rnd();
			s.lal = 0.03 * rnd();
		}
		let dt = e.block_dt;
		s.lpo *= 1.0 - dt * 10.0;
		let mut flick = |x: &mut f32, tc: f32| {
			let k = if dt / tc < 1.0 { dt / tc } else { 1.0 };
			*x = clampr(*x + k * (1.732 * awva_component::dsp::math::sqrt(2.0 / k) * rnd() - *x), -3.0, 3.0);
		};
		flick(&mut s.lnf, 0.01);
		flick(&mut s.lns, 0.3);
		flick(&mut s.lna, 0.08);
		s.lrng = r;
		l_cents = life * (s.lpo + 0.8 * s.lnf + 0.6 * s.lns);
		l_al = life * (s.lal + 0.01 * s.lna);
		l_va = 1.0 + life * (s.lva - 1.0);
		l_hd = 1.0 + life * (s.lhd - 1.0);
		l_bt = 1.0 + life * (s.lbt - 1.0);
		l_dc = 1.0 + life * (s.ldc - 1.0);
	}
	let mut nt = if life_on { note + e.wob + 0.01 * l_cents } else { note + e.wob };
	if pvib > 0.0 {
		nt += 0.01 * pvib * xp2 * lfo_s;
	}
	let f0 = 440.0 * math::exp2((nt - 69.0) * (1.0 / 12.0));
	// tonebar pair: the fundamental and its partner are split around the note, weighted by their
	// levels, so the perceived pitch (the level-weighted mean) is the note itself
	let (beat, boct) = (e.sm_beat, e.sm_boct);
	let ratio: [f32; NM] = [math::exp2(-beat * boct), math::exp2(boct), e.sm_bratio, e.sm_tratio];
	let mut fade = [0.0f32; NM];
	for (f, r) in fade.iter_mut().zip(&ratio) {
		*f = e.top.level(f0 * *r);
	}

	// --- strike: velocity impulse into the modes ---------------------------------------------------
	if fire {
		if s.active == 0 {
			reset_voice(s);
		}
		let vel = clampr(if life_on { (s.vpk - 0.02) * pp[VSENS] * l_va } else { (s.vpk - 0.02) * pp[VSENS] }, VEL_MIN, 1.0);
		let dyn_ = clampr(pp[DYN], 0.0, 1.0);
		let va = vel * ((1.0 - dyn_) + dyn_ * vel);
		let hard = clampr(if life_on { pp[HARD] * l_hd } else { pp[HARD] }, 0.1, 5.0);
		let u1 = HAMMER_C * (1.5 - vel) / hard; // f0 * contact time
		let regb = clampr(math::exp2(dn * (1.0 / 24.0)), 0.5, 1.8); // more bell up high
		let amp: [f32; NM] = [
			va,
			va * beat,
			va * clampr(if life_on { pp[BELL] * l_bt } else { pp[BELL] }, 0.0, 3.0) * regb * hammer_rel(ratio[2], u1),
			va * clampr(if life_on { pp[TICK] * l_bt } else { pp[TICK] }, 0.0, 3.0) * hammer_rel(ratio[3], u1),
		];
		// a hammer hitting a ringing tine stops part of its motion first
		let keep = 1.0 - 0.55 * vel;
		for k in 0..NM {
			s.re[k] = s.re[k] * keep + amp[k] * fade[k];
			s.im[k] *= keep;
		}
		s.e01 = s.re[0] * s.re[0] + s.im[0] * s.im[0] + s.re[1] * s.re[1] + s.im[1] * s.im[1];
		s.pk = 1.0;
		s.active = 1;
	}
	if s.active == 0 {
		return;
	}

	// --- decays and rotations -------------------------------------------------------------------
	let lift = clampr((e.sustain - 0.2) * (1.0 / 0.6), 0.0, 1.0);
	// damper: fully on when released, starts touching below DAMP_PRES (a slow lift damps gradually)
	let dtarget = (1.0 - lift) * (1.0 - lift) * clampr(1.0 - pres * (1.0 / DAMP_PRES), 0.0, 1.0);
	s.damp += e.st.damper * (dtarget - s.damp);
	if !(s.damp > 1e-6) {
		s.damp = 0.0;
	}
	let kdec = math::exp2(-dn * (1.0 / 12.0) * clampr(pp[DKEY], 0.0, 2.0));
	let t0 = clampr(if life_on { pp[DECAY] * l_dc } else { pp[DECAY] }, 0.05, 60.0) * kdec;
	let tb = clampr(pp[BDECAY], 0.02, 10.0) * math::exp2(-dn * (0.8 / 12.0));
	// prompt stage: decays with PROMPT_TAU (shorter for higher notes)
	let ptau = PROMPT_TAU * clampr(math::exp2(-dn * (1.0 / 24.0)), 0.3, 3.0);
	s.pk *= 1.0 - e.block_dt / ptau;
	if !(s.pk > 1e-6) {
		s.pk = 0.0;
	}
	let sd = DAMP_SIG * clampr(pp[DAMPER], 0.0, 5.0) * clampr(math::exp2(dn * (1.0 / 30.0)), 0.35, 2.5) * s.damp;
	let mut sig = [0.0f32; NM];
	sig[0] = 6.9077553 / t0 + clampr(pp[PROMPT], 0.0, 1.0) * PROMPT_SIG * s.pk + sd;
	sig[1] = sig[0]; // same decay: the pair's level ratio (and so the perceived pitch) stays put
	sig[2] = 6.9077553 / tb + 1.5 * sd;
	sig[3] = 6.9077553 / (0.15 * tb) + 2.0 * sd;
	// swell: pressure slows the tine's own decay (the fundamental pair's, not the prompt stage
	// after the strike, nor the bell or tick); past 30 % of it the pair swells back up, gently,
	// towards SWELL_LVL of the strike's energy
	let swell = if xon { clampr(pp[SWELL], 0.0, 1.0) } else { 0.0 };
	let mut a_lo = 0.0f32;
	if swell > 0.0 {
		let hold = swell * xp;
		let mut s0 = sig[0] - SWELL_HOLD * hold * (6.9077553 / t0);
		let gx = clampr((hold - 0.3) * (1.0 / 0.7), 0.0, 1.0);
		if gx > 0.0 && s.e01 > 1e-12 {
			let m01 = s.re[0] * s.re[0] + s.im[0] * s.im[0] + s.re[1] * s.re[1] + s.im[1] * s.im[1];
			let room = 1.0 - m01 / (SWELL_LVL * s.e01);
			if room > 0.0 {
				s0 -= SWELL_SIG * gx * room;
			}
		}
		sig[0] = s0;
		sig[1] = s0;
		a_lo = -SWELL_SIG * e.inv_sr;
	}
	for k in 0..NM {
		if !(fade[k] > 0.0) {
			// above the band: mode off
			s.re[k] = 0.0;
			s.im[k] = 0.0;
			s.cc[k] = 0.0;
			s.ss[k] = 0.0;
			s.a[k] = 0.0;
			continue;
		}
		let wk = f0 * ratio[k] * e.w_hz;
		let (mut cw, mut sw) = if wk > 1.5707963 {
			let x = 3.1415927 - wk;
			(-cos_poly(x), sin_poly(x))
		} else {
			(cos_poly(wk), sin_poly(wk))
		};
		let gn = 1.5 - 0.5 * (cw * cw + sw * sw);
		cw *= gn;
		sw *= gn;
		let at = clampr(sig[k] * e.inv_sr, a_lo, 0.05);
		let a = if fire || s.fresh != 0 { at } else { s.a[k] + 0.3 * (at - s.a[k]) };
		s.a[k] = a;
		let r = 1.0 + a * (-1.0 + a * (0.5 - a * (1.0 / 6.0))); // exp(-a)
		s.cc[k] = r * cw;
		s.ss[k] = r * sw;
	}

	// --- pickup ---------------------------------------------------------------------------------
	let a = clampr(
		if life_on { pp[ALIGN] + clampr(pp[TILT], 0.0, 1.0) * s.ty + l_al } else { pp[ALIGN] + clampr(pp[TILT], 0.0, 1.0) * s.ty },
		0.3,
		1.6,
	);
	let dg = 1.0 + DIG_MAX * clampr(pp[DIG], 0.0, 1.0) * clampr((s.ps - 0.45) * (1.0 / 0.55), 0.0, 1.0);
	let reg = clampr(math::exp2(-(note - 64.0) * (1.0 / 30.0)), 0.4, 1.5);
	let rs_reg = rsqrt_fast(rsqrt_fast(reg)); // reg^(1/4)
	let p1 = pickup_vals(pp, a, dg, reg, rs_reg);
	let p0 = if s.fresh != 0 { p1 } else { last_pick(s) };
	s.fresh = 0;
	// brightness, timbre above 0: the fundamental mode's 2nd and 3rd harmonics, scaled to the
	// pickup's small-signal gain (gain reg^(1/4) dig), so at any level of the note
	let bright = if xon { clampr(pp[BRIGHT], 0.0, 1.0) } else { 0.0 };
	let bup = bright * fmax(s.ty, 0.0);
	if xon {
		s.hk = [0.0; 3]; // (else they are 0: s.xact)
	}
	if bup > 0.0 {
		let m00 = s.re[0] * s.re[0] + s.im[0] * s.im[0];
		if m00 > 1e-20 {
			let iz = rsqrt_fast(m00);
			let gh = bup * clampr(pp[GAIN], 0.0, 10.0) * rs_reg * dg;
			s.hk[0] = 2.0 * BRIGHT_H2 * gh * iz;
			s.hk[1] = 3.0 * BRIGHT_H3 * gh;
			s.hk[2] = 4.0 * BRIGHT_H3 * gh * iz * iz;
		}
	}
	let h = xon && s.hk[0] != 0.0;
	let sum = render_any(s, &p0, &p1, out, h);
	s.p_d = p1.d;
	s.p_a = p1.a;
	s.p_b = p1.b;
	s.p_p0 = p1.p0;
	s.p_ng = p1.ng;
	s.p_w = p1.w;

	// --- guard, energy cap, gating ----------------------------------------------------------------
	let mut energy = 0.0f32;
	for (re, im) in s.re.iter_mut().zip(s.im.iter_mut()) {
		let m2 = *re * *re + *im * *im;
		if m2 < 1e-24 {
			// before denormals
			*re = 0.0;
			*im = 0.0;
		}
		energy += m2;
	}
	if !(energy < ENERGY_BAD) || !(sum.abs() < 1e5) {
		// NaN, Inf or runaway: drop and reset
		reset_voice(s);
		return;
	}
	if energy > ENERGY_CAP {
		let gsc = 3.4641016 * rsqrt_fast(energy); // sqrt(ENERGY_CAP / energy)
		for (re, im) in s.re.iter_mut().zip(s.im.iter_mut()) {
			*re *= gsc;
			*im *= gsc;
		}
	}
	// tremolo, and darkening (timbre below 0: a blend towards a low-pass at 2.5 times the note,
	// 200 Hz .. 5 kHz), ramped over the block; at their 0 the plain sum
	let m1 = bright * fmax(-s.ty, 0.0);
	let dark_on = xon && (m1 > 0.0 || s.bg != 0.0);
	let trem_on = xon && (ptrem > 0.0 || s.tg != 1.0);
	if dark_on || trem_on {
		let t1 = 1.0 - ptrem * xp2 * (0.5 - 0.5 * lfo_c);
		if dark_on {
			let w = 6.2831853 * clampr(2.5 * f0, 200.0, 5000.0) * e.inv_sr;
			s.bc = w / (1.0 + w);
			let bc = s.bc;
			mix_expr::<true>(s, out, mix, t1, m1, bc);
		} else {
			mix_expr::<false>(s, out, mix, t1, 0.0, 0.0);
		}
	} else {
		for (mx, &o) in mix.iter_mut().zip(out.iter()) {
			*mx += o;
		}
	}
	if xon {
		s.xact = (s.tg != 1.0 || s.bg != 0.0 || s.hk[0] != 0.0) as i32;
	}
	if energy < GATE_ENERGY && s.arm == 0 {
		reset_voice(s);
	}
}

impl Ep {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.b1 = 0.0;
		self.b2 = 0.0;
		self.t1 = 0.0;
		self.t2 = 0.0;
		self.dc = 0.0;
		self.wph1 = 0.0;
		self.wph2 = 0.37;
		self.wob = 0.0;
		self.g = INSTRUMENT_AT_REST;
		self.out = [0.0; BLOCK];
		self.mix = [0.0; BLOCK];
		for (v, (c, s)) in self.vc.iter_mut().zip(self.vs.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			*s = VOICE_ZERO;
			reset_voice(s);
			s.arm = 0;
			s.rearm = 1;
			s.held_prev = 0;
			s.vpk = 0.0;
			s.ppk = 0.0;
			s.ty = 0.0;
			s.ps = 0.0;
			s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
			s.lva = 1.0;
			s.lhd = 1.0;
			s.lbt = 1.0;
			s.ldc = 1.0;
		}
	}
	/// derived master values (filters, grit); called after any parameter change
	fn derive(&mut self) {
		let ft = clampr(self.p[TONE], 200.0, 0.4 * self.sr);
		self.tone_c = svf_from_g(math::tan(3.14159265 * ft * self.inv_sr), 0.707);
		let fb = clampr(self.p[BODYHZ], 30.0, 0.4 * self.sr);
		self.body_c = svf_from_g(math::tan(3.14159265 * fb * self.inv_sr), 0.9);
		let gr = clampr(self.p[GRIT], 0.0, 1.0);
		self.grit_l = 6.0 - 5.1 * gr; // soft clip ceiling: 6 (clean) .. 0.9 (gritty)
		self.grit_il = 1.0 / self.grit_l;
		self.grit_b = 0.25 * gr; // asymmetry (even harmonics) grows with grit
		self.grit_sb = sat(self.grit_b);
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.derive();
		(self.sm_beat, self.sm_boct, self.sm_bratio, self.sm_tratio) = ratio_targets(&self.p);
	}
}

// SAFETY: plain data (numbers, arrays and structs of them): zeroed memory is a value
unsafe impl Engine for Ep {
	const INFO: EngineInfo = EngineInfo {
		name: c"ep",
		title: Some(c"Electric Piano"),
		short_name: c"ep",
		summary: c"electric pianos: modal tines and reeds, pickups, damper (14 presets)",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 3.0,
		// 14300 a block / 320; measured 44.6 (neosoul 14265, the worst preset, its expression on)
		cost: 44.6875,
		led: 0x280040,
		mono: MonoFamily::Struck, // (a struck note can't slide: the new key strikes)
		heroes: heroes([c"hard", c"decay", c"bell", c"tick", c"drive", c"grit", c"tone", c"wobble"]),
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// the pianet's reed is nearly a sine with an inharmonic bell (6.3 times the note) a dozen dB
	// below it on the low notes: a period read off the wave locks onto that mix, so the tuning check
	// measures the fundamental itself (a spectral peak), which the model sets exactly
	const CONFORMANCE: Conformance = Conformance {
		preset_tuning: &[PresetTuning {
			preset: c"pianet",
			tuning: Tuning {
				cents: 2.0,
				partial: 1.0,
				why: Some(c"a reed nearly sinusoidal with an inharmonic bell at 6.3x: the fundamental is the note"),
				..Tuning::DEFAULT
			},
		}],
		..Conformance::DEFAULT
	};
	type Stream = ();
	type Bulk = ();

	fn init(&mut self, _stream: *mut (), _bulk: *mut (), sample_rate: i32, voices: usize) {
		self.sr = sample_rate as f32;
		self.inv_sr = 1.0 / self.sr;
		self.st = Steps::at(r48(self.sr));
		self.w_hz = 6.2831853 / self.sr;
		self.top = BandTop::new(F_HI0, F_HI1, self.sr);
		self.block_dt = BLOCK as f32 / self.sr;
		self.dc_c = 6.2831853 * 8.0 / self.sr; // 8 Hz DC blocker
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
		// tape wobble: wow ~0.55 Hz + flutter ~6.3 Hz (semitones), shared by all voices like a tape
		let wd = clampr(self.p[WOBBLE], 0.0, 100.0) * 0.01;
		self.wph1 += 0.55 * self.block_dt;
		if self.wph1 >= 1.0 {
			self.wph1 -= 1.0;
		}
		self.wph2 += 6.3 * self.block_dt;
		if self.wph2 >= 1.0 {
			self.wph2 -= 1.0;
		}
		let wt = wd * (0.8 * sin_turn(self.wph1) + 0.2 * sin_turn(self.wph2));
		self.wob += self.st.wobble * (wt - self.wob); // smooth, so depth changes never jump the pitch
		if !(self.wob.abs() < 2.0) {
			self.wob = 0.0;
		}
		// ~30 ms glide of the frequency-ratio parameters; it arrives (glide_value, over the ranges
		// ratio_targets clamps them to)
		let (tb, to, tbr, ttr) = ratio_targets(&self.p);
		let (k, r) = (self.st.ratios, self.st.r48);
		self.sm_beat = glide_value(self.sm_beat, tb, k, r);
		self.sm_boct = glide_value(self.sm_boct, to, k, 50.0 / 1200.0 * r);
		self.sm_bratio = glide_value(self.sm_bratio, tbr, k, (30.0 - 1.5) * r);
		self.sm_tratio = glide_value(self.sm_tratio, ttr, k, (40.0 - 2.0) * r);

		self.xon = (self.p[SWELL] > 0.0 || self.p[PVIB] > 0.0 || self.p[PTREM] > 0.0 || self.p[BRIGHT] > 0.0) as i32;
		self.mix = [0.0; BLOCK];
		let ctx = Ctx {
			p: &self.p,
			xon: self.xon != 0,
			block_dt: self.block_dt,
			st: self.st,
			inv_sr: self.inv_sr,
			w_hz: self.w_hz,
			top: self.top,
			wob: self.wob,
			sustain: self.g.sustain,
			sm_beat: self.sm_beat,
			sm_boct: self.sm_boct,
			sm_bratio: self.sm_bratio,
			sm_tratio: self.sm_tratio,
		};
		let nv = self.nvoices;
		for (s, c) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]) {
			process_voice(s, c, &ctx, &mut self.out, &mut self.mix);
		}

		// master: body EQ -> amp grit -> tone low-pass -> DC blocker -> safety ceiling
		let body = clampr(self.p[BODY], -0.95, 3.0);
		let (bc, tc) = (self.body_c, self.tone_c);
		let kb = body * bc.k; // k * v1 is the unity-peak band-pass
		let (l, il, gb, gsb) = (self.grit_l, self.grit_il, self.grit_b, self.grit_sb);
		let (mut b1, mut b2, mut t1, mut t2, mut dc) = (self.b1, self.b2, self.t1, self.t2, self.dc);
		let dcc = self.dc_c;
		for (o, &m) in output.iter_mut().zip(&self.mix) {
			let mut x = m;
			let (v1, _) = svf_tick(x, &mut b1, &mut b2, &bc);
			x += kb * v1;
			x = l * (sat(x * il + gb) - gsb);
			let (_, w2) = svf_tick(x, &mut t1, &mut t2, &tc);
			dc += dcc * (w2 - dc);
			*o = 4.0 * sat((w2 - dc) * (1.0 / 4.0));
		}
		let st = b1.abs() + b2.abs() + t1.abs() + t2.abs() + dc.abs();
		if !(st < 1e4) {
			// never expected: reset the master filters and mute this block
			b1 = 0.0;
			b2 = 0.0;
			t1 = 0.0;
			t2 = 0.0;
			dc = 0.0;
			*output = [0.0; BLOCK];
		}
		self.b1 = b1;
		self.b2 = b2;
		self.t1 = t1;
		self.t2 = t2;
		self.dc = dc;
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
		self.derive();
	}
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Ep, "ep");
awva_component::nsc_component!(Ep, awva_ep_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Ep, awva_ep_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Ep, awva_ep_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Ep, awva_ep_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_ep_embedded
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

	/// a frequency ratio's edit glides in the same time at every rate (the per-block steps given at
	/// 48 kHz: step48)
	#[test]
	fn a_ratio_glides_in_the_same_time_at_every_rate() {
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract)
			let mut e: std::boxed::Box<Ep> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), core::ptr::null_mut(), rate, 1);
			let (a, b) = (e.sm_bratio, if e.sm_bratio < 9.0 { 15.0 } else { 3.0 }); // (bratio: 2 .. 16)
			assert!(e.set_param(BRATIO, b));
			let mut out = [0.0f32; BLOCK];
			for _ in 0..6 {
				e.process(&[NOTE_AT_REST], &INSTRUMENT_AT_REST, &mut out);
			}
			-6.0 * BLOCK as f32 / rate as f32 / ((b - e.sm_bratio) / (b - a)).ln()
		};
		let t48 = tau(48000);
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// a voice at 48 kHz
	fn ep() -> std::boxed::Box<Ep> {
		// SAFETY: plain data, zeroed is a value (the Engine contract)
		let mut e: std::boxed::Box<Ep> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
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

	/// a fast bend (3 semitones a block, an octave) of a held note is the same note: it sounds on,
	/// neither faded out nor struck again
	#[test]
	fn a_fast_bend_is_one_note() {
		let mut e = ep();
		let mut out = [0.0f32; BLOCK];
		for b in 0..40 {
			let mut c = key(b);
			c.pitch += 3.0 * (b as f32 - 19.0).clamp(0.0, 4.0);
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			let s = &e.vs[0];
			if b >= 20 {
				assert!(
					s.active == 1 && s.fade == 0 && s.arm == 0,
					"block {b}, pitch {}: active {} fade {} arm {}",
					c.pitch,
					s.active,
					s.fade,
					s.arm
				);
			}
		}
	}

	/// a new note (the count moved on) on a voice still ringing, at the same pitch or within a
	/// semitone, fades the old note out (2 ms) before the new one starts
	#[test]
	fn a_new_note_near_the_old_fades_it_out() {
		for step in [0.0f32, 0.5] {
			let (mut new, mut same) = (ep(), ep());
			let mut out = [0.0f32; BLOCK];
			for b in 0..25 {
				// held, let go at block 20 (ringing), pressed again at block 24, a little higher
				let mut c = key(b);
				if (20..24).contains(&b) {
					(c.pressure, c.pressure_rate, c.gate) = (0.0, if b == 20 { -0.5 } else { 0.0 }, 0);
				} else if b == 24 {
					assert_eq!(new.vs[0].active, 1, "the voice still rings");
					(c.pitch, c.pressure_rate) = (60.0 + step, 0.8);
				}
				let mut d = c;
				d.starts += (b >= 24) as u32;
				new.process(&[d], &INSTRUMENT_AT_REST, &mut out);
				same.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			}
			assert_eq!(new.vs[0].fade, new.st.fade - 1, "+{step}: fading out");
			assert_eq!(same.vs[0].fade, 0, "+{step}: the same note pressed again");
		}
	}
}
