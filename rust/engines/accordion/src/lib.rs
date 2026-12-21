// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Accordion: physically modelled free reeds with registers, musette tuning, reed chambers,
//! cassotto and a shared bellows.
//!
//! Presets (level matched):
//!   0 clarinet   one 8' reed
//!   1 bassoon    one 16' reed (an octave down)
//!   2 piccolo    one 4' reed (an octave up)
//!   3 violin     two 8' reeds, the second slightly sharp: a light, slow tremolo
//!   4 musette    three 8' reeds (in tune, sharp, flat): the classic wet French musette
//!   5 organ      16' + 4'
//!   6 master     16' + 8' + 8' + 8' + 4', 16' and the first 8' in the cassotto
//!   7 bandoneon  16' + 8', dry, larger reeds on long plates: darker and rounder, slower to speak
//!   8 harmonium  8' + 4' reed organ: no reed chambers, a soft slow speech, one wind supply
//!
//! The free reed (Millot & Baumann 2007, Ricot, Causse & Misdariis 2005, Cottingham 2011): a
//! tongue vibrating through a slot in a plate, blown closed (the pressure pushes it into the slot).
//! Its pitch is its own (no air column): the reed is a lightly damped oscillator, nearly
//! sinusoidal, slightly flatter at high pressure. The sound comes from the air it lets through:
//!   x    = xe + A sin(phi)    tip position in plate thicknesses (the slot spans [-1, 0]); the
//!                             rest set is above the plate, the pressure pushes xe into the slot
//!   S(x) = r(x) + kd r(-1-x)  useful section: open above the plate (side and tip gaps, linear in
//!                             x), shut while the tongue is inside the slot (only the clearance
//!                             gap, which rounds the corners: r is a quadratic-then-linear ramp),
//!                             open again below the plate
//!   u    = vj sat(S / Sc) + kp o A cos(phi)
//!                             through-flow: the jet velocity vj = sqrt(dp) times the section,
//!                             saturating at the series constriction (pallet, chamber outlet);
//!                             plus the flow the tongue pumps (Millot & Baumann's u_p)
//! Small amplitudes stay above the slot (a nearly sinusoidal flow: soft is dark); larger ones enter
//! and cross the slot, cutting the flow into pulses (loud is bright, harmonic rich). The radiated
//! sound is du/dt (a monopole), summed per reed bank, then the reed chamber resonance (one per
//! bank: the 16', the first 8' (cassotto), the other 8's (musette), the 4'), the optional cassotto
//! (a second chamber: lowpass, darker and smoother), and the grille/body.
//!
//! The reed amplitude A is not solved sample by sample: it follows the self-excited oscillator's
//! amplitude equation per block (logistic growth above the threshold pressure at a rate that is
//! slower for big low reeds, decay at the reed's damping below it, a lower sustain threshold than
//! onset threshold: the free reed's inverse bifurcation), seeded by the static deflection a fast
//! pressure rise gives the tongue. The phase is a rotating phasor at the reed's frequency: exact
//! tuning, bends and any microtonal note, minus the pressure flattening (stable at low pressure, a
//! few cents flat when pushed hard; more on the 16') and the pallet bend (a strong bellows on a
//! barely open pallet bends the note down, as accordionists do).
//!
//! Bellows: the engine gets a pressure per note, the accordion has one bellows. Each note opens its
//! pallet (throttling the reed's pressure while barely open); the pressure behind the pallets is
//!   (1 - bellows) * own pressure + bellows * shared bellows pressure (the strongest note, smoothed)
//! so 0 is per-note expression and 1 a real accordion (one bellows, notes only open pallets).
//! Bellows reversal: on a pedal press (and on a vigorous shake of the instrument, a global motion
//! input: the bellows shake) the pressure dips through zero and the other reed of each pair (pull
//! instead of push: its own tuning error) starts speaking.
//!
//! Musette: the second 8' reed is sharp and the third flat by `beat` Hz at A4, with beat_track 0
//! the same beat rate across the range (as tuners do), 1 constant cents.
//!
//! How to play:
//!   pressure  bellows/pallet: below the threshold only air; then the reeds speak, growing louder
//!          and brighter and a little flatter with pressure. With `bellows` up, the strongest note
//!          sets the pressure for the whole chord and light notes just open their pallets.
//!   timbre  the reed voicing, above 0 a little brighter, below 0 softer.
//!   pitch  and bends (reeds follow exactly).
//!   pedal  press: bellows reversal.
//!   accel  the instrument's motion (a global input): shaking it gives the bellows shake.
//!   life   (a dial) micro-randomness, never a vibrato: every note a little different (start pitch
//!          offset that settles, speaking time, voicing brightness), a tiny broadband pitch,
//!          pressure (level) and brightness flicker, each voice its own.
//! No libm; no divisions or square roots in the sample loops.
#![no_std]
// (the constants as the model was tuned: 3.1415927 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, NOTE_AT_REST, NoteControls, ParamDesc, ParamKind, ParamText, blocks48, glide_value,
	input,
	math::{self, clamp as clampr, fmax, fmin},
	r48, step48, svf_hz, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
/// 16', 8' (1st, cassotto), 8' sharp, 8' flat, 4'
const NRANK: usize = 5;
/// 16', 8' first, 8' musette, 4'
const NBUS: usize = 4;
const FADE_BLOCKS: i32 = 4;
const RANK_BUS: [usize; NRANK] = [0, 1, 2, 2, 3];
const RANK_OCT: [f32; NRANK] = [0.5, 1.0, 1.0, 1.0, 2.0];

/// the factory presets (presets/accordion: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

