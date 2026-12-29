// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! clarinet: a physical model of the clarinet family (B-flat clarinet, bass clarinet). Nothing sets
//! the pitch but the reed and the bore together. The presets' physics is fitted (CMA-ES) to
//! recordings of real instruments, the University of Iowa MIS scales (pp, mf and ff, note by note):
//! per note and dynamic the sustained harmonic spectrum, the level, the noise between the
//! harmonics, the attack's rise, centroid and harmonics, and the pitch. In the fit, pp, mf and ff are
//! a pressure of 0.12, 0.35 and 0.7 with strikes of 0.15, 0.4 and 0.7.
//!
//!   REED     a single reed on a mouthpiece: one mechanical mode (resonance reed_hz, damping reed_q
//!            by the lip), pushed closed by the pressure difference across it, beating on the lay
//!            when blown hard (a contact stiffness when shut). Flow through the slit: Bernoulli,
//!            u = zeta (1 + x)+ sgn(dp) sqrt|dp|, solved exactly with the bore's wave every sample
//!            (one square root; Guillemain, Kergomard & Voinier 2005). Pressures are in units of
//!            the closing pressure p_M, flows in p_M / Z0: the mouth pressure gamma speaks near 1/3,
//!            beats from 1/2 and chokes near 1 (Kergomard & Chaigne). The turbulence rides on the
//!            flow
//!   BORE     a cylinder: two waveguide sections (four delay lines) split at the register hole.
//!            Its length is the fingering's: a quarter wave of the note in the chalumeau, three
//!            quarters in the clarion (the register hole open: a shunt inertance that bleeds the
//!            first resonance away, so the reed plays the twelfth); above that a short tube with one
//!            strong resonance at the note (the altissimo's vented fingerings).
//!            Wall losses grow with sqrt(f) and the length (viscothermal, bore_r), fitted per
//!            note by a one-pole
//!   TONE HOLES  the open tone-hole lattice reflects the low frequencies (-1) and passes the high
//!            ones out (a two-pole cutoff): below it the bore has its odd resonances, above it
//!            none, so the internal spectrum falls there and the radiated one carries the rest
//!   RADIATION  the flow through the open end, differentiated (a monopole), then a tone low-pass
//!   TUNING   the bore length is solved per block (Newton) so that the input impedance, register
//!            hole and lattice included, peaks at the note together with the reed's own reactance:
//!            the note is in tune at the threshold. The same impedance gives the threshold of
//!            oscillation, which places the lightest touch
//!
//! Playing:
//!   pressure   breath: mouth pressure from just above the threshold (pp, round, nearly odd
//!              harmonics only) to a beating reed (ff, bright)
//!   strike     tonguing: the tongue holds the reed shut against the built-up breath and lets it
//!              go, faster for a harder strike, with an accent (tongue: how fast the reed speaks);
//!              none = a breath attack. Apart from it, the attack's noise: a "t" on the strike
//!              (t_noise, tongue_noise, t_len) and the turbulence before the reed speaks
//!              (breath_pre), each silenced as the reed speaks (t_gate; the measure: the mouthpiece
//!              pressure periodic and oscillating). The sustain's noise (breath: how much,
//!              breath_mod: how far it pulses with the flow, breath_hp: its colour) and the breath's
//!              fluctuations (wander) are the reed's once it speaks, whatever the attack's are
//!   release    the breath stops, the bore rings out (the pedal lengthens the release)
//!   timbre     embouchure: above 0 firmer (a smaller reed opening: brighter, a little sharp),
//!              below 0 looser (darker, flatter)
//!   pitch      bends (the host moves the note; the bore follows)
//!
//! Every element is passive or bounded: the jet only draws on the mouth pressure, the bore loop has
//! gain < 1, the register hole is a passive shunt; the reed's excursion is clamped; a per-voice
//! guard resets a voice whose state is non-finite or absurd; the master has a DC blocker and a soft
//! ceiling. Per voice-sample one square root and ~100 FP operations, per block the bore's impedance
//! at the note (a few complex evaluations). Memory: the bore delay lines, 10 KB per voice, as long
//! as 192 kHz needs (BulkMemory, 102.4 KB). Below 44.1 kHz the model runs at 2 to 4 times the rate,
//! decimated (OS_RATE): one sample late, the reed's coupling to the flow would lag too far at the
//! bass clarinet's reed frequency (3.9 kHz; at 22050 Hz the notes went up 15-45 semitones).
#![no_std]
// (the constants as the model was fitted: 3.14159265 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::dsp::{
	BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoiseStep, NoteControls, NoteGlide, ParamDesc, ParamKind,
	ParamText, SvfCoef, input,
	math::{self, fmax as rmax, fmin as rmin},
	r48, step48, svf_from_g, svf_pade, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
/// control rate divider (6 kHz)
const CTRL: usize = 8;
// the reed speaks: the mouthpiece pressure's oscillation (peak, re gamma) from SPK_LO (not yet) to
// SPK_HI (fully; a steady pp is about 0.35, ff 0.8)
const SPK_LO: f32 = 0.05;
const SPK_HI: f32 = 0.3;
const NCTRL: usize = BLOCK / CTRL;
const _: () = assert!(BLOCK.is_multiple_of(CTRL), "CTRL must divide BLOCK");
// the delay lines are as long as 192 kHz needs (4x 48 kHz: the same bores at every rate)
/// section A (mouthpiece -> register hole), each direction
const ALEN: usize = 256;
const AMASK: u32 = ALEN as u32 - 1;
/// a slur's fingering change (NoteGlide)
const GLIDE_S: f32 = 0.010;
/// section B (register hole -> lattice), each direction
const BLEN: usize = 1024;
const BMASK: u32 = BLEN as u32 - 1;
const C0: f32 = 343.0;
const PI: f32 = 3.14159265;

/// The bore delay lines: the bulk region the host gives the engine
#[repr(C, align(32))]
pub struct BulkMemory {
	a_dn: [[f32; ALEN]; MAX_VOICES],
	a_up: [[f32; ALEN]; MAX_VOICES],
	b_dn: [[f32; BLEN]; MAX_VOICES],
	b_up: [[f32; BLEN]; MAX_VOICES],
}

// --- the parameters, in their table's order (all floats: the live parameters)
// level / breath
/// output level
const GAIN: usize = 0;
/// breath from key pressure: pres * (pc_a + pc_b * pres)
const PC_A: usize = 1;
const PC_B: usize = 2;
/// breath smoothing (critically damped 2-pole)
const LV_HZ: usize = 3;
/// release time constant (s): rel + rel_ped * pedal^2
const REL: usize = 4;
const REL_PED: usize = 5;
/// mouth pressure at the lightest touch, re the oscillation threshold
const P_SOFT: usize = 6;
/// mouth pressure at full breath (gamma, units of the closing pressure)
const G_LOUD: usize = 7;
/// its change per octave up
const G_REG: usize = 8;
/// breath -> mouth pressure exponent
const P_CURVE: usize = 9;
// reed
/// the slit's opening (Z0 w H sqrt(2 / (rho p_M))) an octave above the lowest note
const ZETA: usize = 10;
/// octaves of zeta per octave up
const ZETA_REG: usize = 11;
/// reed resonance
const REED_HZ: usize = 12;
/// reed damping (the lip)
const REED_Q: usize = 13;
/// contact stiffness when shut, re the reed's
const LAY: usize = 14;
/// timbre above 0 firms the embouchure: octaves of reed opening per unit
const EMB: usize = 15;
/// and moves the pitch (cents per unit of timbre)
const EMB_BEND: usize = 16;
// bore
/// bore radius (mm): the wall losses
const BORE_R: usize = 17;
/// wall losses re a smooth cylinder's
const WALL: usize = 18;
/// tone-hole lattice cutoff
const LAT_HZ: usize = 19;
/// its sharpness
const LAT_Q: usize = 20;
/// register hole: distance from the reed (m)
const REG_POS: usize = 21;
/// its inertance re the bore's (ms): (t_eff / c) (S_bore / S_hole)
const REG_TAU: usize = 22;
/// its resistance re Z0
const REG_R: usize = 23;
/// the altissimo (a short tube again) from this many semitones above the lowest note
const ALT_REL: usize = 24;
// radiation
/// tone low-pass (the room, the microphone)
const TONE_HZ: usize = 25;
const TONE_Q: usize = 26;
// air
/// turbulence (riding on the flow) once the reed speaks: the sustain's noise
const BREATH: usize = 27;
/// how far it follows the flow's pulses within a period (1) or the mean flow (0)
const BREATH_MOD: usize = 28;
/// its colour: a high-pass (Hz; 0 none) on the turbulence and the "t"
const BREATH_HP: usize = 29;
/// the player's breath is never quite steady: slow and fast fluctuations (re gamma)
const WANDER: usize = 30;
/// the tongue's "t": a noise burst on a strike
const T_NOISE: usize = 31;
/// its decay (s)
const T_LEN: usize = 32;
/// how far the reed's speaking silences it (0: not at all, 1: only before it speaks)
const T_GATE: usize = 33;
/// the turbulence before the reed speaks, re breath (an air attack's hiss)
const BREATH_PRE: usize = 34;
// attack
/// strike sensitivity of the attack: the tongue's hold and release, the accent
const TONGUE: usize = 35;
/// strike sensitivity of the "t" (on its own: the attack keeps its speed)
const TONGUE_NOISE: usize = 36;
/// the breath built up behind the tongue: overshoot
const ACC_AMP: usize = 37;
/// its decay (s)
const ACC_T: usize = 38;
/// tongue release time of a soft "d" (s); a hard strike is ~16x faster
const TONGUE_T: usize = 39;
/// the tongue's push on the reed (re p_M)
const TONGUE_F: usize = 40;
/// articulation on a legato note change
const SLUR: usize = 41;
/// cents
const TUNE: usize = 42;
/// the player's ear: pitch correction time constant (s)
const PITCH_T: usize = 43;
/// which instrument (INSTRUMENT_LOW): its lowest note, where the registers start
const INSTRUMENT: usize = 44;
const NPARAMS: usize = 45;

/// the instruments: the lowest note of each (all holes closed: the registers start from it); the
/// parameter instrument picks one
const NUM_INSTRUMENTS: usize = 2;
const INSTRUMENT_LOW: [f32; NUM_INSTRUMENTS] = [
	50.0, // B-flat clarinet, sounding D3
	34.0, // the low-C bass clarinet, sounding Bb1
];

/// the factory presets (presets/clarinet: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