/// e^-x
#[inline(always)]
fn exp_neg(x: f32) -> f32 {
	math::exp2(-1.442695 * x)
}
/// log2(x) for x > 0, error ~1e-4 (block rate)
fn log2_fast(x: f32) -> f32 {
	let i = fmax(x, 1e-30).to_bits();
	let ex = (((i >> 23) & 0xff) as i32 - 127) as f32;
	let m = f32::from_bits((i & 0x007f_ffff) | 0x3f80_0000) - 1.0; // mantissa in [1, 2)
	ex + m * (1.4425449 + m * (-0.7181452 + m * (0.4575485 + m * (-0.2779042 + m * (0.1217970 + m * -0.0258411)))))
}
/// key pressure to bellows pressure: p^curve (0 at 0)
fn pres_curve(p: f32, curve: f32) -> f32 {
	if p > 1e-6 { math::exp2(clampr(curve, 0.2, 2.0) * log2_fast(p)) } else { 0.0 }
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
fn db2lin(db: f32) -> f32 {
	math::exp2(db * 0.16609640)
}
fn hash32(mut x: u32) -> u32 {
	x ^= x >> 16;
	x = x.wrapping_mul(0x7feb_352d);
	x ^= x >> 15;
	x = x.wrapping_mul(0x846c_a68b);
	x ^= x >> 16;
	x
}
/// uniform in [-1, 1)
fn hash_unit(x: u32) -> f32 {
	hash32(x) as i32 as f32 * (1.0 / 2147483648.0)
}

// --- sound design parameters (all live), in their order
// registers
/// output level
const LEVEL: usize = 0;
/// 16' (bassoon) reed level, 0 = off; then 8' (clarinet), 8' sharp, 8' flat, 4' (piccolo): the ranks
const R16: usize = 1;
/// musette beat rate at A4, Hz (8' sharp reed +beat, flat reed -beat * beat_flat)
const BEAT: usize = 6;
/// flat reed's beat relative to the sharp one's
const BEAT_FLAT: usize = 7;
/// 0 the same beat in Hz across the range .. 1 the same cents
const BEAT_TRACK: usize = 8;
/// 16' and first 8' through the tone chamber (on/off)
const CASSOTTO: usize = 9;
// bellows
/// 0 per-note pressure .. 1 one shared bellows
const BELLOWS: usize = 10;
/// key pressure to bellows pressure: exponent (< 1: normal playing is mf..f)
const CURVE: usize = 11;
/// bellows smoothing, ms
const BEL_MS: usize = 12;
/// key pressure that opens the pallet fully
const VALVE: usize = 13;
/// pallet throttling (reed section / full pallet section)
const THROTTLE: usize = 14;
/// pressure build-up behind an opening pallet, ms
const CHAMBER_MS: usize = 15;
/// pallet closing, ms
const RELEASE_MS: usize = 16;
// reed
/// time for an 8' A4 reed to speak at mezzo forte, ms
const SPEAK_MS: usize = 17;
/// onset slower for lower reeds: exponent of the period
const LOW_SLOW: usize = 18;
/// threshold pressure (oscillation onset)
const THRESH: usize = 19;
/// tip amplitude at full pressure, plate thicknesses
const AMP: usize = 20;
/// rest set of the tip above the plate, plate thicknesses
const REST: usize = 21;
/// tip pushed into the slot at full pressure
const PUSH: usize = 22;
/// clearance gap (rounds the cut-off)
const GAP: usize = 23;
/// exit below the plate: quadratic part (the tongue leaves tip first)
const EXIT: usize = 24;
/// opening below the plate relative to above
const DOWN: usize = 25;
/// series constriction: the section where the flow saturates
const CONSTRICT: usize = 26;
/// flow pumped by the tongue itself
const PUMP: usize = 27;
/// pitch drop at full pressure, cents (8'; 16' x1.3, 4' x0.6)
const FLAT: usize = 28;
/// pallet bend: cents down at full bellows on a barely open pallet
const BEND: usize = 29;
/// reed tuning tolerance, +- cents
const SPREAD: usize = 30;
/// level across the compass: amplitude ~ (f / 262 Hz)^-voicing
const VOICING: usize = 31;
// tone
/// reed chamber resonance, Hz (8'); its peak; its Q
const CH_HZ: usize = 32;
const CH_DB: usize = 33;
const CH_Q: usize = 34;
/// cassotto lowpass, Hz
const CAS_HZ: usize = 35;
/// highs passing the cassotto
const CAS_LEAK: usize = 36;
/// grille / body lowpass, Hz
const GRILLE_HZ: usize = 37;
/// reed voicing with timbre
const TILT: usize = 38;
// articulation
/// bellows reversal on pedal press (on/off)
const REV_PEDAL: usize = 39;
/// bellows reversal on shaking (on/off)
const REV_SHAKE: usize = 40;
/// reversal gap, ms
const REV_MS: usize = 41;
/// micro-randomness (0 = none)
const LIFE: usize = 42;
const NPARAMS: usize = 43;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
const fn toggle(p: ParamDesc) -> ParamDesc {
	ParamDesc { kind: ParamKind::Toggle, ..p }
}
/// the live parameters, in their order (their defaults: the default preset's)
const DESCS: [ParamDesc; NPARAMS] = [
	d(c"level", c"register", 0.0, 4.0, param_text::LEVEL),
	d(c"r16", c"register", 0.0, 1.5, param_text::R16),           // 16' bassoon
	d(c"r8", c"register", 0.0, 1.5, param_text::R8),             // 8' clarinet
	d(c"r8_sharp", c"register", 0.0, 1.5, param_text::R8_SHARP), // 8' sharp (violin, musette)
	d(c"r8_flat", c"register", 0.0, 1.5, param_text::R8_FLAT),   // 8' flat (musette)
	d(c"r4", c"register", 0.0, 1.5, param_text::R4),             // 4' piccolo
	d(c"beat", c"musette", 0.0, 12.0, param_text::BEAT),         // Hz at A4
	d(c"beat_flat", c"musette", 0.0, 2.0, param_text::BEAT_FLAT),
	d(c"beat_track", c"musette", 0.0, 1.0, param_text::BEAT_TRACK), // 0 Hz .. 1 cents
	toggle(d(c"cassotto", c"register", 0.0, 1.0, param_text::CASSOTTO)),
	d(c"bellows", c"bellows", 0.0, 1.0, param_text::BELLOWS), // 0 per note .. 1 one bellows
	d(c"curve", c"bellows", 0.3, 1.5, param_text::CURVE),     // pressure curve exponent
	d(c"bel_ms", c"bellows", 5.0, 300.0, param_text::BEL_MS),
	d(c"valve", c"bellows", 0.05, 1.0, param_text::VALVE), // pressure for a full pallet
	d(c"throttle", c"bellows", 0.05, 1.5, param_text::THROTTLE),
	d(c"chamber_ms", c"bellows", 1.0, 100.0, param_text::CHAMBER_MS),
	d(c"release_ms", c"bellows", 3.0, 200.0, param_text::RELEASE_MS),
	d(c"speak_ms", c"reed", 5.0, 300.0, param_text::SPEAK_MS),
	d(c"low_slow", c"reed", 0.0, 1.0, param_text::LOW_SLOW),
	d(c"thresh", c"reed", 0.005, 0.3, param_text::THRESH),
	d(c"amp", c"reed", 0.5, 5.0, param_text::AMP),
	d(c"rest", c"reed", 0.0, 2.0, param_text::REST),
	d(c"push", c"reed", 0.0, 1.2, param_text::PUSH),
	d(c"gap", c"reed", 0.02, 0.6, param_text::GAP),
	d(c"exit", c"reed", 0.05, 1.5, param_text::EXIT),
	d(c"down", c"reed", 0.0, 2.5, param_text::DOWN),
	d(c"constrict", c"reed", 0.3, 4.0, param_text::CONSTRICT),
	d(c"pump", c"reed", 0.0, 1.5, param_text::PUMP),
	d(c"flat", c"reed", 0.0, 30.0, param_text::FLAT),      // cents at full pressure
	d(c"bend", c"reed", 0.0, 100.0, param_text::BEND),     // pallet bend, cents
	d(c"spread", c"reed", 0.0, 3.0, param_text::SPREAD),   // tuning tolerance, cents
	d(c"voicing", c"reed", 0.0, 2.0, param_text::VOICING), // level across the compass
	d(c"ch_hz", c"tone", 500.0, 5000.0, param_text::CH_HZ),
	d(c"ch_db", c"tone", 0.0, 20.0, param_text::CH_DB),
	d(c"ch_q", c"tone", 0.4, 5.0, param_text::CH_Q),
	d(c"cas_hz", c"tone", 400.0, 4000.0, param_text::CAS_HZ),
	d(c"cas_leak", c"tone", 0.0, 1.0, param_text::CAS_LEAK),
	d(c"grille_hz", c"tone", 2000.0, 12000.0, param_text::GRILLE_HZ),
	d(c"tilt", c"expr", 0.0, 1.0, param_text::TILT),
	toggle(d(c"rev_pedal", c"expr", 0.0, 1.0, param_text::REV_PEDAL)),
	toggle(d(c"rev_shake", c"expr", 0.0, 1.0, param_text::REV_SHAKE)),
	d(c"rev_ms", c"expr", 20.0, 300.0, param_text::REV_MS),
	d(c"life", c"expr", 0.0, 1.0, param_text::LIFE), // micro-randomness
];
/// every factory preset's values, read from its file at compile time
static FACTORY: [[f32; NPARAMS]; NUM_PRESETS] = FACTORY_VALUES;
const FACTORY_VALUES: [[f32; NPARAMS]; NUM_PRESETS] =
	awva_component::factory::factories::<NPARAMS, NUM_PRESETS>(&presets::FILES, &presets::NAMES, &DESCS);
const PARAMS: [ParamDesc; NPARAMS] = awva_component::factory::with_defaults(DESCS, &FACTORY_VALUES[DEFAULT_PRESET]);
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
struct Reed {
	/// phasor: displacement sin, velocity cos
	c: f32,
	s: f32,
	/// tip amplitude (plate thicknesses)
	a: f32,
	/// equilibrium tip position at the end of the last block
	xe: f32,
	/// through-flow and pump gains at the end of the last block
	vj: f32,
	pg: f32,
	/// tuning error of this reed (cents), per bellows direction
	tune: f32,
	/// processed (sounding or starting)
	on: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	active: i32,
	quiet: i32,
	/// blocks left of a fade-out before the note change
	fade: i32,
	/// note the reeds play (held during a fade)
	note: f32,
	/// pallet opening 0..1
	o: f32,
	/// pressure at the reeds (behind the pallet)
	dp: f32,
	/// dp at the previous block (onset kick)
	dp_blk: f32,
	/// fade gain at the end of the last block
	fg: f32,
	/// note-on counter for the reed tuning errors and phases
	seed: u32,
	/// the host's count of the notes started on this voice (NoteControls::starts) as last seen: a
	/// new value is a new note
	starts: u32,
	r: [Reed; NRANK],
	// life: per note (start pitch offset, decaying; speaking time, brightness factors) and the
	// flicker noises (pitch fast / slow, pressure, brightness); lseed: the note they belong to
	lpo: f32,
	lsp: f32,
	lbo: f32,
	lnf: f32,
	lns: f32,
	lpr: f32,
	lbr: f32,
	lrng: u32,
	lseed: u32,
}

// SAFETY: plain data (numbers and arrays and structs of them): zeroed memory is a value
const VOICE_ZERO: VoiceState = unsafe { core::mem::zeroed() };

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Accordion {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// the parameters' glide (~55 ms) and the cassotto's, per block at this rate (step48); r48: a
	/// glide's least step is a share of the range per block of 48 kHz
	k_glide: f32,
	k_cassotto: f32,
	r48: f32,
	/// a new note's fade, in blocks (FADE_BLOCKS at 48 kHz)
	fade_blocks: i32,
	sr: f32,
	inv_sr: f32,
	/// as set (presets, live edits)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP
	ps: [f32; NPARAMS],
	// bellows
	/// shared bellows pressure
	bel: f32,
	/// reversal envelope 1 .. 0
	rev_g: f32,
	/// time into the reversal (s), < 0: none
	rev_t: f32,
	/// bellows direction (push 0 / pull 1)
	dir: i32,
	/// pedal pressed (hysteresis)
	pedal_dn: i32,
	/// shake re-armed
	shake_arm: i32,
	/// time since the last shake reversal (s)
	shake_t: f32,
	/// phases
	rng: u32,
	/// note-on counter
	nseed: u32,
	// output stage (per bus: radiation difference, chamber, cassotto)
	up: [f32; NBUS],
	chs: [[f32; 2]; NBUS],
	cas: [[f32; 2]; NBUS],
	gr1: [f32; 2],
	gr2: [f32; 2],
	/// cassotto amount, smoothed
	casmix: f32,
	vs: [VoiceState; MAX_VOICES],
	bus: [[f32; BLOCK]; NBUS],
}

fn reset_voice(s: &mut VoiceState) {
	let (seed, lrng, note, starts) = (s.seed, s.lrng, s.note, s.starts);
	*s = VOICE_ZERO;
	s.seed = seed;
	s.starts = starts;
	s.lrng = lrng;
	s.lseed = seed;
	s.lsp = 1.0;
	s.note = note;
	s.fg = 1.0;
}

/// start the reeds of a voice for a new note (new key: new reeds, random phases, tuning errors)
fn start_reeds(rng: &mut u32, nseed: &mut u32, rest: f32, s: &mut VoiceState) {
	*nseed = nseed.wrapping_add(1);
	s.seed = *nseed;
	for d in s.r.iter_mut() {
		*rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		let ph = hash_unit(*rng) * 1.5707963; // +-90 degrees, then a random half turn
		let sg = if *rng & 0x100 != 0 { 1.0 } else { -1.0 };
		d.c = sg * cos_poly(ph);
		d.s = sg * sin_poly(ph);
		d.a = 0.0;
		d.xe = rest;
		d.vj = 0.0;
		d.pg = 0.0;
		d.on = 0;
	}
}

/// tuning error of reed r of a note: fixed per key and bellows direction (each direction has its
/// own reed); the note is rounded at note-on, so bends don't change it
fn tune_reeds(spread: f32, dir: i32, s: &mut VoiceState) {
	let key = (s.note + 0.5) as i32 as u32;
	for (r, d) in s.r.iter_mut().enumerate() {
		d.tune = spread
			* hash_unit(
				key.wrapping_mul(2_654_435_761)
					.wrapping_add((r as u32).wrapping_mul(40503))
					.wrapping_add((dir as u32).wrapping_mul(977))
					.wrapping_add(12345),
			);
	}
}

/// The free reed's flow for a tip position x: section above and below the plate, saturating at the
/// series constriction (see the top of the file)
#[inline(always)]
fn reed_flow(x: f32, du: f32, hu: f32, dd: f32, hd: f32, kd: f32, isc: f32) -> f32 {
	// above the plate: linear opening, rounded by the clearance gap
	let m1 = fmax(x, 0.0);
	let c1 = fmin(m1, du);
	let r1 = m1 - c1 + c1 * c1 * hu;
	// below the plate: the tongue leaves tip first (quadratic, then linear)
	let m2 = fmax(-1.0 - x, 0.0);
	let c2 = fmin(m2, dd);
	let r2 = m2 - c2 + c2 * c2 * hd;
	// series constriction: smooth saturation (cubic, flat at q = 1.5)
	let q = fmin((r1 + kd * r2) * isc, 1.5);
	q - 0.148148148 * q * q * q
}

/// One reed over the block: phasor, section, saturation, pump; adds its flow to bus. Linear ramps
/// of A, xe, vj, pg from the previous block's end values (no steps). Two samples per iteration,
/// both rotated from the same phasor value: two independent chains for the in-order FPU.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn run_reed(
	d: &mut Reed,
	bus: &mut [f32; BLOCK],
	cw: f32,
	sw: f32,
	a1: f32,
	xe1: f32,
	vj1: f32,
	pg1: f32,
	du: f32,
	dd: f32,
	kd: f32,
	isc: f32,
) {
	let inv = 1.0 / BLOCK as f32;
	let (cw2, sw2) = (cw * cw - sw * sw, 2.0 * sw * cw);
	let (mut cc, mut ss) = (d.c, d.s);
	let (mut a, mut xe, mut vj, mut pg) = (d.a, d.xe, d.vj, d.pg);
	let (d_a, dxe, dvj, dpg) = ((a1 - a) * inv, (xe1 - xe) * inv, (vj1 - vj) * inv, (pg1 - pg) * inv);
	let (hu, hd) = (0.5 / du, 0.5 / dd);
	for pair in bus.as_chunks_mut::<2>().0.iter_mut() {
		let (ca, sa) = (cc * cw - ss * sw, cc * sw + ss * cw);
		let (cb, sb) = (cc * cw2 - ss * sw2, cc * sw2 + ss * cw2);
		cc = cb;
		ss = sb;
		let (aa, ab) = (a + d_a, a + 2.0 * d_a);
		let (xa, xb) = ((xe + dxe) + aa * sa, (xe + 2.0 * dxe) + ab * sb);
		let ya = reed_flow(xa, du, hu, dd, hd, kd, isc);
		let yb = reed_flow(xb, du, hu, dd, hd, kd, isc);
		pair[0] += (vj + dvj) * ya + (pg + dpg) * aa * ca;
		pair[1] += (vj + 2.0 * dvj) * yb + (pg + 2.0 * dpg) * ab * cb;
		a = ab;
		xe += 2.0 * dxe;
		vj += 2.0 * dvj;
		pg += 2.0 * dpg;
	}
	// renormalize the phasor against rounding drift
	let gn = 1.5 - 0.5 * (cc * cc + ss * ss);
	d.c = cc * gn;
	d.s = ss * gn;
	d.a = a1;
	d.xe = xe1;
	d.vj = vj1;
	d.pg = pg1;
}

impl Accordion {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.g = INSTRUMENT_AT_REST;
		self.bel = 0.0;
		self.rev_g = 1.0;
		self.rev_t = -1.0;
		self.dir = 0;
		self.pedal_dn = 0;
		self.shake_arm = 1;
		self.shake_t = 1.0;
		self.rng = 0x2545_F491;
		self.nseed = 0;
		self.up = [0.0; NBUS];
		self.chs = [[0.0; 2]; NBUS];
		self.cas = [[0.0; 2]; NBUS];
		self.bus = [[0.0; BLOCK]; NBUS];
		self.gr1 = [0.0; 2];
		self.gr2 = [0.0; 2];
		for (v, (c, s)) in self.vc.iter_mut().zip(self.vs.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			s.seed = 0;
			s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
			s.note = 69.0;
			s.starts = 0;
			reset_voice(s);
		}
	}

	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name).
	/// With notes sounding they glide into it: the DSP follows the parameters through its smoothed
	/// copy (~55 ms), so registers cross-fade instead of stepping; when silent it switches at once.
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		let sounding = self.vs.iter().any(|s| s.active != 0);
		if !sounding {
			self.ps = self.p;
			self.casmix = if self.p[CASSOTTO] > 0.5 { 1.0 } else { 0.0 };
		}
	}

	fn process_voice(&mut self, v: usize) {
		let c = self.vc[v];
		let q = &self.ps;
		let s = &mut self.vs[v];
		let pres = if !c.pressure.is_nan() { clampr(c.pressure, 0.0, 1.5) } else { 0.0 };
		let note_in = if !c.pitch.is_nan() { clampr(c.pitch, 0.0, 140.0) } else { 69.0 };
		let dt = BLOCK as f32 * self.inv_sr;

		// a new note (NoteControls::starts): the pitch moving, however far, is the same note bent
		let new_note = c.starts != s.starts;
		s.starts = c.starts; // (silent too: the host's count adopted)
		if s.active == 0 {
			if pres <= 0.0 {
				s.note = note_in;
				return;
			}
			reset_voice(s);
			s.note = note_in;
			s.active = 1;
			start_reeds(&mut self.rng, &mut self.nseed, q[REST], s);
			tune_reeds(q[SPREAD], self.dir, s);
		} else if s.fade == 0 && new_note {
			// a new note on a sounding voice: another key. Fade the old reeds out over a few blocks
			// (their pallet closes), then start the new key's reeds.
			// (fade fade_blocks + 1 .. 2 ramps the gain down to 0, at 1 the new reeds start)
			s.fade = self.fade_blocks + 1;
		}
		if s.fade == 1 {
			s.fade = 0;
			s.note = note_in;
			s.o = 0.0;
			s.dp = 0.0;
			s.dp_blk = 0.0;
			start_reeds(&mut self.rng, &mut self.nseed, q[REST], s);
			tune_reeds(q[SPREAD], self.dir, s);
		} else if s.fade > 1 {
			s.fade -= 1;
		} else {
			s.note = note_in;
		}
		let fg = if s.fade > 0 { (s.fade - 1) as f32 * (1.0 / self.fade_blocks as f32) } else { 1.0 };

		// life (micro-randomness, never a vibrato): every note draws a start pitch offset (+-2 cents
		// x life, settling in ~0.1 s), its speaking time (+-15%) and voicing brightness (+-10%);
		// one-pole noise flicker of unit spread: pitch (~10 ms and ~300 ms, ~1.5 cents rms at life
		// 1), pressure at the reeds (~100 ms, ~3%: level and brightness together), brightness
		// (~80 ms). Off (life 0): the voice as without it.
		let life = clampr(q[LIFE], 0.0, 1.0);
		let life_on = life > 0.0;
		let (mut l_cents, mut l_pr, mut l_br, mut l_sp) = (0.0f32, 1.0f32, 1.0f32, 1.0f32);
		if life_on {
			let mut r = s.lrng;
			let mut rnd = || {
				r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				r as i32 as f32 * 4.656613e-10
			};
			if s.seed != s.lseed {
				// a new note's reeds
				s.lseed = s.seed;
				s.lpo = 2.0 * rnd();
				s.lsp = 1.0 + 0.15 * rnd();
				s.lbo = 0.1 * rnd();
			}
			s.lpo *= 1.0 - dt * 10.0;
			let mut flick = |x: &mut f32, tc: f32| {
				let a = fmin(dt / tc, 1.0);
				*x = clampr(*x + a * (1.732 * math::sqrt(2.0 / a) * rnd() - *x), -3.0, 3.0);
			};
			flick(&mut s.lnf, 0.01);
			flick(&mut s.lns, 0.3);
			flick(&mut s.lpr, 0.1);
			flick(&mut s.lbr, 0.08);
			s.lrng = r;
			l_cents = life * (s.lpo + 1.2 * s.lnf + 0.9 * s.lns);
			l_pr = 1.0 + 0.03 * life * s.lpr;
			l_br = 1.0 + life * (s.lbo + 0.04 * s.lbr);
			l_sp = 1.0 + life * (s.lsp - 1.0);
		}

		// pallet and pressure behind it
		let kopen = 1.0 - exp_neg(dt * (1000.0 / 2.0));
		let kclose = 1.0 - exp_neg(dt * 1000.0 / clampr(q[RELEASE_MS], 2.0, 500.0));
		let ot = clampr(pres / clampr(q[VALVE], 0.02, 1.5), 0.0, 1.0);
		s.o += (ot - s.o) * (if ot > s.o { kopen } else { kclose });
		let kap = clampr(q[THROTTLE], 0.05, 2.0);
		let o2 = s.o * s.o;
		let tau = o2 * (1.0 + kap * kap) / (o2 + kap * kap);
		let bl = clampr(q[BELLOWS], 0.0, 1.0);
		let src = bl * self.bel + (1.0 - bl) * pres_curve(pres, q[CURVE]);
		let dpt = src * tau;
		let kch = 1.0 - exp_neg(dt * 1000.0 / clampr(q[CHAMBER_MS], 1.0, 200.0));
		s.dp += (dpt - s.dp) * (if dpt > s.dp { kch } else { kclose });
		if s.dp.is_nan() {
			s.dp = 0.0;
		}
		// bellows reversal: the pressure at the reeds goes through zero (exactly 0 at the turn)
		let rg = self.rev_g;
		let dp = if life_on { fmax(s.dp, 0.0) * rg * rg * l_pr } else { fmax(s.dp, 0.0) * rg * rg };
		let vj = if life_on { math::sqrt(fmax(s.dp, 0.0) * l_pr) * rg * fg } else { math::sqrt(fmax(s.dp, 0.0)) * rg * fg };
		let rise = fmax(dp - s.dp_blk, 0.0);
		s.dp_blk = dp;

		// pitch: pressure flattening (stable at low pressure) and the pallet bend
		let hp = fmax(dp - 0.4, 0.0);
		let flat_c = -q[FLAT] * hp * hp * (1.0 / 0.36);
		let bend_c = -q[BEND] * bl * self.bel * rg * rg * (1.0 - tau) * (if s.o > 0.01 { 1.0 } else { 0.0 });
		let f8 = 440.0 * math::exp2((s.note - 69.0) * (1.0 / 12.0) + (if life_on { bend_c + l_cents } else { bend_c }) * (1.0 / 1200.0));
		let beat_a4 = clampr(q[BEAT], 0.0, 20.0);
		let btr = clampr(q[BEAT_TRACK], 0.0, 1.0);
		let l8 = (s.note - 69.0) * (1.0 / 12.0); // log2(f8 / 440) (bends of a few cents aside)
		let beat8 = beat_a4 * math::exp2(btr * l8);
		// per-voice parts of the reeds' voicing and onset rate (the ranks are octaves apart)
		let (vo, ls) = (clampr(q[VOICING], 0.0, 2.0), clampr(q[LOW_SLOW], 0.0, 1.0));
		let (voice8, vo_oct) = (math::exp2(-vo * (l8 + 0.748)), math::exp2(vo));
		let (slow8, ls_oct) = (math::exp2(ls * l8), math::exp2(ls));

		// timbre: voicing
		let ty = clampr(c.timbre, -1.0, 1.0) * q[TILT];
		let isc0 = if life_on {
			math::exp2(0.8 * ty) / clampr(q[CONSTRICT], 0.2, 6.0) * l_br
		} else {
			math::exp2(0.8 * ty) / clampr(q[CONSTRICT], 0.2, 6.0)
		};

		let thr = clampr(q[THRESH], 0.002, 0.5);
		let speak = clampr(q[SPEAK_MS], 3.0, 500.0) * 0.001;
		let sig0 = if life_on { 6.8 / (speak * l_sp) } else { 6.8 / speak }; // logistic 1% -> 90% in speak at A4
		for r in 0..NRANK {
			let d = &mut s.r[r];
			let lvl = clampr(q[R16 + r], 0.0, 2.0);
			let b = RANK_BUS[r];
			let fm = if r == 0 {
				1.3
			} else if r == 4 {
				0.6
			} else {
				1.0
			};
			// 2^(cents / 1200) for a few cents: 1 + a + a^2 / 2 (a = cents ln2 / 1200)
			let ca = (flat_c * fm + d.tune) * 5.7762265e-4;
			let mut f = f8 * RANK_OCT[r] * (1.0 + ca * (1.0 + 0.5 * ca));
			let oct_v = if r == 0 {
				vo_oct
			} else if r == 4 {
				1.0 / vo_oct
			} else {
				1.0
			};
			let oct_s = if r == 0 {
				1.0 / ls_oct
			} else if r == 4 {
				ls_oct
			} else {
				1.0
			};
			if r == 2 {
				f += beat8;
			}
			if r == 3 {
				f -= beat8 * clampr(q[BEAT_FLAT], 0.0, 3.0);
			}
			// the registers' compass: fade out below 25 Hz and above 5 kHz
			let comp = clampr((f - 18.0) * (1.0 / 7.0), 0.0, 1.0) * clampr((9000.0 - f) * (1.0 / 4000.0), 0.0, 1.0);
			// voicing across the compass: bigger reeds pass more air (the radiated du/dt and the
			// chamber favour high notes by ~8 dB/octave; reed makers voice an even keyboard)
			let g = lvl * comp * voice8 * oct_v;
			if g <= 1e-4 && d.vj < 1e-5 && d.pg < 1e-5 {
				d.on = 0;
				d.a = 0.0;
				d.vj = 0.0;
				d.pg = 0.0;
				continue;
			}
			let w = clampr(6.2831853 * f * self.inv_sr, 0.0, 1.45);
			let (cw, sw) = (cos_poly(w), sin_poly(w));
			// amplitude equation: threshold (lower once speaking), growth, saturation, decay
			let th = if d.a > 0.05 { 0.6 * thr } else { thr };
			let z = fmax(dp - th, 0.0);
			let at = clampr(q[AMP], 0.3, 6.0) * z * 4.0 / (z + 3.0); // ~linear, saturating
			let mut a = d.a;
			if at > a && z > 0.0 {
				// seed: turbulence floor and the static deflection of a fast pressure rise
				let kick = clampr(q[PUSH], 0.0, 1.5) * rise * fmin(1.0, 0.5 / (f * dt));
				a = fmax(a + kick, 0.004 * at);
				// logistic growth, exact over the block; slower for long reeds, faster when pushed
				let sig = sig0 * slow8 * oct_s * math::sqrt(fmin(z * 2.0, 4.0));
				let ex = exp_neg(fmin(sig * dt, 20.0));
				a = at / (1.0 + (at / a - 1.0) * ex);
			} else {
				// decay at the reed's damping (Q ~ 60, at least 1/0.12 s)
				let sd = fmax(3.1415927 * f * (1.0 / 60.0), 8.0);
				a = at + (a - at) * exp_neg(fmin(sd * dt, 20.0));
			}
			a = clampr(a, 0.0, 8.0);
			let xe1 = clampr(q[REST], -1.0, 3.0) - clampr(q[PUSH], 0.0, 1.5) * dp;
			// corners at least 1.5 samples wide (band limiting), else the clearance / exit shapes
			let aa = 1.5 * a * w;
			let du = fmax(clampr(q[GAP], 0.01, 1.0), aa);
			let dd = fmax(clampr(q[EXIT], 0.01, 2.0), aa);
			let vj1 = vj * g;
			let pg1 = clampr(q[PUMP], 0.0, 2.0) * s.o * rg * fg * g;
			run_reed(d, &mut self.bus[b], cw, sw, a, xe1, vj1, pg1, du, dd, clampr(q[DOWN], 0.0, 3.0), isc0);
			d.on = 1;
		}

		// safety: reset a voice whose state went non-finite or absurd
		let mut chk = s.dp + s.o;
		for r in &s.r {
			chk += r.c.abs() + r.s.abs() + r.a;
		}
		if !(chk < 1000.0) {
			reset_voice(s);
			s.note = note_in;
			return;
		}
		if pres <= 0.0 && s.dp < 1e-9 && s.o < 1e-5 && s.fade == 0 {
			s.quiet += 1;
			if s.quiet > 3 {
				s.active = 0;
				for r in s.r.iter_mut() {
					r.a = 0.0;
					r.vj = 0.0;
					r.pg = 0.0;
				}
			}
		} else {
			s.quiet = 0;
		}
	}

	/// bellows: the shared pressure, reversal triggers and the reversal's pressure dip
	fn bellows(&mut self, dt: f32) {
		let nv = self.nvoices;
		let mut mx = 0.0f32;
		for c in &self.vc[..nv] {
			let p = c.pressure;
			if !p.is_nan() && p > mx {
				mx = p;
			}
		}
		let q = &self.ps;
		mx = pres_curve(fmin(mx, 1.5), q[CURVE]);
		self.bel += (mx - self.bel) * (1.0 - exp_neg(dt * 1000.0 / clampr(q[BEL_MS], 2.0, 500.0)));
		if self.bel.is_nan() {
			self.bel = 0.0;
		}

		let mut trig = false;
		let ped = self.g.sustain;
		if self.pedal_dn == 0 && ped > 0.6 {
			self.pedal_dn = 1;
			trig = trig || q[REV_PEDAL] > 0.5;
		} else if self.pedal_dn != 0 && ped < 0.4 {
			self.pedal_dn = 0;
		}
		let a = (self.g.motion.accel_g - 1.0).abs();
		self.shake_t += dt;
		if self.shake_arm != 0 && a > 0.8 && self.shake_t > 0.08 {
			self.shake_arm = 0;
			self.shake_t = 0.0;
			trig = trig || q[REV_SHAKE] > 0.5;
		} else if a < 0.4 {
			self.shake_arm = 1;
		}
		let t = clampr(q[REV_MS], 10.0, 400.0) * 0.001;
		let spread = q[SPREAD];
		if trig && (self.rev_t < 0.0 || self.rev_t > 0.5 * t) {
			self.rev_t = 0.0;
		}
		if self.rev_t >= 0.0 {
			let t0 = self.rev_t;
			self.rev_t += dt;
			// the turn: the other reed of each pair takes over, nearly at rest
			if t0 < 0.5 * t && self.rev_t >= 0.5 * t {
				self.dir ^= 1;
				for s in self.vs[..nv].iter_mut() {
					if s.active == 0 {
						continue;
					}
					for r in s.r.iter_mut() {
						r.a *= 0.1;
					}
					tune_reeds(spread, self.dir, s);
				}
			}
			if self.rev_t >= t {
				self.rev_t = -1.0;
				self.rev_g = 1.0;
			} else {
				// raised cosine dip through zero
				let x = self.rev_t / t; // 0..1
				let ph = 6.2831853 * x - 3.1415927; // -pi..pi
				let h = if ph < -1.5707963 {
					-3.1415927 - ph
				} else if ph > 1.5707963 {
					3.1415927 - ph
				} else {
					ph
				};
				let cph = if ph < -1.5707963 || ph > 1.5707963 { -cos_poly(h) } else { cos_poly(h) }; // cos(ph)
				self.rev_g = 0.5 - 0.5 * cph;
			}
		}
	}
}