const fn c(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
const DESCS: [ParamDesc; NPARAMS] = [
	c(c"gain", c"level", 0.1, 100.0, param_text::GAIN),
	c(c"pres_lin", c"level", 0.0, 1.0, param_text::PRES_LIN),
	c(c"pres_sq", c"level", 0.0, 1.5, param_text::PRES_SQ),
	c(c"pres_hz", c"level", 2.0, 200.0, param_text::PRES_HZ),
	c(c"release", c"level", 0.005, 1.0, param_text::RELEASE),
	c(c"rel_pedal", c"level", 0.0, 3.0, param_text::REL_PEDAL),
	c(c"p_soft", c"breath", 0.8, 2.0, param_text::P_SOFT), // lightest touch re the threshold
	c(c"g_loud", c"breath", 0.3, 1.4, param_text::G_LOUD), // ff mouth pressure (gamma)
	c(c"g_reg", c"breath", -0.5, 0.5, param_text::G_REG),
	c(c"p_curve", c"breath", 0.3, 3.0, param_text::P_CURVE),
	c(c"zeta", c"reed", 0.05, 1.2, param_text::ZETA),
	c(c"zeta_reg", c"reed", -1.0, 1.0, param_text::ZETA_REG),
	c(c"reed_hz", c"reed", 500.0, 6000.0, param_text::REED_HZ),
	c(c"reed_q", c"reed", 0.05, 1.2, param_text::REED_Q),
	c(c"lay", c"reed", 0.0, 12.0, param_text::LAY),
	c(c"emb", c"reed", -1.5, 1.5, param_text::EMB),
	c(c"emb_bend", c"reed", -100.0, 100.0, param_text::EMB_BEND),
	c(c"bore_r", c"bore", 3.0, 20.0, param_text::BORE_R),
	c(c"wall", c"bore", 0.0, 5.0, param_text::WALL),
	c(c"lat_hz", c"bore", 300.0, 5000.0, param_text::LAT_HZ),
	c(c"lat_q", c"bore", 0.3, 0.7, param_text::LAT_Q), // (passive: |R| <= 1)
	c(c"reg_pos", c"bore", 0.03, 0.42, param_text::REG_POS),
	c(c"reg_tau", c"bore", 0.1, 10.0, param_text::REG_TAU),
	c(c"reg_r", c"bore", 0.0, 2.0, param_text::REG_R),
	c(c"alt_rel", c"bore", 19.0, 40.0, param_text::ALT_REL),
	c(c"tone_hz", c"radiation", 1000.0, 20000.0, param_text::TONE_HZ),
	c(c"tone_q", c"radiation", 0.5, 2.0, param_text::TONE_Q),
	c(c"breath", c"air", 0.0, 1.0, param_text::BREATH),
	c(c"breath_mod", c"air", 0.0, 1.0, param_text::BREATH_MOD),
	c(c"breath_hp", c"air", 0.0, 4000.0, param_text::BREATH_HP),
	c(c"wander", c"air", 0.0, 0.2, param_text::WANDER),
	c(c"t_noise", c"air", 0.0, 1.0, param_text::T_NOISE),
	c(c"t_len", c"air", 0.001, 0.05, param_text::T_LEN),
	c(c"t_gate", c"air", 0.0, 1.0, param_text::T_GATE),
	c(c"breath_pre", c"air", 0.0, 4.0, param_text::BREATH_PRE),
	c(c"tongue", c"attack", 0.0, 2.0, param_text::TONGUE),
	c(c"tongue_noise", c"attack", 0.0, 2.0, param_text::TONGUE_NOISE),
	c(c"acc_level", c"attack", 0.0, 1.0, param_text::ACC_LEVEL),
	c(c"acc_decay", c"attack", 0.01, 0.3, param_text::ACC_DECAY),
	c(c"tongue_t", c"attack", 0.001, 0.05, param_text::TONGUE_T),
	c(c"tongue_f", c"attack", 0.0, 4.0, param_text::TONGUE_F),
	c(c"slur", c"attack", 0.0, 1.0, param_text::SLUR),
	c(c"tune", c"attack", -100.0, 100.0, param_text::TUNE),
	c(c"pitch_t", c"attack", 0.003, 0.3, param_text::PITCH_T),
	ParamDesc { kind: ParamKind::Steps, ..c(c"instrument", c"bore", 0.0, 1.0, param_text::INSTRUMENT) }, // INSTRUMENT_LOW: the lowest note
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
struct VoiceState {
	// reed: displacement (units of the rest opening) now and before, the force of the last sample
	x1: f32,
	x2: f32,
	pe: f32,
	/// mouth pressure at the end of the last block
	gam: f32,
	/// Radiated level of the air column, independent of the reed threshold.
	radiation: f32,
	// register hole: its flow, the last incoming sum, its openness (0 shut, 1 open) and target
	q: f32,
	aprev: f32,
	hole: f32,
	hole_t: f32,
	// lattice and wall-loss filter states, the last radiated flow
	l1: f32,
	l2: f32,
	ls: f32,
	rprev: f32,
	uprev: f32,
	/// section B round trip (samples): this block's target, the last block's
	db: f32,
	dbp: f32,
	/// section B's upward delay (whole samples, fixed while a note is held)
	nbu: i32,
	/// section A, each way (whole samples)
	da: i32,
	/// 1 chalumeau and altissimo, 3 clarion
	mode: i32,
	w: u32,
	// player
	/// breath smoother
	lv1: f32,
	lv2: f32,
	/// breath level after the release logic
	amp: f32,
	/// the breath (0 .. 1)
	bgate: f32,
	/// the tongue: 0 on the reed, 1 off
	gt: f32,
	/// its release rate (per control step)
	gt_rate: f32,
	/// accent and tongue noise envelopes
	acc: f32,
	tn: f32,
	/// the reed speaks (0 .. 1): smoothed, and as measured from the last block
	spk: f32,
	spk_t: f32,
	/// the mouthpiece pressure's oscillation (peak, held over a period), its last clean crossing
	pk: f32,
	tcl: f32,
	/// the flow's mean (its positive part), the noise high-pass's low-pass state
	um: f32,
	nl: f32,
	/// the accent's pressure
	accf: f32,
	/// timbre smoother
	ty1: f32,
	ty2: f32,
	/// threshold mouth pressure (gamma)
	gth: f32,
	/// release speed latch
	vneg: f32,
	/// the fingering: a slur's step of the note over GLIDE_S
	glide: NoteGlide,
	/// the host's count of the notes started on this voice (NoteControls::starts) as last seen: a
	/// new value is a new note
	starts: u32,
	/// the note the bore was solved for in the last block (its solver's reach: bore_retune)
	bore_note: f32,
	/// smoothed peak (activity)
	level: f32,
	// the player's ear: the mouthpiece pressure's period from its zero crossings, the bore trimmed
	// onto the note (cents)
	xlp: f32,
	xhp: f32,
	xprev: f32,
	tlast: f32,
	pprev: f32,
	trim: f32,
	/// breath fluctuations: fast (~25 Hz) and slow (~3 Hz)
	jn: f32,
	dr: f32,
	rng: u32,
	nrng: u32,
	held_prev: i32,
	active: i32,
}

const VOICE_ZERO: VoiceState = VoiceState {
	x1: 0.0,
	x2: 0.0,
	pe: 0.0,
	gam: 0.0,
	radiation: 0.0,
	q: 0.0,
	aprev: 0.0,
	hole: 0.0,
	hole_t: 0.0,
	l1: 0.0,
	l2: 0.0,
	ls: 0.0,
	rprev: 0.0,
	uprev: 0.0,
	db: 0.0,
	dbp: 0.0,
	nbu: 0,
	da: 0,
	mode: 0,
	w: 0,
	lv1: 0.0,
	lv2: 0.0,
	amp: 0.0,
	bgate: 0.0,
	gt: 0.0,
	gt_rate: 0.0,
	acc: 0.0,
	tn: 0.0,
	spk: 0.0,
	spk_t: 0.0,
	pk: 0.0,
	tcl: 0.0,
	um: 0.0,
	nl: 0.0,
	accf: 0.0,
	ty1: 0.0,
	ty2: 0.0,
	gth: 0.0,
	vneg: 0.0,
	glide: NoteGlide { note: 0.0, goal: 0.0, left: 0, held: false },
	starts: 0,
	bore_note: 0.0,
	level: 0.0,
	xlp: 0.0,
	xhp: 0.0,
	xprev: 0.0,
	tlast: 0.0,
	pprev: 0.0,
	trim: 0.0,
	jn: 0.0,
	dr: 0.0,
	rng: 0,
	nrng: 0,
	held_prev: 0,
	active: 0,
};

// Below OS_RATE the model runs at os = ceil(OS_RATE / rate) times the rate (2 at 22050 Hz, 4 at
// 11025), its output decimated by a windowed-sinc low-pass (Blackman, 32 os + 1 taps, -6 dB at
// 0.45 of the output's Nyquist frequency, flat to 0.8 of it; whatever would fold below 0.8 of it
// is 79 dB down). At OS_RATE and above, os is 1 and process() is the model's block as it is.
const OS_RATE: i32 = 44100;
/// (11025 Hz: the lowest rate a component takes)
const OS_MAX: i32 = 4;
// os 2: 65 taps, -6 dB at 0.225 of the output rate x2; stop band (above the output Nyquist) -28 dB, pass band to 0.35 x Nyquist within -0.00 dB
#[rustfmt::skip]
const DEC2: [f32; 65] = [-1.31287939e-19, -1.39819375e-06, -3.73240318e-05, -1.38177819e-05, 0.000158162869, 0.000125696029, -0.000345467643, -0.00044207139, 0.00051799851, 0.00107522291, -0.000498968274, -0.00209377503, 3.01874611e-18, 0.00344736621, 0.00135819528, -0.0048803228, -0.00397581219, 0.00586021971, 0.00816024983, -0.00554275271, -0.0139955114, 0.00276699786, 0.0212366025, 0.00399234743, -0.029272167, -0.0169718112, 0.037183285, 0.0407574241, -0.0438980327, -0.0912283175, 0.0484093688, 0.31314939, 0.449998046, 0.31314939, 0.0484093688, -0.0912283175, -0.0438980327, 0.0407574241, 0.037183285, -0.0169718112, -0.029272167, 0.00399234743, 0.0212366025, 0.00276699786, -0.0139955114, -0.00554275271, 0.00816024983, 0.00586021971, -0.00397581219, -0.0048803228, 0.00135819528, 0.00344736621, 3.01874611e-18, -0.00209377503, -0.000498968274, 0.00107522291, 0.00051799851, -0.00044207139, -0.000345467643, 0.000125696029, 0.000158162869, -1.38177819e-05, -3.73240318e-05, -1.39819375e-06, -1.31287939e-19];
// os 3: 97 taps, -6 dB at 0.225 of the output rate x2; stop band (above the output Nyquist) -29 dB, pass band to 0.35 x Nyquist within -0.00 dB
#[rustfmt::skip]
const DEC3: [f32; 97] = [-8.75252881e-20, 8.08096493e-07, -6.31100836e-06, -2.48826865e-05, -2.68701921e-05, 2.28823796e-05, 0.000105441907, 0.000127279609, -3.15601988e-19, -0.000230311749, -0.000350758596, -0.000144944641, 0.000345332321, 0.000726516358, 0.000522296569, -0.000332645498, -0.00122983803, -0.00124733531, 2.0124973e-18, 0.00173879014, 0.00239273443, 0.00090546347, -0.00199663362, -0.00392134215, -0.00265054132, 0.00159683759, 0.00561410264, 0.00544016626, -5.61483369e-18, -0.00701058067, -0.00933034045, -0.0034279032, 0.00736694572, 0.0141577343, 0.00940396723, -0.0055932894, -0.0195147769, -0.0188774457, 9.79273599e-18, 0.0247888553, 0.0337926455, 0.012887447, -0.0292653535, -0.0609200002, -0.0454760365, 0.0322729108, 0.150304597, 0.257065046, 0.299998681, 0.257065046, 0.150304597, 0.0322729108, -0.0454760365, -0.0609200002, -0.0292653535, 0.012887447, 0.0337926455, 0.0247888553, 9.79273599e-18, -0.0188774457, -0.0195147769, -0.0055932894, 0.00940396723, 0.0141577343, 0.00736694572, -0.0034279032, -0.00933034045, -0.00701058067, -5.61483369e-18, 0.00544016626, 0.00561410264, 0.00159683759, -0.00265054132, -0.00392134215, -0.00199663362, 0.00090546347, 0.00239273443, 0.00173879014, 2.0124973e-18, -0.00124733531, -0.00122983803, -0.000332645498, 0.000522296569, 0.000726516358, 0.000345332321, -0.000144944641, -0.000350758596, -0.000230311749, -3.15601988e-19, 0.000127279609, 0.000105441907, 2.28823796e-05, -2.68701921e-05, -2.48826865e-05, -6.31100836e-06, 8.08096493e-07, -8.75252881e-20];
// os 4: 129 taps, -6 dB at 0.225 of the output rate x2; stop band (above the output Nyquist) -28 dB, pass band to 0.35 x Nyquist within -0.00 dB
#[rustfmt::skip]
const DEC4: [f32; 129] = [-6.56439655e-20, 5.72997358e-07, -6.99096832e-07, -7.80480479e-06, -1.86620147e-05, -2.27195914e-05, -6.90889052e-06, 3.2296774e-05, 7.90814293e-05, 0.000100290545, 6.28480104e-05, -4.0444995e-05, -0.00017273381, -0.000258957751, -0.000221035681, -2.92380599e-05, 0.000258999238, 0.000502986931, 0.000537611423, 0.000267788991, -0.000249484121, -0.00079045621, -0.00104688745, -0.000783895442, 1.50937296e-18, 0.00100560621, 0.001723683, 0.0016721056, 0.000679097597, -0.000939964624, -0.00244016124, -0.00296243326, -0.00198790597, 0.000293985808, 0.00293010967, 0.00456086801, 0.00408012466, 0.00129608043, -0.00277137618, -0.00619452172, -0.00699775528, -0.00421593072, 0.00138349884, 0.00736895768, 0.0106183006, 0.00884894942, 0.00199617359, -0.00731728642, -0.0146360826, -0.0156512001, -0.00848590509, 0.0048290051, 0.0185916413, 0.0255758849, 0.0203787107, 0.002560538, -0.021949015, -0.0421209477, -0.0456141559, -0.0237670899, 0.0242046829, 0.0896663054, 0.156574685, 0.206520684, 0.224999009, 0.206520684, 0.156574685, 0.0896663054, 0.0242046829, -0.0237670899, -0.0456141559, -0.0421209477, -0.021949015, 0.002560538, 0.0203787107, 0.0255758849, 0.0185916413, 0.0048290051, -0.00848590509, -0.0156512001, -0.0146360826, -0.00731728642, 0.00199617359, 0.00884894942, 0.0106183006, 0.00736895768, 0.00138349884, -0.00421593072, -0.00699775528, -0.00619452172, -0.00277137618, 0.00129608043, 0.00408012466, 0.00456086801, 0.00293010967, 0.000293985808, -0.00198790597, -0.00296243326, -0.00244016124, -0.000939964624, 0.000679097597, 0.0016721056, 0.001723683, 0.00100560621, 1.50937296e-18, -0.000783895442, -0.00104688745, -0.00079045621, -0.000249484121, 0.000267788991, 0.000537611423, 0.000502986931, 0.000258999238, -2.92380599e-05, -0.000221035681, -0.000258957751, -0.00017273381, -4.0444995e-05, 6.28480104e-05, 0.000100290545, 7.90814293e-05, 3.2296774e-05, -6.90889052e-06, -2.27195914e-05, -1.86620147e-05, -7.80480479e-06, -6.99096832e-07, 5.72997358e-07, -6.56439655e-20];
const DEC_TAPS_MAX: usize = DEC4.len();
const HIST: usize = DEC_TAPS_MAX - 1 + OS_MAX as usize * BLOCK;

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Clarinet {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// as set (preset, live edits)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP
	ps: [f32; NPARAMS],
	/// the host's (init): the bore delay lines
	bulk: *mut BulkMemory,
	sr: f32,
	dt: f32,
	pi_sr: f32,
	ctrl_dt: f32,
	/// a slur's fingering change, in blocks (GLIDE_S)
	glide_n: i32,
	st: Steps,
	low_note: f32,
	lv_c: SvfCoef,
	ty_c: SvfCoef,
	tone_c: SvfCoef,
	/// tone filter (shared: every voice plays the same preset)
	t1: f32,
	t2: f32,
	dc: f32,
	dc_c: f32,
	vs: [VoiceState; MAX_VOICES],
	vout: [f32; BLOCK],
	mix: [f32; BLOCK],
	// below OS_RATE the model runs at os x the host's rate, the output decimated (DEC2..4 by os,
	// ntap taps; hist: the last ntap - 1 samples of the model's output, then a block of os x BLOCK)
	os: i32,
	ntap: i32,
	hist: [f32; HIST],
	/// mouth pressure at the control points
	gmc: [f32; NCTRL],
	/// tongue gate at the control points
	gtc: [f32; NCTRL],
	/// tongue noise at the control points
	tnc: [f32; NCTRL],
	/// turbulence at the control points
	brc: [f32; NCTRL],
}

// ---------------------------------------------------------------------------------------------
// helpers (no libm)

#[inline(always)]
fn clampr(x: f32, lo: f32, hi: f32) -> f32 {
	rmin(rmax(x, lo), hi)
}

/// log2 for x > 0 (error ~1e-4)
#[inline(always)]
fn log2s(x: f32) -> f32 {
	let i = x.to_bits();
	let ex = ((i >> 23) & 255) as i32 as f32 - 127.0;
	let m = f32::from_bits((i & 0x007F_FFFF) | 0x3F80_0000); // mantissa in [1, 2)
	ex + 1.44269504 * (-1.7417939 + (2.8212026 + (-1.4699568 + (0.44717955 - 0.056570851 * m) * m) * m) * m)
}

#[inline(always)]
fn note_freq(note: f32) -> f32 {
	8.1757989 * math::fastpow2(note * (1.0 / 12.0))
}

/// atan(x), any sign (max error ~1e-5)
fn atans(x: f32) -> f32 {
	let ax = x.abs();
	let inv = ax > 1.0;
	let t = if inv { 1.0 / ax } else { ax };
	let t2 = t * t;
	let a = t * (0.9998660 + t2 * (-0.3302995 + t2 * (0.1801410 + t2 * (-0.0851330 + t2 * 0.0208351))));
	let r = if inv { 1.5707963 - a } else { a };
	if x < 0.0 { -r } else { r }
}

fn atan2s(y: f32, x: f32) -> f32 {
	if x > 0.0 {
		return atans(y / x);
	}
	if x < 0.0 {
		return if y >= 0.0 { atans(y / x) + PI } else { atans(y / x) - PI };
	}
	if y > 0.0 {
		0.5 * PI
	} else if y < 0.0 {
		-0.5 * PI
	} else {
		0.0
	}
}

/// an angle wrapped into [-pi, pi]
fn wrapp(a: f32) -> f32 {
	let mut t = a * (0.5 / PI);
	t -= (t + if t >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
	t * 2.0 * PI
}

/// sin of y in [-pi/2, pi/2]
#[inline(always)]
fn sinh_(y: f32) -> f32 {
	let y2 = y * y;
	y * (1.0 + y2 * (-0.16666667 + y2 * (0.0083333310 + y2 * (-0.00019840874 + y2 * 2.7525562e-6))))
}

/// sin and cos of any angle (error ~1e-6)
fn sincosr(a: f32) -> (f32, f32) {
	let x = wrapp(a); // [-pi, pi]
	let mut ys = x;
	if ys > 0.5 * PI {
		ys = PI - ys;
	} else if ys < -0.5 * PI {
		ys = -PI - ys;
	}
	let s = sinh_(ys);
	let mut yc = x + 0.5 * PI; // cos x = sin(x + pi/2)
	if yc > PI {
		yc -= 2.0 * PI;
	}
	if yc > 0.5 * PI {
		yc = PI - yc;
	} else if yc < -0.5 * PI {
		yc = -PI - yc;
	}
	(s, sinh_(yc))
}

#[inline(always)]
fn block_noise(r: &mut u32) -> f32 {
	*r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
	*r as i32 as f32 * 4.656613e-10
}

#[inline(always)]
fn sat(x: f32) -> f32 {
	let x = clampr(x, -1.5, 1.5);
	x * (1.0 - 0.148148148 * x * x)
}

#[derive(Clone, Copy)]
struct Cx {
	re: f32,
	im: f32,
}
#[inline(always)]
fn cx(re: f32, im: f32) -> Cx {
	Cx { re, im }
}
#[inline(always)]
fn cmul(a: Cx, b: Cx) -> Cx {
	cx(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re)
}
#[inline(always)]
fn cinv(a: Cx) -> Cx {
	let d = 1.0 / rmax(a.re * a.re + a.im * a.im, 1e-30);
	cx(a.re * d, -a.im * d)
}
#[inline(always)]
fn cexpi(a: f32) -> Cx {
	let (s, c) = sincosr(a);
	cx(c, s)
}

// ---------------------------------------------------------------------------------------------
// setup

/// a voice's four delay lines
struct Lines<'a> {
	a_dn: &'a mut [f32; ALEN],
	a_up: &'a mut [f32; ALEN],
	b_dn: &'a mut [f32; BLEN],
	b_up: &'a mut [f32; BLEN],
}

fn lines(b: &mut BulkMemory, v: usize) -> Option<Lines<'_>> {
	Some(Lines { a_dn: b.a_dn.get_mut(v)?, a_up: b.a_up.get_mut(v)?, b_dn: b.b_dn.get_mut(v)?, b_up: b.b_up.get_mut(v)? })
}

fn reset_voice(s: &mut VoiceState, l: Option<Lines>) {
	s.x1 = 0.0;
	s.x2 = 0.0;
	s.pe = 0.0;
	s.gam = 0.0;
	s.radiation = 0.0;
	s.q = 0.0;
	s.aprev = 0.0;
	s.hole = 0.0;
	s.hole_t = 0.0;
	s.l1 = 0.0;
	s.l2 = 0.0;
	s.ls = 0.0;
	s.rprev = 0.0;
	s.uprev = 0.0;
	s.db = 100.0;
	s.dbp = 100.0;
	s.nbu = 50;
	s.da = 20;
	s.mode = 1;
	s.w = 0;
	s.lv1 = 0.0;
	s.lv2 = 0.0;
	s.amp = 0.0;
	s.bgate = 0.0;
	s.gt = 1.0;
	s.gt_rate = 0.0;
	s.acc = 0.0;
	s.tn = 0.0;
	s.accf = 0.0;
	s.ty1 = 0.0;
	s.ty2 = 0.0;
	s.gth = 0.34;
	s.vneg = 0.0;
	s.level = 0.0;
	s.jn = 0.0;
	s.dr = 0.0;
	s.spk = 0.0;
	s.spk_t = 0.0;
	s.pk = 0.0;
	s.um = 0.0;
	s.nl = 0.0;
	s.tcl = -1e4;
	s.xlp = 0.0;
	s.xhp = 0.0;
	s.xprev = 0.0;
	s.tlast = -1e4;
	s.pprev = 0.0;
	s.trim = 0.0;
	s.held_prev = 0;
	if let Some(l) = l {
		l.a_dn.fill(0.0);
		l.a_up.fill(0.0);
		l.b_dn.fill(0.0);
		l.b_up.fill(0.0);
	}
}

// ---------------------------------------------------------------------------------------------
// the bore seen from the reed at one frequency

struct Bore {
	/// the lattice's (and walls') reflection at the note
	rend: Cx,
	/// the register hole's admittance re the bore's, x its openness
	yh: Cx,
	/// the note (radians per sample)
	w0: f32,
	/// section A's round trip (samples)
	da2: f32,
}

/// the reflection at the reed for a section B round trip db
fn gamma_in(b: &Bore, db: f32) -> Cx {
	let gb = cmul(b.rend, cexpi(-b.w0 * db));
	let mut gj = gb;
	if b.yh.re != 0.0 || b.yh.im != 0.0 {
		// the shunt: pJ = 1 / (1 / (1 + gb) + y / 2), the reflection pJ - 1
		let one_gb = cx(1.0 + gb.re, gb.im);
		let inv = cinv(one_gb);
		let pj = cinv(cx(inv.re + 0.5 * b.yh.re, inv.im + 0.5 * b.yh.im));
		gj = cx(pj.re - 1.0, pj.im);
	}
	cmul(gj, cexpi(-b.w0 * b.da2))
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block unless said, at the model's rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the parameters' glide (~13 ms), the tone holes' moves, the level's follower
	glide: f32,
	hole: f32,
	level: f32,
	/// the breath's life (blocks of 32 at 48 kHz): a fast flutter and a slow wander, each about unit
	/// variance
	jitter: NoiseStep,
	drift: NoiseStep,
	/// per sample: the reed motion's high-pass, the mean flow (the breath noise's share)
	xhp: f32,
	um: f32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			glide: step48(0.05, r48),
			hole: step48(0.2, r48),
			level: step48(0.05, r48),
			jitter: NoiseStep::at(0.15, 4.5, r48),
			drift: NoiseStep::at(0.004, 40.0, r48),
			xhp: step48(0.004, r48),
			um: step48(0.002, r48),
		}
	}
}

struct Ctx<'a> {
	p: &'a [f32; NPARAMS],
	sr: f32,
	dt: f32,
	pi_sr: f32,
	ctrl_dt: f32,
	glide_n: i32,
	st: Steps,
	low: f32,
	lv_c: SvfCoef,
	ty_c: SvfCoef,
	sustain: f32,
}

/// the engine's buffers a voice's block writes
struct Bufs<'a> {
	vout: &'a mut [f32; BLOCK],
	mix: &'a mut [f32; BLOCK],
	gmc: &'a mut [f32; NCTRL],
	gtc: &'a mut [f32; NCTRL],
	tnc: &'a mut [f32; NCTRL],
	brc: &'a mut [f32; NCTRL],
}

// ---------------------------------------------------------------------------------------------
// one voice, one block

fn process_voice(s: &mut VoiceState, cc: &NoteControls, e: &Ctx, l: Lines, bf: &mut Bufs) {
	let pp = e.p;
	let pres = clampr(cc.pressure, 0.0, 1.5);
	// (a released note's rate is never positive: NoteControls; negative values set the release speed)
	let pressure_rate = clampr(cc.pressure_rate, -1.0, 1.0);
	let vp1 = rmax(pressure_rate - 0.02, 0.0);
	// Gradual tongue motion at a light strike, a quicker opening with a
	// stronger accent as the player increases attack velocity.
	let strike = vp1 / (0.43 + vp1);
	let vplev = rmin(rmax(pp[TONGUE], 0.0) * strike, 1.0);
	let vnlev = rmin(rmax(pp[TONGUE_NOISE], 0.0) * strike, 1.0);
	let low = e.low;
	// a slur changes the fingering over GLIDE_S (NoteGlide: at once, the reed slaps shut once)
	let mut note = clampr(s.glide.next(cc.pitch, pres > 0.0, e.glide_n), 0.0, 132.0);
	while note > low + 46.0 {
		note -= 12.0;
	}
	while note < 28.0 {
		note += 12.0; // (the delay lines' longest bore)
	}
	let held = pres > 0.0;
	let mut start = false;
	if s.active == 0 {
		if !held && vplev <= 0.0 {
			s.starts = cc.starts; // (silent: the host's count adopted, no new note)
			s.bore_note = note;
			s.held_prev = 0;
			return;
		}
		s.active = 1;
		start = true;
	}
	let onset = held && s.held_prev == 0; // a new breath (from silence or a ringing tail)
	s.held_prev = held as i32;

	// ---- block rate: the fingering, the reed, the bore for this note ---------------------------
	// a new note (NoteControls::starts): the pitch moving, however far, is the same note bent
	let new_note = start || cc.starts != s.starts;
	s.starts = cc.starts;
	// the bore solved afresh (its first guess, four Newton steps, section B's split made again and
	// its delay not ramped): for a new note, and for a move of a semitone or more in a block. That
	// is the solver's reach, not a new note: one step a block, each at most a tenth of the
	// fingering, follows a slower move from where the bore was
	let bore_retune = new_note || (note - s.bore_note).abs() >= 1.0;
	s.bore_note = note;
	if new_note && !start && held && !onset {
		s.acc = rmax(s.acc, pp[SLUR]); // legato change: a small articulation
	}
	if new_note {
		s.vneg = 0.0;
	}
	if start {
		s.radiation = 0.0;
		s.x1 = 0.0;
		s.x2 = 0.0;
		s.pe = 0.0;
		s.lv1 = 0.0;
		s.lv2 = 0.0;
		s.amp = 0.0;
		s.bgate = 0.0;
		s.gam = 0.0;
		s.acc = 0.0;
		s.accf = 0.0;
		s.tn = 0.0;
		s.spk = 0.0;
		s.spk_t = 0.0;
		s.pk = 0.0;
		s.um = 0.0;
		s.nl = 0.0;
		s.tcl = -1e4;
	}
	// the tongue: a strike holds the reed and lets it go (faster for a harder one); a press without
	// one is a breath attack
	if onset || (held && vplev > s.acc + 0.05) {
		if vplev > 0.05 {
			s.gt = 0.0;
			s.gt_rate = rmin(e.ctrl_dt / rmax(pp[TONGUE_T] * math::fastpow2(-4.0 * vplev), 0.0005), 1.0);
		} else if onset {
			s.gt = 1.0;
		}
	}

	let by = clampr(cc.timbre, -1.0, 1.0);
	if start {
		s.ty1 = 0.0;
		s.ty2 = by;
	}
	let (_, tmb) = svf_tick(by, &mut s.ty1, &mut s.ty2, &e.ty_c);
	let tmb = clampr(tmb, -1.0, 1.0);
	// the breath's life: a fast flutter and a slow wander (each about unit variance)
	e.st.jitter.tick(&mut s.jn, block_noise(&mut s.rng));
	s.jn = clampr(s.jn, -4.0, 4.0);
	e.st.drift.tick(&mut s.dr, block_noise(&mut s.rng));
	s.dr = clampr(s.dr, -4.0, 4.0);
	let wander = clampr(pp[WANDER], 0.0, 0.2);
	let wob = 1.0 + wander * (0.4 * s.jn + 0.8 * s.dr);

	// the fingering: register by the note re the lowest (the register is kept through bends)
	if new_note {
		let rel = note - low;
		// above the clarion's top a short quarter-wave tube (the altissimo's vented fingerings leave
		// one strong resonance at the note)
		s.mode = if rel < 18.5 || rel >= clampr(pp[ALT_REL], 19.0, 40.0) { 1 } else { 3 };
	}
	if new_note {
		s.trim = 0.0;
		s.tlast = -1e4;
	}
	// The jaw follows the breath slowly. Only the player's timbre input
	// gets the full embouchure bend, even on a very unsettled breath.
	let jaw = wander * s.dr;
	let cents = pp[TUNE] + pp[EMB_BEND] * tmb + 10.0 * jaw;
	let fnote = rmin(note_freq(note) * math::fastpow2(cents * (1.0 / 1200.0)), 0.2 * e.sr); // the note played
	let f0 = rmin(fnote * math::fastpow2(s.trim * (1.0 / 1200.0)), 0.2 * e.sr); // the bore's aim
	let w0 = 2.0 * PI * f0 * e.dt;
	let oct = (note - low - 12.0) * (1.0 / 12.0);
	// the embouchure: forward firms the lip, the opening H x e (zeta ~ sqrt(H), p_M ~ H)
	let firmness = clampr(pp[EMB], -2.0, 2.0) * clampr(tmb + jaw, -1.0, 1.0);
	let eo = math::fastpow2(-firmness);
	// Extend the lowest fingering with its reed opening. Extrapolating the
	// register law below the bell can close the reed before it speaks.
	let zeta = clampr(pp[ZETA] * math::fastpow2(pp[ZETA_REG] * rmax(oct, -1.0)), 0.02, 2.0) * math::sqrt(eo);
	// reed: a two-pole resonator of unit static gain, driven by the last sample's pressure
	let (ra1, ra2, rb0, hr) = {
		let wr = 2.0 * PI * clampr(pp[REED_HZ], 300.0, 0.3 * e.sr) * e.dt;
		let qr = clampr(pp[REED_Q], 0.02, 1.5);
		let rr = math::fastpow2(-1.442695 * 0.5 * qr * wr);
		let (_sn, cs) = sincosr(wr * math::sqrt(1.0 - 0.25 * qr * qr));
		let ra1 = 2.0 * rr * cs;
		let ra2 = rr * rr;
		let rb0 = 1.0 - ra1 + ra2;
		// its response at the note: b0 z^-1 / (1 - a1 z^-1 + a2 z^-2)
		let (z1, z2) = (cexpi(-w0), cexpi(-2.0 * w0));
		let hr = cmul(cx(rb0 * z1.re, rb0 * z1.im), cinv(cx(1.0 - ra1 * z1.re + ra2 * z2.re, -ra1 * z1.im + ra2 * z2.im)));
		(ra1, ra2, rb0, hr)
	};
	// the lattice cutoff (a two-pole) and the walls (a one-pole fitted to exp(-alpha(f) L) at f0
	// and 6 f0, alpha ~ sqrt(f) / r): the round trip D of the fingering
	let t0 = math::tan(rmin(0.5 * w0, 1.3));
	// Model the jaw's change in colour in the reflection too, so the length
	// solver compensates for its phase and each finger can have its own tilt.
	let gs = math::tan(e.pi_sr * clampr(pp[LAT_HZ] / eo, 100.0, 0.4 * e.sr));
	let lq = clampr(pp[LAT_Q], 0.3, 0.7071);
	let lc = svf_from_g(gs, lq);
	// A wide slide can take the vented third resonance outside its
	// stable range. Fold out a full period of round trip and follow the
	// same pitch on the shorter tube until the next fingering. Keep the
	// register, tracking trim and tongue state of the held note.
	let vented = s.mode == 3 && (new_note || s.hole_t > 0.0);
	let fold = vented && (note - low < 16.0 || note - low > clampr(pp[ALT_REL], 19.0, 40.0) + 2.0);
	let open = vented && !fold;
	let bore_retune = bore_retune || fold;
	let dfing = (if open { 3.0 } else { 1.0 }) * 0.5 * e.sr / f0; // the fingering's round trip (samples)
	let (g0, gl_k) = {
		let lrt = dfing * e.dt * C0; // metres
		let kw = rmax(pp[WALL], 0.0) * 2.96e-5 / (clampr(pp[BORE_R], 2.0, 30.0) * 0.001) * lrt;
		let (f1, f2) = (f0, rmin(6.0 * f0, 0.4 * e.sr));
		let a1 = math::fastpow2(-1.442695 * kw * math::sqrt(f1));
		let a2 = math::fastpow2(-1.442695 * kw * math::sqrt(f2));
		let rho = (a1 * a1) / rmax(a2 * a2, 1e-12);
		let mut fc = 0.45 * e.sr;
		if rho > 1.0001 {
			let fc2 = (f2 * f2 - rho * f1 * f1) / (rho - 1.0);
			fc = if fc2 > 1.0 { rmin(math::sqrt(fc2), 0.45 * e.sr) } else { f2 };
		}
		let g0 = rmin(a1 * math::sqrt(1.0 + (f1 / fc) * (f1 / fc)), 0.999);
		let gl = math::tan(e.pi_sr * rmin(fc, 0.42 * e.sr));
		let gl_k = gl / (1.0 + gl);
		// the end's reflection at the note: -g0 / (1 + i W_l) / (1 - W_s^2 + i W_s / Q)
		let (wl, ws) = (t0 / gl, t0 / gs);
		let rend = cmul(cinv(cx(1.0, wl)), cinv(cx(1.0 - ws * ws, ws / lq)));
		let rend = cx(-g0 * rend.re, -g0 * rend.im);
		// register hole: open in the clarion and above
		s.hole_t = if open { 1.0 } else { 0.0 };
		if new_note || fold {
			s.hole = s.hole_t;
			if fold {
				s.q = 0.0;
			}
		}
		let tau = clampr(pp[REG_TAU], 0.05, 20.0) * 0.001;
		let ww = 2.0 * e.sr * t0; // warped
		let rh = clampr(pp[REG_R], 0.0, 5.0);
		let yh = if s.hole > 0.0 { cinv(cx(rh, ww * tau)) } else { cx(0.0, 0.0) };
		let yh = cx(yh.re * s.hole, yh.im * s.hole);
		let mut b = Bore { rend, yh, w0, da2: 0.0 };
		// the fingering's round trip less the end's phase delay
		let deff = dfing + atan2s(-b.rend.im, -b.rend.re) / w0; // (arg of the positive reflection)
		if bore_retune {
			s.da = clampr(pp[REG_POS] / C0 * e.sr + 0.5, 2.0, (ALEN - 2) as f32) as i32;
			// With the vent shut the split is acoustically transparent. Use
			// spare delay in A for long bass fingerings at high sample rates.
			if !open {
				let need = 0.5 * deff - (BLEN - 4) as f32 + 2.0;
				s.da = clampr(need, s.da as f32, (ALEN - 2) as f32) as i32;
			}
			// a short fingering: section A as long as it can be (the hole's place matters only open)
			let amax = (0.5 * (deff - 4.0)) as i32;
			if s.da > amax {
				s.da = if amax < 1 { 1 } else { amax };
			}
		}
		b.da2 = 2.0 * s.da as f32;
		// the oscillation condition at the note: Im(Y_in) = Im(Y_reed), Y = (1 - G) / (1 + G);
		// Y_reed = zeta sqrt(gamma) H_r - zeta (1 - gamma) / (2 sqrt(gamma)): the reed's reactance
		let gm = clampr(if s.gam > 0.05 { s.gam } else { s.gth }, 0.05, 1.5);
		let yri = zeta * math::sqrt(gm) * hr.im;
		let (lim_lo, lim_hi) = (3.0f32, (BLEN - 4) as f32);
		if bore_retune {
			s.db = clampr(deff - b.da2, lim_lo, 2.0 * lim_hi); // the first guess
		}
		let iters = if bore_retune { 4 } else { 1 };
		let mut db = s.db;
		let solve = |b: &Bore, db: &mut f32, n: i32| -> Cx {
			let mut gin = gamma_in(b, *db);
			for _ in 0..n {
				let mag = math::sqrt(gin.re * gin.re + gin.im * gin.im);
				let opm = 1.0 + mag;
				let phi_t = clampr(-yri * opm * opm / (2.0 * rmax(mag, 0.05)), -0.5, 0.5);
				let f = wrapp(atan2s(gin.im, gin.re) - phi_t);
				let g2 = gamma_in(b, *db + 0.5);
				let mut der = wrapp(atan2s(g2.im, g2.re) - atan2s(gin.im, gin.re)) * 2.0;
				if der > -0.2 * w0 {
					der = -w0;
				}
				*db = clampr(*db - clampr(f / der, -0.1 * dfing, 0.1 * dfing), lim_lo, 2.0 * lim_hi);
				gin = gamma_in(b, *db);
			}
			gin
		};
		let mut gin = solve(&b, &mut db, iters);
		// a short tube (the register hole shut, so where the bore is split doesn't matter): when
		// section B can't get any shorter, section A gives it samples back (else the bore stays too
		// long, flat, with the ear's trim at its end)
		let mut g = 0;
		while g < 16 && !open && db <= lim_lo + 1e-3 && s.da > 1 {
			s.da -= 1;
			b.da2 = 2.0 * s.da as f32;
			db += 2.0;
			if !bore_retune {
				s.dbp += 2.0; // (the block's ramp starts where the bore was)
			}
			gin = solve(&b, &mut db, 2);
			g += 1;
		}
		s.db = db;
		if bore_retune {
			s.dbp = db;
			s.nbu = (0.5 * db) as i32;
		} else {
			// A series of small moves can exhaust either end of the fractional
			// delay. Move the junction just far enough to keep the full round
			// trip playable without restarting the reed or changing register.
			let down = db - s.nbu as f32;
			if down < 2.0 {
				s.nbu = (db - 2.0) as i32;
			} else if down > lim_hi {
				s.nbu = lim_hi as i32 - (2.0 * lim_hi - db) as i32;
			}
		}
		// the threshold: zeta (3 gamma - 1) / (2 sqrt(gamma)) = 1 / Zp (the quasi-static reed)
		let mag = rmin(math::sqrt(gin.re * gin.re + gin.im * gin.im), 0.995);
		let zp = (1.0 + mag) / (1.0 - mag);
		let bq = 2.0 / (zeta * zp);
		let sq = (bq + math::sqrt(bq * bq + 12.0)) * (1.0 / 6.0);
		s.gth = clampr(sq * sq, 0.2, 0.9);
		(g0, gl_k)
	};
	// the register hole's shunt (trapezoidal): q' = (a - (r + 1/2) q) / tau
	let (cq, ca) = {
		let tau = clampr(pp[REG_TAU], 0.05, 20.0) * 0.001;
		let gg = 0.5 * e.dt / tau;
		let k = clampr(pp[REG_R], 0.0, 5.0) + 0.5;
		((1.0 - gg * k) / (1.0 + gg * k), gg / (1.0 + gg * k))
	};

	// ---- control rate: breath, tongue, accent ----------------------------------------------------
	if pressure_rate > 0.1 {
		s.vneg = 0.0;
	}
	// MIDI sends the release velocity with pressure already at zero.
	if pressure_rate < 0.0 {
		s.vneg = rmax(s.vneg, -pressure_rate);
	}
	let ped = clampr(e.sustain, 0.0, 1.0);
	let rel_tc = rmax(pp[REL] + pp[REL_PED] * ped * ped, 0.004) / (1.0 + 3.0 * s.vneg);
	let fac = 1.0 - e.ctrl_dt / (if held { 0.03 } else { rel_tc });
	let fac_acc = 1.0 - e.ctrl_dt / rmax(pp[ACC_T], 0.005);
	let fac_tn = 1.0 - e.ctrl_dt / clampr(pp[T_LEN], 0.001, 0.05);
	let fac_sp = rmin(e.ctrl_dt / 0.002, 1.0);
	let (tg, bpre) = (clampr(pp[T_GATE], 0.0, 1.0), clampr(pp[BREATH_PRE], 0.0, 4.0));
	let br = rmax(pp[BREATH], 0.0);
	let fac_bg = rmin(e.ctrl_dt / (if held { 0.004 } else { rel_tc }), 1.0);
	let pcl = pres * (pp[PC_A] + pp[PC_B] * pres);
	let g_lo = s.gth * clampr(pp[P_SOFT], 0.5, 3.0);
	let g_hi = rmax(clampr(pp[G_LOUD] * math::fastpow2(pp[G_REG] * oct), 0.1, 1.5), g_lo + 0.02);
	let pcv = clampr(pp[P_CURVE], 0.3, 3.0);
	{
		let (mut lv1, mut lv2, mut amp, mut acc, mut accf, mut tn, mut bg, mut gt, mut sp) =
			(s.lv1, s.lv2, s.amp, s.acc, s.accf, s.tn, s.bgate, s.gt, s.spk);
		let fac_af = rmin(e.ctrl_dt / rmax(rmax(pp[TONGUE_T], 0.0005) * math::fastpow2(-4.0 * acc), 0.001), 1.0);
		let lcv = e.lv_c;
		let (spk_t, gt_rate) = (s.spk_t, s.gt_rate);
		for k in 0..NCTRL {
			acc = rmax(acc * fac_acc, vplev);
			tn = rmax(tn * fac_tn, vnlev);
			sp += fac_sp * (spk_t - sp);
			let (_, ls) = svf_tick(rmin(pcl, 2.0), &mut lv1, &mut lv2, &lcv);
			amp = rmax(rmax(ls, 0.0), amp * fac);
			accf += fac_af * (pp[ACC_AMP] * acc - accf);
			bg += fac_bg * ((if held { 1.0 } else { 0.0 }) - bg);
			gt += gt_rate * (1.0 - gt);
			// breath -> mouth pressure (amp^p_curve: math::fastpow2(p_curve log2 amp) without libm)
			let a = rmin(amp + accf, 1.5);
			let ap = if pcv != 1.0 && a > 1e-6 { math::fastpow2(pcv * log2s(a)) } else { a };
			// The player compensates for the changed threshold as the jaw moves.
			// Scale the extra push, leaving a dark tongued note enough air to start.
			let drive = g_lo + (g_hi - g_lo) * ap / eo;
			// A soft attack can spend the whole note just at threshold, especially
			// with the register vent open. Supply an initial push, then let the
			// reed's oscillation take over. Follow the smoothed breath into release.
			let air = clampr((a - 0.006) * 32.0, 0.0, 1.0);
			let attack = if open { 0.20 } else { 0.15 - 0.10 * clampr(oct, -1.0, 0.25) };
			let floor = s.gth + attack * (1.0 - 0.62 * sp);
			let drive = drive + air * rmax(floor - drive, 0.0);
			bf.gmc[k] = clampr(bg * drive * wob, 0.0, 1.6);
			bf.gtc[k] = gt;
			// the "t" and the turbulence before and after the reed speaks
			bf.tnc[k] = pp[T_NOISE] * tn * tn * (1.0 - tg * sp);
			// As the player runs out of air the reed stops oscillating, but the
			// model still supplies threshold pressure. Taper the unvoiced hiss.
			let supply = rmin(0.22 + 5.0 * a, 1.0);
			bf.brc[k] = br * (bpre * supply + (1.0 - bpre * supply) * sp);
		}
		s.lv1 = lv1;
		s.lv2 = lv2;
		s.amp = amp;
		s.acc = acc;
		s.accf = accf;
		s.tn = tn;
		s.spk = sp;
		s.bgate = bg;
		s.gt = gt;
	}

	// ---- audio rate: reed, bore, register hole, lattice, radiation -------------------------------
	let Lines { a_dn: ad, a_up: au, b_dn: bd, b_up: bu } = l;
	let (mut x1, mut x2, mut pe, mut q, mut aprev, mut l1, mut l2, mut lsv, mut rprev) =
		(s.x1, s.x2, s.pe, s.q, s.aprev, s.l1, s.l2, s.ls, s.rprev);
	let (mut gam, mut pk, mut tcl, mut um, mut nl) = (s.gam, s.pk, s.tcl - BLOCK as f32, s.um, s.nl);
	let (k_xhp, k_um) = (e.st.xhp, e.st.um);
	let bmod = clampr(pp[BREATH_MOD], 0.0, 1.0);
	let a_nhp = rmin(2.0 * PI * clampr(pp[BREATH_HP], 0.0, 0.25 * e.sr) * e.dt, 1.0);
	let k_pk = 1.0 - 0.5 * fnote * e.dt; // (the peak held over about two periods)
	let (mut w, mut nr) = (s.w, s.nrng);
	let (da, nbu) = (s.da as u32, s.nbu as u32);
	// section B's downward (fractional) delay ramps over the block
	let dd0 = clampr(s.dbp - s.nbu as f32, 2.0, (BLEN - 4) as f32);
	let dd1 = clampr(s.db - s.nbu as f32, 2.0, (BLEN - 4) as f32);
	let ddd = (dd1 - dd0) * (1.0 / BLOCK as f32);
	let mut dd = dd0;
	let hole = s.hole;
	let ztz = zeta;
	let lay = clampr(pp[LAY], 0.0, 20.0);
	let tf = clampr(pp[TONGUE_F], 0.0, 5.0);
	let gain = clampr(pp[GAIN], 0.0, 100.0) * eo;
	// Some of the asymmetric reed flow is audible directly through the
	// mouthpiece. The edge comes forward with firmer embouchure and in the
	// upper register. Keep it out of the loop that sets the pitch.
	let edge = clampr(0.65 + 0.56 * oct + 1.15 * firmness + 0.52 * s.acc, 0.0, 1.35);
	// The oscillating reed can hold nearly the same amplitude down to its
	// threshold, then collapse abruptly. Let the flow shape the radiated
	// level as well, without starving the feedback loop on soft attacks.
	let support = rmin(s.amp + s.accf, 1.0);
	let target = rmin(0.22 + 1.22 * support, 0.98) * (1.0 + 0.20 * s.acc);
	// Differentiation at the bell favours the high fingerings. Ease the jump
	// into altissimo on a very soft breath and keep the long tube audible.
	let quiet = clampr((0.28 - support) * 5.0, 0.0, 1.0);
	let target = target * (1.0 - quiet * clampr(0.35 * oct, -0.4, 0.37));
	// At zero aftertouch MIDI holds one pressure step to keep the key down.
	// Fade the radiated air over the last two steps of smoothed pressure.
	// Keep the bore ringing internally so a new breath needs no strike.
	let scaled = |p: f32| p * (pp[PC_A] + p * pp[PC_B]);
	let minimum = scaled(1.0 / 127.0);
	let faint = clampr((support - minimum) / rmax(scaled(3.0 / 127.0) - minimum, 1e-6), 0.0, 1.0);
	let target = target * faint;
	let mut radiation = if fold { 0.0 } else { s.radiation };
	let mut uprev = s.uprev;
	// The vent closing moves the reflection by about half a cycle.
	// Let that wave settle before bringing the bell back up.
	let target = if s.mode == 3 && !open { rmin(target, radiation + 160.0 * BLOCK as f32 * e.dt) } else { target };
	let step = (target - radiation) / BLOCK as f32;
	s.radiation = target;
	let mut peak = 0.0f32;
	// pitch tracker: mouthpiece pressure low-passed (~1.3 f), DC removed, upward zero crossings
	let a_lp = clampr(2.0 * PI * 1.3 * fnote * e.dt, 0.001, 0.9);
	// On the folded bass tube the third harmonic can cross zero twice
	// more in each cycle. Reject those short intervals before they replace
	// the last good crossing and leave the bend's tuning trim stuck.
	let min_period = if s.mode == 3 && !open && low == INSTRUMENT_LOW[1] { 0.78 * e.sr / fnote } else { 0.0 };
	let (mut xlp, mut xhp, mut xprev, mut tlast, mut pprev) = (s.xlp, s.xhp, s.xprev, s.tlast - BLOCK as f32, s.pprev);
	let mut ncross = 0;
	let mut per_sum = 0.0f32;
	for (k, out) in bf.vout.as_chunks_mut::<CTRL>().0.iter_mut().enumerate() {
		let dg = (bf.gmc[k] - gam) * (1.0 / CTRL as f32);
		let gtk = bf.gtc[k];
		let tnl = bf.tnc[k];
		let brk = bf.brc[k];
		let tpush = tf * (1.0 - gtk);
		for (j, o) in out.iter_mut().enumerate() {
			gam += dg;
			// the reed: driven by the last sample's pressure difference, the lay when shut
			let x = clampr(ra1 * x1 - ra2 * x2 + rb0 * pe, -1.6, 2.0);
			x2 = x1;
			x1 = x;
			// the wave from the bore at the reed, and the flow through the slit (exact)
			let pin = au[(w.wrapping_sub(da) & AMASK) as usize];
			let ww = ztz * rmax(1.0 + x, 0.0) * gtk;
			let pd = gam - 2.0 * pin;
			let sq = math::sqrt(ww * ww + 4.0 * pd.abs());
			let mut u = 0.5 * ww * (sq - ww);
			u = if pd < 0.0 { -u } else { u };
			nr = nr.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			let mut nz = nr as i32 as f32 * 4.656613e-10;
			nl += a_nhp * (nz - nl);
			nz -= nl;
			let up = rmax(u, 0.0);
			um += k_um * (up - um);
			u += nz * (brk * (bmod * up + (1.0 - bmod) * um) + tnl * gtk);
			let p = 2.0 * pin + u;
			pe = p - gam - tpush + lay * rmax(-1.0 - x, 0.0);
			xlp += a_lp * (p - xlp);
			xhp += k_xhp * (xlp - xhp);
			{
				let xc = xlp - xhp;
				if xprev < 0.0 && xc >= 0.0 && (k * CTRL + j) as f32 - tlast >= min_period {
					let tc = (k * CTRL + j) as f32 - xc / (xc - xprev);
					if tlast > -4000.0 {
						let per = tc - tlast;
						if (per - pprev).abs() < 0.03 * per {
							// a clean, periodic regime
							per_sum += per;
							ncross += 1;
							tcl = tc;
						}
						pprev = per;
					}
					tlast = tc;
				}
				xprev = xc;
				pk = rmax(xc.abs(), pk * k_pk);
			}
			ad[(w & AMASK) as usize] = pin + u;
			// the register hole (a shunt; shut: a plain junction)
			let a1v = ad[(w.wrapping_sub(da) & AMASK) as usize];
			let b2v = bu[(w.wrapping_sub(nbu) & BMASK) as usize];
			let av = a1v + b2v;
			q = cq * q + ca * hole * (av + aprev);
			aprev = av;
			let pj = av - 0.5 * q;
			au[(w & AMASK) as usize] = pj - a1v;
			bd[(w & BMASK) as usize] = pj - b2v;
			// the lattice end: the wave arriving (Lagrange, 3rd order), its reflection
			dd += ddd;
			let di = dd as i32;
			let fr = dd - di as f32;
			let i0 = w.wrapping_sub(di as u32).wrapping_add(1);
			let y0 = bd[(i0 & BMASK) as usize];
			let y1 = bd[(i0.wrapping_sub(1) & BMASK) as usize];
			let y2 = bd[(i0.wrapping_sub(2) & BMASK) as usize];
			let y3 = bd[(i0.wrapping_sub(3) & BMASK) as usize];
			let (fm1, fm2, fp1) = (fr - 1.0, fr - 2.0, fr + 1.0);
			let h0 = -fr * fm1 * fm2 * (1.0 / 6.0);
			let h1 = fp1 * fm1 * fm2 * 0.5;
			let h2 = -fp1 * fr * fm2 * 0.5;
			let h3 = fp1 * fr * fm1 * (1.0 / 6.0);
			let inc = h0 * y0 + h1 * y1 + h2 * y2 + h3 * y3;
			let (_v1, lp) = svf_tick(inc, &mut l1, &mut l2, &lc);
			let vl = (lp - lsv) * gl_k;
			let lo = vl + lsv;
			lsv = lo + vl;
			let refl = -g0 * lo;
			bu[(w & BMASK) as usize] = refl;
			w = w.wrapping_add(1) & BMASK;
			// radiation: the flow through the open end, differentiated
			let rad = inc - refl;
			radiation += step;
			// Differentiate each path before mixing so moving the embouchure
			// cannot turn the steady part of the air flow into a click.
			let y = (rad - rprev - edge * (u - uprev)) * gain * radiation;
			uprev = u;
			rprev = rad;
			*o = y;
			peak = rmax(peak, y.abs());
		}
	}
	s.x1 = x1;
	s.x2 = x2;
	s.pe = pe;
	s.q = q;
	s.aprev = aprev;
	s.l1 = l1;
	s.l2 = l2;
	s.ls = lsv;
	s.rprev = rprev;
	s.uprev = uprev;
	s.gam = gam;
	s.w = w;
	s.nrng = nr;
	s.pk = pk;
	s.um = um;
	s.nl = nl;
	s.tcl = rmax(tcl, -1e5);
	// the reed speaks: the mouthpiece pressure is periodic (a clean crossing within 1.5 periods)
	// and oscillates (re the mouth pressure); not while the tongue is on the reed
	{
		let periodic = (BLOCK as f32) - tcl < 1.5 * e.sr / fnote;
		s.spk_t = if s.gt < 0.5 || !periodic { 0.0 } else { clampr((pk / rmax(gam, 0.05) - SPK_LO) * (1.0 / (SPK_HI - SPK_LO)), 0.0, 1.0) };
	}
	s.dbp = s.db;
	s.hole += e.st.hole * (s.hole_t - s.hole);
	s.xlp = xlp;
	s.xhp = xhp;
	s.xprev = xprev;
	s.tlast = tlast;
	s.pprev = pprev;
	// the player's ear: the bore trimmed slowly onto the note (the reed's pull grows with the level)
	if ncross > 0 && held {
		let err = 1200.0 * log2s(e.sr * ncross as f32 / (rmax(per_sum, 1.0) * fnote));
		if err.abs() < 150.0 {
			s.trim = clampr(s.trim - clampr(err * rmin(per_sum * e.dt / clampr(pp[PITCH_T], 0.002, 1.0), 0.5), -6.0, 6.0), -100.0, 100.0);
		}
	}

	// guard: non-finite or absurd state -> reset this voice and drop its block
	let st = s.x1.abs() + s.pe.abs() + s.q.abs() + s.l1.abs() + s.l2.abs() + s.ls.abs() + s.rprev.abs() + s.amp.abs() + s.gam.abs();
	if !(peak < 1e3) || !(st < 1e5) {
		reset_voice(s, Some(Lines { a_dn: ad, a_up: au, b_dn: bd, b_up: bu }));
		s.active = 0;
		return;
	}
	for (m, o) in bf.mix.iter_mut().zip(bf.vout.iter()) {
		*m += *o;
	}
	s.level += e.st.level * (peak - s.level);
	// idle once released and faded out; the state is kept
	if !held && vplev <= 0.0 && s.bgate < 1e-4 && s.amp < 1e-5 && s.acc < 1e-4 && peak < 1e-5 {
		s.active = 0;
	}
}