// SAFETY: plain data (numbers, arrays and structs of them): zeroed memory is a value
unsafe impl Engine for Accordion {
	const INFO: EngineInfo = EngineInfo {
		name: c"accordion",
		title: Some(c"Accordion"),
		short_name: c"accord",
		summary: c"free-reed accordion: registers, musette tuning, reed chambers, cassotto, a shared bellows (9 presets)",
		// pressure drives the bellows, timbre the reed voicing; motion.accel_g the bellows shake, sustain its reversal
		inputs: input::PRESSURE | input::TIMBRE | input::ACCEL | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 1.0,
		// measured 98.6 (master, preset 6: 31556 a block); silent 0.67 s after the release
		cost: 100.0,
		led: 0x401024,
		mono: awva_component::dsp::MonoFamily::Finger,
		// how it plays: the musette's beating, the bellows, the pressure response, the reeds' speech,
		// the cassotto, the chamber's brightness, the pallet bend, the voicing under timbre
		heroes: [
			Some(c"beat"),
			Some(c"bellows"),
			Some(c"curve"),
			Some(c"speak_ms"),
			Some(c"cassotto"),
			Some(c"ch_hz"),
			Some(c"bend"),
			Some(c"tilt"),
		],
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	type Stream = ();
	type Bulk = ();

	fn init(&mut self, _stream: *mut (), _bulk: *mut (), sample_rate: i32, voices: usize) {
		self.sr = sample_rate as f32;
		self.r48 = r48(self.sr);
		self.k_glide = step48(0.012, self.r48);
		self.k_cassotto = step48(0.03, self.r48);
		self.fade_blocks = blocks48(FADE_BLOCKS, self.r48);
		self.inv_sr = 1.0 / self.sr;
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
		// smooth the live parameters towards the written values (~55 ms; the glide arrives)
		for ((ps, &pt), d) in self.ps.iter_mut().zip(&self.p).zip(&PARAMS) {
			*ps = glide_value(*ps, pt, self.k_glide, (d.max - d.min) * self.r48);
		}
		// a rank switched off fades out, then stops
		for r in R16..R16 + NRANK {
			if self.p[r] <= 0.0 && self.ps[r] < 2e-3 {
				self.ps[r] = 0.0;
			}
		}
		let sr = self.sr;
		let dt = BLOCK as f32 * self.inv_sr;
		self.bellows(dt);
		self.casmix = glide_value(self.casmix, if self.ps[CASSOTTO] > 0.5 { 1.0 } else { 0.0 }, self.k_cassotto, self.r48); // (it arrives)

		self.bus = [[0.0; BLOCK]; NBUS];
		let nv = self.nvoices;
		for v in 0..nv {
			self.process_voice(v);
		}

		// per bank: radiation (du/dt), reed chamber resonance, cassotto (16' and first 8')
		const CH_F: [f32; NBUS] = [0.88, 1.0, 1.0, 0.97];
		const CH_QM: [f32; NBUS] = [0.8, 1.0, 1.0, 2.5];
		const CH_DBO: [f32; NBUS] = [0.0, 0.0, 0.0, -7.0];
		let q = &self.ps;
		let rad = sr * (1.0 / (6.2831853 * 1000.0)); // du/dt normalized at 1 kHz
		let cc = svf_hz(q[CAS_HZ], sr, 0.8);
		let leak = clampr(q[CAS_LEAK], 0.0, 1.0);
		let mut mix = [0.0f32; BLOCK];
		for b in 0..NBUS {
			let ch = svf_hz(q[CH_HZ] * CH_F[b], sr, clampr(q[CH_Q] * CH_QM[b], 0.3, 10.0));
			let gch = (db2lin(clampr(q[CH_DB] + CH_DBO[b], -12.0, 24.0)) - 1.0) * ch.k;
			let cm = if b < 2 { self.casmix } else { 0.0 };
			let mut u0 = self.up[b];
			let [mut a1, mut a2] = self.chs[b];
			let [mut k1, mut k2] = self.cas[b];
			for (m, &x) in mix.iter_mut().zip(&self.bus[b]) {
				let u = if x.abs() < 1e5 { x } else { 0.0 }; // also catches NaN
				let dd = (u - u0) * rad;
				u0 = u;
				let (v1, _) = svf_tick(dd, &mut a1, &mut a2, &ch);
				let mut y = dd + gch * v1;
				if cm > 0.0 {
					let (_, w2) = svf_tick(y, &mut k1, &mut k2, &cc);
					let yc = 1.2 * (w2 * (1.0 - leak) + leak * y);
					y += cm * (yc - y);
				}
				*m += y;
			}
			if !(a1.abs() + a2.abs() + k1.abs() + k2.abs() + u0.abs() < 1e6) {
				a1 = 0.0;
				a2 = 0.0;
				k1 = 0.0;
				k2 = 0.0;
				u0 = 0.0;
			}
			self.up[b] = u0;
			self.chs[b] = [a1, a2];
			self.cas[b] = [k1, k2];
		}

		// grille and body: resonant lowpass, then a gentle second one; level, soft limit above 4
		let g1 = svf_hz(q[GRILLE_HZ], sr, 1.6);
		let g2 = svf_hz(q[GRILLE_HZ] * 1.6, sr, 0.55);
		let lvl = clampr(q[LEVEL], 0.0, 4.0) * 0.65;
		let [mut b1, mut b2] = self.gr1;
		let [mut c1, mut c2] = self.gr2;
		for (o, &m) in output.iter_mut().zip(&mix) {
			let (_, v2) = svf_tick(m, &mut b1, &mut b2, &g1);
			let (_, w2) = svf_tick(v2, &mut c1, &mut c2, &g2);
			let y = w2 * lvl;
			let ay = y.abs();
			let lim = if ay > 4.0 { 4.0 + (ay - 4.0) / (1.0 + 0.25 * (ay - 4.0)) } else { ay };
			*o = clampr(if y < 0.0 { -lim } else { lim }, -8.0, 8.0);
		}
		if !(b1.abs() + b2.abs() + c1.abs() + c2.abs() < 1e6) {
			b1 = 0.0;
			b2 = 0.0;
			c1 = 0.0;
			c2 = 0.0;
		}
		if b1.abs() + b2.abs() + c1.abs() + c2.abs() < 1e-12 {
			b1 = 0.0;
			b2 = 0.0;
			c1 = 0.0;
			c2 = 0.0;
		}
		self.gr1 = [b1, b2];
		self.gr2 = [c1, c2];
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
	// (changed: nothing; the DSP follows p through its smoothed copy)
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Accordion, "accordion");
awva_component::nsc_component!(Accordion, awva_accordion_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Accordion, awva_accordion_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Accordion, awva_accordion_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Accordion, awva_accordion_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_accordion_embedded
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
		// a continuous parameter, a quarter of its range away
		let i = PARAMS.iter().position(|d| d.kind == ParamKind::Continuous).unwrap();
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the regions
			let mut e: std::boxed::Box<Accordion> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), core::ptr::null_mut(), rate, 1);
			let d = &PARAMS[i];
			let a = e.p[i];
			let b = if a < 0.5 * (d.min + d.max) { a + 0.25 * (d.max - d.min) } else { a - 0.25 * (d.max - d.min) };
			assert!(e.set_param(i, b));
			let mut out = [0.0f32; BLOCK];
			for _ in 0..6 {
				e.process(&[NOTE_AT_REST], &INSTRUMENT_AT_REST, &mut out);
			}
			-6.0 * BLOCK as f32 / rate as f32 / ((b - e.ps[i]) / (b - a)).ln()
		};
		let t48 = tau(48000);
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// a new note is the host's count (NoteControls::starts), never the pitch: a held note bent
	/// several semitones a block keeps its reeds (they follow the pitch), and a new note a quarter
	/// tone from a ringing one fades the old reeds out and starts its own
	#[test]
	fn a_new_note_is_the_hosts_count_not_the_pitch() {
		// SAFETY: plain data, zeroed is a value (the Engine contract); the regions
		let mut e: std::boxed::Box<Accordion> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), core::ptr::null_mut(), 48000, 1);
		let mut out = [0.0f32; BLOCK];
		let mut c = NoteControls { pitch: 60.0, pressure: 0.6, starts: 1, ..NOTE_AT_REST };
		for _ in 0..40 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		let seed = e.vs[0].seed;
		// a fast slide: 3 semitones a block, up an octave and back, the same note
		for k in 1..=8 {
			c.pitch = 60.0 + 3.0 * (if k <= 4 { k } else { 8 - k }) as f32;
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			assert_eq!((e.vs[0].fade, e.vs[0].seed, e.vs[0].note), (0, seed, c.pitch), "block {k} of the slide");
		}
		// released, still ringing: a new note a quarter tone up
		c.pressure = 0.0;
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_eq!(e.vs[0].active, 1);
		c = NoteControls { pitch: 60.5, pressure: 0.6, starts: 2, ..NOTE_AT_REST };
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert!(e.vs[0].fade > 0, "the old reeds fade out");
		for _ in 0..e.fade_blocks + 1 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		assert_eq!((e.vs[0].fade, e.vs[0].note), (0, 60.5));
		assert_ne!(e.vs[0].seed, seed, "the new note's own reeds");
	}
}