impl Clarinet {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.hist = [0.0; HIST];
		self.t1 = 0.0;
		self.t2 = 0.0;
		self.dc = 0.0;
		self.g = INSTRUMENT_AT_REST;
		// SAFETY: the host's bulk region, the engine's until the next init
		let b = unsafe { &mut *self.bulk };
		for (v, s) in self.vs.iter_mut().enumerate() {
			*s = VOICE_ZERO;
			reset_voice(s, lines(b, v));
			s.nrng = 0x85EB_CA6Bu32.wrapping_mul(v as u32 + 3).wrapping_add(999);
			s.rng = 0x9E37_79B9u32.wrapping_mul(v as u32 + 1).wrapping_add(12345);
			s.bore_note = 69.0;
			s.active = 0;
		}
		let nv = self.nvoices;
		for c in self.vc[..nv].iter_mut() {
			*c = NOTE_AT_REST;
		}
	}
	fn update_derived(&mut self) {
		self.lv_c = svf_from_g(math::tan0(self.pi_sr * CTRL as f32 * clampr(self.p[LV_HZ], 1.0, 400.0)), 0.5);
	}
	/// the instrument of p: its lowest note
	fn instrument_changed(&mut self) {
		self.low_note = INSTRUMENT_LOW[(clampr(self.p[INSTRUMENT], 0.0, (NUM_INSTRUMENTS - 1) as f32) as usize).min(NUM_INSTRUMENTS - 1)];
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.ps = self.p;
		self.instrument_changed();
		self.update_derived();
	}

	/// one block of the model at its rate (os x the host's)
	fn process_block(&mut self, output: &mut [f32; BLOCK]) {
		// smooth the parameters towards the set values (live edits glide in ~13 ms instead of stepping)
		let k = self.st.glide;
		for (ps, &pt) in self.ps.iter_mut().zip(&self.p) {
			let d = pt - *ps;
			// (the snap is relative: a large value's last steps would be below its float resolution)
			*ps = if d.abs() <= 1e-5 * rmax(pt.abs(), 1.0) { pt } else { *ps + k * d };
		}
		self.tone_c = svf_pade(self.pi_sr * clampr(self.ps[TONE_HZ], 500.0, 0.45 * self.sr), clampr(self.ps[TONE_Q], 0.5, 2.0));
		self.mix = [0.0; BLOCK];
		let ctx = Ctx {
			p: &self.ps,
			sr: self.sr,
			dt: self.dt,
			pi_sr: self.pi_sr,
			ctrl_dt: self.ctrl_dt,
			glide_n: self.glide_n,
			st: self.st,
			low: self.low_note,
			lv_c: self.lv_c,
			ty_c: self.ty_c,
			sustain: self.g.sustain,
		};
		let mut bufs = Bufs {
			vout: &mut self.vout,
			mix: &mut self.mix,
			gmc: &mut self.gmc,
			gtc: &mut self.gtc,
			tnc: &mut self.tnc,
			brc: &mut self.brc,
		};
		// SAFETY: the host's bulk region (init), the engine's until the next init
		let bulk = unsafe { &mut *self.bulk };
		let nv = self.nvoices;
		for (v, (s, c)) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]).enumerate() {
			if let Some(l) = lines(bulk, v) {
				process_voice(s, c, &ctx, l, &mut bufs);
			}
		}
		// master: the tone low-pass, a DC blocker, then a gentle soft clip with a ceiling of 4.2
		let (mut dc, mut t1, mut t2) = (self.dc, self.t1, self.t2);
		let dcc = self.dc_c;
		let tc = self.tone_c;
		for (o, &m) in output.iter_mut().zip(&self.mix) {
			let (_, x) = svf_tick(m, &mut t1, &mut t2, &tc);
			dc += dcc * (x - dc);
			*o = 4.2 * sat((x - dc) * (1.0 / 4.2));
		}
		let ok = dc.abs() < 1e3 && t1.abs() < 1e4 && t2.abs() < 1e4;
		self.dc = if ok { dc } else { 0.0 };
		self.t1 = if ok { t1 } else { 0.0 };
		self.t2 = if ok { t2 } else { 0.0 };
	}
}

// SAFETY: plain data (numbers, arrays and structs of them, a raw pointer): zeroed memory is a value
unsafe impl Engine for Clarinet {
	const INFO: EngineInfo = EngineInfo {
		name: c"clarinet",
		title: Some(c"Clarinet"),
		short_name: c"clar",
		summary: c"physical clarinets: a single reed on a cylindrical bore with register hole and tone-hole lattice, fitted to recordings (2 presets)",
		// pressure the breath, pressure_rate the tongue, timbre the embouchure; sustain lengthens the release
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 2.0, // silent ~0.25 s after the release
		// measured 127.2 (40688 a block: the B-flat; the bass clarinet 34728)
		cost: 131.25,
		led: 0x003010,
		mono: MonoFamily::Finger,
		// the hero parameters: the reed's opening and resonance, the breath at ff and at the lightest
		// touch, the lattice cutoff, the tongue, the embouchure under timbre, the release
		heroes: [Some(c"zeta"), Some(c"reed_hz"), Some(c"g_loud"), Some(c"p_soft"), Some(c"lat_hz"), Some(c"tongue"), Some(c"emb"), Some(c"release")],
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// init() writes every byte of its bulk region (every voice's four delay lines)
	const INIT_WRITES_MEMORY: bool = true;
	type Stream = ();
	type Bulk = BulkMemory;

	// (the regions are the host's, valid until the next init: the Engine contract)
	#[allow(clippy::not_unsafe_ptr_arg_deref)]
	fn init(&mut self, _stream: *mut (), bulk: *mut BulkMemory, sample_rate: i32, voices: usize) {
		self.bulk = bulk;
		// below OS_RATE: the model at os x the rate (OS_RATE or more), decimated to it in process()
		self.os = if sample_rate >= OS_RATE { 1 } else { (OS_RATE + sample_rate - 1) / sample_rate };
		if self.os > OS_MAX {
			self.os = OS_MAX;
		}
		self.ntap = match self.os {
			2 => DEC2.len(),
			3 => DEC3.len(),
			_ => DEC4.len(),
		} as i32;
		let sr = sample_rate as f32 * self.os as f32;
		self.sr = sr;
		self.dt = 1.0 / sr;
		self.pi_sr = PI / sr;
		self.ctrl_dt = CTRL as f32 / sr;
		self.glide_n = NoteGlide::blocks_for(GLIDE_S, sr, BLOCK as i32);
		self.st = Steps::at(r48(sr));
		self.ty_c = svf_from_g(math::tan0(self.pi_sr * BLOCK as f32 * 12.0), 0.5);
		self.dc_c = 2.0 * PI * 12.0 / sr;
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
		if self.os <= 1 {
			self.process_block(output);
			return;
		}
		// os blocks of the model after the last ntap - 1 samples, then every os-th one low-passed
		let os = self.os as usize;
		let ntap = (self.ntap.max(1) as usize).min(DEC_TAPS_MAX);
		let keep = ntap - 1;
		let n = os * BLOCK;
		for i in 0..os {
			let mut b = [0.0f32; BLOCK];
			self.process_block(&mut b);
			if let Some(h) = self.hist.get_mut(keep + i * BLOCK..keep + (i + 1) * BLOCK) {
				h.copy_from_slice(&b);
			}
		}
		let dec: &[f32] = match self.os {
			2 => &DEC2,
			3 => &DEC3,
			_ => &DEC4,
		};
		for (m, o) in output.iter_mut().enumerate() {
			let newest = (m + 1) * os - 1 + keep; // (the newest sample this output takes)
			let mut y = 0.0f32;
			for (k, d) in dec[..ntap].iter().enumerate() {
				y += d * self.hist[newest - k];
			}
			*o = y;
		}
		self.hist.copy_within(n..n + keep, 0);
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
	fn changed(&mut self, i: usize) {
		if i == INSTRUMENT {
			self.instrument_changed();
		}
		self.update_derived();
	}
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Clarinet, "clarinet");
awva_component::nsc_component!(Clarinet, awva_clarinet_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Clarinet, awva_clarinet_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Clarinet, awva_clarinet_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Clarinet, awva_clarinet_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_clarinet_embedded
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
			let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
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

	#[test]
	fn low_e_keeps_its_full_bore_at_high_rates() {
		// SAFETY: the engine and its delay lines allow zero initialization.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		for rate in [48000, 96000, 192000] {
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			for preset in 0..NUM_PRESETS as i32 {
				e.set_preset(preset);
				let c = NoteControls { pitch: 28.0, pressure: 0.8, gate: 1, starts: 1, ..NOTE_AT_REST };
				let mut out = [0.0; BLOCK];
				let mut samples = std::vec::Vec::new();
				for block in 0..rate as usize / (2 * BLOCK) {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					if block * BLOCK > rate as usize / 4 {
						samples.extend_from_slice(&out);
					}
				}
				// The round-trip delay omits the phase of the reed and filters.
				// Compare the actual waveform one period and half a period apart.
				let period = (rate as f32 / 41.203 + 0.5) as usize;
				let error = |lag| samples.iter().zip(&samples[lag..]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
				let (full, half) = (error(period), error(period / 2));
				assert!(full < 0.4 * half, "{preset} at {rate}: {full} vs {half}");
			}
		}
	}

	#[test]
	fn connected_steps_keep_the_bore_in_tune() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		for rate in [44100, 48000, 96000, 192000] {
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			for preset in 0..NUM_PRESETS as i32 {
				e.set_preset(preset);
				e.reset();
				let mut out = [0.0; BLOCK];
				// One breath. Each individual move is small enough that the
				// solver follows it without reconstructing the delay lines.
				for step in [0, 2, 5, 8, 11, 12, 15, 19, 17, 12, 7, 0] {
					let pitch = e.low_note + 8.0 + step as f32;
					let c = NoteControls { pitch, pressure: 0.57, gate: 1, starts: 1, ..NOTE_AT_REST };
					let mut samples = std::vec::Vec::new();
					for block in 0..rate as usize / (3 * BLOCK) {
						e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
						if block * BLOCK > rate as usize / 5 {
							samples.extend_from_slice(&out);
						}
					}
					let period = (rate as f32 / note_freq(pitch) + 0.5) as usize;
					let error = |lag| samples.iter().zip(&samples[lag..]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
					assert!(error(period) < 0.2 * error(period / 2), "preset {preset}, {rate} Hz, note {pitch}");
				}
			}
		}
	}

	#[test]
	fn clarion_bends_keep_the_note_and_speak_past_the_break() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		for rate in [24000, 44100, 48000, 96000, 192000] {
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			for preset in 0..NUM_PRESETS as i32 {
				e.set_preset(preset);
				for direction in [-1.0, 1.0] {
					e.reset();
					let base = e.low_note + 20.0;
					let mut c = NoteControls { pitch: base, pressure: 0.55, starts: 1, gate: 1, ..NOTE_AT_REST };
					let mut out = [0.0; BLOCK];
					for (i, offset) in [0.0, 2.0, 12.0, 0.0].into_iter().enumerate() {
						let from = c.pitch;
						let pitch = base + direction * offset;
						let mut samples = std::vec::Vec::new();
						for j in 0..rate as usize / (3 * BLOCK) {
							let t = (j * BLOCK) as f32 / rate as f32;
							c.pitch = from + (pitch - from) * rmin(t * 10.0, 1.0);
							e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
							if t >= 0.2 {
								samples.extend_from_slice(&out);
							}
						}
						assert_eq!(e.vs[0].mode, 3);
						assert_eq!(e.vs[0].hole_t > 0.0, i < 2);
						let period = (rate as f32 / note_freq(pitch) + 0.5) as usize;
						let error = |lag| samples.iter().zip(&samples[lag..]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
						let energy = samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32;
						assert!(energy > 1e-6 && error(period) < 0.2 * error(period / 2), "preset {preset}, {rate} Hz, note {pitch}");
					}
					c.starts += 1;
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					assert_eq!(e.vs[0].hole_t, 1.0);
				}
			}
		}
	}

	#[test]
	fn bass_tracks_the_fundamental_after_a_downward_fold() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		for rate in [44100, 48000, 96000] {
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			let mut values = FACTORY[1];
			// Raise the lattice cutoff to admit a stronger third harmonic.
			values[LAT_HZ] = 1190.0;
			e.load_params(&values, -1);
			for speed in [0.044, 0.096] {
				e.reset();
				let mut c = NoteControls { pitch: 54.0, pressure: 0.55, starts: 1, gate: 1, ..NOTE_AT_REST };
				let mut out = [0.0; BLOCK];
				for i in 0..rate as usize / BLOCK {
					let t = (i * BLOCK) as f32 / rate as f32;
					c.pitch = 54.0 - 12.0 * clampr((t - 0.32) / speed, 0.0, 1.0);
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				}
				let s = &e.vs[0];
				let period = rate as f32 / note_freq(c.pitch);
				assert_eq!(s.mode, 3);
				assert!(
					s.tcl > -2.0 * period && (s.pprev / period - 1.0).abs() < 0.02,
					"lost the fundamental after {speed} s descent at {rate} Hz"
				);
			}
		}
	}

	#[test]
	fn soft_attacks_speak_in_both_registers() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		for rate in [44100, 48000, 96000, 192000] {
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			for preset in 0..NUM_PRESETS as i32 {
				e.set_preset(preset);
				for step in [1, 9, 19, 21, 23] {
					e.reset();
					let pitch = e.low_note + step as f32;
					let mut c =
						NoteControls { pitch, pressure: 0.16, pressure_rate: 0.15, timbre: -0.25, starts: 1, gate: 1, ..NOTE_AT_REST };
					let mut samples = std::vec::Vec::new();
					let mut out = [0.0; BLOCK];
					for block in 0..rate as usize / (5 * BLOCK) {
						e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
						c.pressure_rate = 0.0;
						if block * BLOCK >= rate as usize / 10 {
							samples.extend_from_slice(&out);
						}
					}
					// In the second 100 ms, listen for a pitched tone above the air noise.
					let period = (rate as f32 / note_freq(pitch) + 0.5) as usize;
					let error = |lag| samples.iter().zip(&samples[lag..]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>();
					let energy = samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32;
					assert!(
						energy > 1e-6 && error(period) < 0.65 * error(period / 2),
						"preset {preset}, {rate} Hz, note {pitch}, energy {energy}"
					);
				}
			}
		}
	}

	#[test]
	fn a_held_note_can_fall_quiet_and_return_without_a_strike() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		for preset in 0..NUM_PRESETS as i32 {
			e.set_preset(preset);
			e.reset();
			let mut c = NoteControls { pitch: e.low_note + 11.0, starts: 1, gate: 1, ..NOTE_AT_REST };
			let mut level = |pressure| {
				c.pressure = pressure;
				let mut sum = 0.0;
				let mut out = [0.0; BLOCK];
				for block in 0..900 {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					if block >= 750 {
						sum += out.iter().map(|x| x * x).sum::<f32>();
					}
				}
				sum / (150 * BLOCK) as f32
			};
			let before = level(0.35);
			let quiet = level(1.0 / 127.0);
			let after = level(0.35);
			assert!(quiet < 1e-9 && after > 0.1 * before && before > 1e-6, "preset {preset}: {before}, {quiet}, {after}");
		}
	}

	#[test]
	fn dark_short_notes_speak_and_note_off_sets_release_speed() {
		// SAFETY: zero is a valid initial value for the engine and its delay lines.
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		let mut out = [0.0f32; BLOCK];
		for pitch in [57.0, 69.0, 76.0] {
			e.reset();
			let mut c = NoteControls { pitch, pressure: 0.64, pressure_rate: 0.6, timbre: -0.87, gate: 1, starts: 1, ..NOTE_AT_REST };
			let mut energy = 0.0;
			for i in 0..270 {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				if i >= 150 {
					energy += out.iter().map(|x| x * x).sum::<f32>();
				}
			}
			assert!(energy / (120 * BLOCK) as f32 > 0.0001, "note {pitch}: {energy}");
			(c.gate, c.pressure, c.pressure_rate) = (0, 0.0, -0.85);
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			assert_eq!(e.vs[0].vneg, 0.85);
		}
	}

	/// a new note is the host's count (NoteControls::starts), never the pitch: a held note slid
	/// several semitones a block keeps its register, its ear's trim and gets no slur articulation,
	/// and a new note a quarter tone from a ringing one starts afresh (its ear's trim from 0)
	#[test]
	fn a_new_note_is_the_hosts_count_not_the_pitch() {
		// SAFETY: plain data, zeroed is a value (the Engine contract); the bulk region
		let mut e: std::boxed::Box<Clarinet> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		let mut out = [0.0f32; BLOCK];
		// a clarion note, held until the ear has trimmed the bore
		let mut c = NoteControls { pitch: 70.0, pressure: 0.6, starts: 1, ..NOTE_AT_REST };
		for _ in 0..300 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		let (mode, trim) = (e.vs[0].mode, e.vs[0].trim);
		assert!(mode == 3 && trim != 0.0, "{mode} {trim}");
		// a fast slide down past the break: 3 semitones a block, the same note
		for k in 1..=10 {
			let acc = e.vs[0].acc;
			c.pitch = 70.0 - 3.0 * k as f32;
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			let s = &e.vs[0];
			assert!(s.mode == mode && s.trim != 0.0 && s.acc <= acc, "block {k} of the slide: {} {} {}", s.mode, s.trim, s.acc);
		}
		// back up; released, still ringing: a new note a quarter tone up
		c.pitch = 70.0;
		for _ in 0..100 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		assert!(e.vs[0].trim != 0.0);
		c.pressure = 0.0;
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_eq!(e.vs[0].active, 1);
		c = NoteControls { pitch: 70.5, pressure: 0.6, starts: 2, ..NOTE_AT_REST };
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_eq!(e.vs[0].trim, 0.0, "the new note's ear starts afresh");
	}
}
