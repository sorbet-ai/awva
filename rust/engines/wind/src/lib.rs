// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Wind: physically modelled woodwinds with presets.
//!
//! Presets (realistic separate instruments, level matched):
//!   0 clarinet       B-flat clarinet: hollow chalumeau (odd harmonics), clear clarion
//!   1 bass clarinet  darker, woody, an octave lower
//!   2 soprano sax    bright and focused
//!   3 alto sax       the classic sax: rich, buzzy, formants ~650 Hz and ~2.5 kHz
//!   4 tenor sax      warmer and fatter, formants ~500 Hz / 2 kHz
//!   5 baritone sax   big, dark and gruff
//!   6 oboe           nasal double reed, formants ~1.25 and 3 kHz
//!   7 bassoon        double reed, dark and reedy, formants ~480 Hz / 1.15 kHz
//!   8 flute          air jet on an open pipe: nearly sinusoidal, breathy
//!
//! Three excitations / bores, chosen by the preset:
//!   cylinder (clarinets): a pressure-controlled single reed on one waveguide (closed at the reed,
//!            open at the bell): odd harmonics below the tone-hole lattice cutoff, weak above it.
//!   cone (saxophones, oboe, bassoon): the same reed on a truncated cone, modelled as the main
//!            tube in parallel with a short open tube standing for the missing apex (the
//!            "cylindrical saxophone"). The apex has a fixed length per instrument, so its share
//!            of the period grows towards high notes as on the real instrument; its reflection is
//!            lowpassed (3 f0), which evens out the cone's impedance peaks and keeps the low notes
//!            in their register even when blown hard.
//!   jet (flute): an air jet deflected by the acoustic flow at the mouth hole, travelling half a
//!            period to the edge, which splits it (saturating, offset -> even harmonics).
//!
//! Reed: mass-spring reed with lip damping, Bernoulli flow u = zeta*max(1+x,0)*sqrt|gamma-p|,
//! solved exactly per sample (Guillemain, Kergomard & Voinier 2005). The bell / tone-hole lattice
//! is a 2-pole lowpass in the loop: above its cutoff the bore has no resonances, so the internal
//! spectrum falls and the reed can't squeak. The cutoff opens a little with breath.
//!
//! Output: the wave radiated through the lattice (complement of the loop filter) plus some
//! internal wave, a per-voice brightness that grows with breath; then, shared by all voices (they
//! all play the same preset): radiation highpass, brightness lowpass, two formant bands
//! (instrument body / bore character), the band-limited breath noise bus, DC blocker, soft limit.
//!
//! Tuning: period minus the loop filters' phase delays at f0 (block rate, polynomial atan), minus
//! a measured correction table per instrument (tune.rs). Delay lengths ramp per sample. Live
//! parameter writes go to p; the DSP follows a smoothed copy ps (~50 ms), so edits glide.
//!
//! How to play:
//!   pressure  breath. Below the speaking pressure only a soft breath; then the tone blooms and
//!          gets louder and brighter. The saxes growl at high pressure. Shaking the saxes
//!          or flute rolls the tongue.
//!   life   (a dial) micro-randomness, never a vibrato: every note a little different (start pitch
//!          offset that settles, embouchure brightness, attack, tongue and breath noise), and a tiny
//!          broadband pitch, level, brightness and breath-noise flicker, each voice its own
//!   pressure_rate  tonguing: a fast strike gives a crisp tongued attack (pressure kick + "t"
//!          noise); a slow press a breathy swell.
//!   timbre  embouchure, subtle: above 0 a little brighter / edgier, below 0 darker and breathier
//!          (subtone on the saxes, covered tone on the flute).
//!   pitch  vibrato and bends. Automatic vibrato is available as a parameter (off).
//! No libm; no divisions in the sample loops; one vsqrt per sample for the reeds.
#![no_std]
// (the constants as the model was tuned: 3.1415927 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, RateTolerance};
use awva_component::dsp::{
	BLOCK, DELAY_RATE, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoiseStep, NoteControls, NoteGlide, ParamDesc,
	ParamKind, ParamText, decay48, glide_value, input,
	math::{self, clamp as clampr, fmax, fmin},
	r48, step48, svf_hz, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, Heroes, PresetInfo};
use core::ffi::CStr;

#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;
mod sax;
mod tune;

/// a slur's fingering change (NoteGlide)
const GLIDE_S: f32 = 0.010;
/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;

// The main bore uses the bulk region and the shorter apex or jet uses the stream region.
// Both hold the full delay at 192 kHz on desktop and 48 kHz on the board.
const MAIN48: usize = 2048;
const SHORT48: usize = 1024;
const BORE_SCALE: usize = if DELAY_RATE == 48_000 { 1 } else { 4 };
const MAIN_LEN: usize = MAIN48 * BORE_SCALE;
const SHORT_LEN: usize = SHORT48 * BORE_SCALE;
const _: () = assert!(MAIN_LEN.is_power_of_two() && SHORT_LEN.is_power_of_two());
fn delay_max(len48: usize, margin: usize, x48: f32) -> f32 {
	fmin((len48 - margin) as f32 * x48, (len48 * BORE_SCALE - margin) as f32)
}
const NOTE_MIN: f32 = 18.0;
const NOTE_MAX: f32 = 122.0;
/// gamma near the reeds' oscillation threshold
const G_TH: f32 = 0.36;
/// jet drive near the flute's threshold
const G_TH_JET: f32 = 0.42;

const KIND_CYL: i32 = 0;
const KIND_CONE: i32 = 1;
const KIND_JET: i32 = 2;

// flute (jet) constants, found by sweeping the model on the host: the open pipe reflects without
// inversion; the jet is deflected against the acoustic flow (sign -1) and travels half a period to
// the edge, which keeps the fundamental in tune whatever the breath. The jet offset and
// the asymmetry term control the strength of the second harmonic.
const JET_GAIN: f32 = 6.0;
const JET_AMP: f32 = 0.05;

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
/// sine of a phase in turns (any value), block rate
fn sin_turns(ph: f32) -> f32 {
	let mut ph = ph - ph as i32 as f32;
	if ph < 0.0 {
		ph += 1.0;
	}
	// fold to [-1/4, 1/4] turn
	let x = if ph < 0.25 {
		ph
	} else if ph < 0.75 {
		0.5 - ph
	} else {
		ph - 1.0
	};
	sin_poly(6.2831853 * x)
}
fn atan_pos(t: f32) -> f32 {
	let inv = t > 1.0;
	let z = if inv { 1.0 / t } else { t };
	let z2 = z * z;
	let r = z * (0.99997726 + z2 * (-0.33262347 + z2 * (0.19354346 + z2 * (-0.11643287 + z2 * (0.05265332 + z2 * (-0.01172120))))));
	if inv { 1.5707963 - r } else { r }
}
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
fn db2lin(db: f32) -> f32 {
	math::exp2(db * 0.16609640)
}

// ---------------------------------------------------------------------------------------------
// Sound design parameters (all live), in their table's order

// breath
/// output level
const LEVEL: usize = 0;
/// pressure where the tone starts to speak
const SPEAK: usize = 1;
/// breath drive (gamma) at pressure 1
const DYN: usize = 2;
/// breath smoothing, ms
const ATTACK: usize = 3;
/// 0: loudness from the physics only .. 1: also scaled by pressure
const DYN_GAIN: usize = 4;
// articulation
/// pressure kick of a fast strike
const TONGUE: usize = 5;
/// "t" noise burst of a fast strike
const TONGUE_NOISE: usize = 6;
// reed (jet: unused)
/// zeta: reed opening / embouchure looseness
const REED_OPEN: usize = 7;
/// reed resonance, Hz (at least 6 f0)
const REED_FREQ: usize = 8;
/// lip damping of the reed
const REED_DAMP: usize = 9;
// bore
/// reflection gain at low frequencies
const LOSS: usize = 10;
/// tone-hole lattice / bell cutoff, Hz (at least 2 f0)
const LATTICE: usize = 11;
/// cutoff opening with breath, octaves per unit pressure
const LAT_BREATH: usize = 12;
/// cone: apex share of the period at the lowest note
const APEX: usize = 13;
/// cone: apex reflection lowpass, multiples of f0
const APEX_LP: usize = 14;
/// flute: jet travel delay, fraction of the period
const JET: usize = 15;
/// flute: jet offset from the edge (even harmonics)
const JET_OFF: usize = 16;
// tone (shared output stage)
/// internal wave mixed into the radiated one
const BODY: usize = 17;
/// radiation highpass, Hz
const RAD_HP: usize = 18;
/// brightness lowpass, Hz
const BRIGHT: usize = 19;
/// extra brightness with breath (per voice, grows with pressure^2)
const BR_BREATH: usize = 20;
/// formant bands
const F1_HZ: usize = 21;
const F1_DB: usize = 22;
const F2_HZ: usize = 23;
const F2_DB: usize = 24;
const F_Q: usize = 25;
// noise
/// audible breath (band-limited), relative
const BREATH: usize = 26;
/// turbulence on the breath drive
const TURB: usize = 27;
/// breath noise band centre, Hz
const NOISE_HZ: usize = 28;
// expression
/// embouchure brightness from timbre
const TILT_BRIGHT: usize = 29;
/// breathiness / subtone with timbre below 0
const TILT_BREATH: usize = 30;
/// growl depth when pushed hard
const GROWL: usize = 31;
/// pressure where the growl starts
const GROWL_FROM: usize = 32;
/// automatic vibrato, semitones
const VIB: usize = 33;
const VIB_HZ: usize = 34;
/// automatic breath (amplitude) vibrato
const VIB_BREATH: usize = 35;
/// micro-randomness (0 = none)
const LIFE: usize = 36;
/// which instrument (INSTRUMENTS): its bore kind, lowest note and tuning
const INSTRUMENT: usize = 37;
const NPARAMS: usize = 38;

/// an instrument: its bore kind and lowest note (it sets the cone apex length); its tuning
/// correction is tune::CORR's row
#[derive(Clone, Copy)]
struct Instrument {
	kind: i32,
	low_note: f32,
}
const NUM_INSTRUMENTS: usize = 9;
const INSTRUMENTS: [Instrument; NUM_INSTRUMENTS] = [
	Instrument { kind: KIND_CYL, low_note: 50.0 },  // clarinet
	Instrument { kind: KIND_CYL, low_note: 34.0 },  // bass clarinet
	Instrument { kind: KIND_CONE, low_note: 56.0 }, // soprano sax
	Instrument { kind: KIND_CONE, low_note: 49.0 }, // alto sax
	Instrument { kind: KIND_CONE, low_note: 44.0 }, // tenor sax
	Instrument { kind: KIND_CONE, low_note: 37.0 }, // baritone sax
	Instrument { kind: KIND_CONE, low_note: 58.0 }, // oboe
	Instrument { kind: KIND_CONE, low_note: 34.0 }, // bassoon
	Instrument { kind: KIND_JET, low_note: 60.0 },  // flute
];

/// the measured tuning correction of an instrument at a note: samples at 48 kHz
fn tuning_corr(instrument: usize, note: f32) -> f32 {
	let t = &tune::CORR[instrument.min(NUM_INSTRUMENTS - 1)];
	let k = clampr((note - 20.0) * (1.0 / 7.0), 0.0, 12.999);
	let i = (k as i32 as usize).min(12);
	let f = k - i as f32;
	t[i] + f * (t[i + 1] - t[i])
}

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
/// Live parameters: writes go to p; the DSP follows through the smoothed copy ps
const DESCS: [ParamDesc; NPARAMS] = [
	d(c"level", c"breath", 0.1, 4.0, param_text::LEVEL),
	d(c"speak", c"breath", 0.03, 0.5, param_text::SPEAK), // pressure where the tone speaks
	d(c"dyn", c"breath", 0.4, 1.5, param_text::DYN),      // drive at full pressure (reeds <= 0.94)
	d(c"attack", c"breath", 0.5, 60.0, param_text::ATTACK), // breath smoothing (ms)
	d(c"dyn_gain", c"breath", 0.0, 1.0, param_text::DYN_GAIN), // loudness also scaled by breath
	d(c"tongue", c"artic", 0.0, 1.0, param_text::TONGUE), // pressure kick of a fast strike
	d(c"tongue_noise", c"artic", 0.0, 2.0, param_text::TONGUE_NOISE),
	d(c"reed_open", c"reed", 0.08, 0.7, param_text::REED_OPEN), // embouchure looseness
	d(c"reed_freq", c"reed", 1500.0, 8000.0, param_text::REED_FREQ),
	d(c"reed_damp", c"reed", 0.2, 1.5, param_text::REED_DAMP),
	d(c"loss", c"bore", 0.9, 0.995, param_text::LOSS),
	d(c"lattice", c"bore", 300.0, 6000.0, param_text::LATTICE), // tone-hole cutoff (Hz)
	d(c"lat_breath", c"bore", 0.0, 1.5, param_text::LAT_BREATH), // octaves brighter per pressure
	d(c"apex", c"bore", 0.15, 0.5, param_text::APEX),           // cone apex share (lowest note)
	d(c"apex_lp", c"bore", 1.5, 20.0, param_text::APEX_LP),
	d(c"jet", c"bore", 0.4, 0.6, param_text::JET),         // flute jet delay (of period)
	d(c"jet_off", c"bore", 0.0, 0.8, param_text::JET_OFF), // flute jet offset
	d(c"body", c"tone", 0.0, 3.0, param_text::BODY),       // (the flute: 3)
	d(c"rad_hp", c"tone", 20.0, 2000.0, param_text::RAD_HP),
	d(c"bright", c"tone", 500.0, 16000.0, param_text::BRIGHT),
	d(c"br_breath", c"tone", 0.0, 8.0, param_text::BR_BREATH),
	d(c"f1_hz", c"tone", 150.0, 5000.0, param_text::F1_HZ),
	d(c"f1_db", c"tone", -12.0, 15.0, param_text::F1_DB),
	d(c"f2_hz", c"tone", 300.0, 8000.0, param_text::F2_HZ),
	d(c"f2_db", c"tone", -12.0, 15.0, param_text::F2_DB),
	d(c"f_q", c"tone", 0.5, 6.0, param_text::F_Q),
	d(c"breath", c"noise", 0.0, 3.0, param_text::BREATH), // audible breath
	d(c"turb", c"noise", 0.0, 0.15, param_text::TURB),    // turbulence on the drive
	d(c"noise_hz", c"noise", 300.0, 8000.0, param_text::NOISE_HZ),
	d(c"tilt_bright", c"expr", 0.0, 1.0, param_text::TILT_BRIGHT),
	d(c"tilt_breath", c"expr", 0.0, 1.0, param_text::TILT_BREATH),
	d(c"growl", c"expr", 0.0, 0.8, param_text::GROWL),
	d(c"growl_from", c"expr", 0.5, 1.5, param_text::GROWL_FROM),
	d(c"vib", c"mod", 0.0, 0.6, param_text::VIB), // automatic vibrato, semitones
	d(c"vib_hz", c"mod", 2.0, 8.0, param_text::VIB_HZ),
	d(c"vib_breath", c"mod", 0.0, 0.3, param_text::VIB_BREATH),
	d(c"life", c"mod", 0.0, 1.0, param_text::LIFE), // micro-randomness
	ParamDesc { kind: ParamKind::Steps, ..d(c"instrument", c"bore", 0.0, 8.0, param_text::INSTRUMENT) }, // INSTRUMENTS: kind, lowest note, tuning
];
/// the factory presets (presets/wind: presets.rs)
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
const PRESET_HEROES: [(&CStr, Heroes); 1] =
	[(c"flute", heroes([c"jet", c"jet_off", c"breath", c"turb", c"bright", c"attack", c"vib", c"body"]))];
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

// ---------------------------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceState {
	active: i32,
	/// its delay lines hold zeros (clear_lines): false from silence (reset_voice) until they are
	/// cleared, a voice a block in the background (Wind::process) or at once when it wakes
	clean: bool,
	quiet: i32,
	widx: u32,
	rng: u32,
	/// the host's count of the notes started on the voice (NoteControls::starts) at the last block
	starts: u32,
	/// the fingering: a slur's step of the note over GLIDE_S
	glide: NoteGlide,
	/// smoothed pressure
	ps: f32,
	/// coefficient latched at the end of a breath (Note Off velocity lasts one block)
	release_k: f32,
	/// smoothed timbre
	ty: f32,
	/// articulation envelope
	tongue: f32,
	/// Sax lip recovery or flute articulation, slower than the tongue noise.
	bite: f32,
	bite_lag: f32,
	/// Pressure relaxing behind the reed or jet. Its lag shapes the swell and last breath.
	air: f32,
	/// smoothed growl amount
	growl: f32,
	/// growl: throat phase (turns)
	gph: f32,
	/// growl: throat pitch (sax) or subharmonic phase (turns)
	gsph: f32,
	/// growl: rate and depth wander (slow noise), burst envelope
	gn: f32,
	gd: f32,
	gb: f32,
	/// growl: this throat cycle's depth and rate, the subharmonic's depth
	gcd: f32,
	gcr: f32,
	gpz: f32,
	/// growl noise
	grng: u32,
	/// breath multiplier (growl, breath vibrato) at the end of the last block
	gm: f32,
	/// breath drive at the end of the last block
	gam: f32,
	/// output gain at the end of the last block
	og: f32,
	/// delay lengths at the end of the last block
	d1: f32,
	d2: f32,
	/// loop filter states
	lp: f32,
	lp2: f32,
	/// cone apex lowpass state, or flute tone peak excluding the breath bus
	ls: f32,
	/// flute loop DC blocker
	dcx: f32,
	dcy: f32,
	/// flute attack: progress of the first pulse of air through the bore (one period)
	jet_phase: f32,
	/// reed, or flute air low-pass
	x1: f32,
	/// reed, or flute breath level
	x2: f32,
	/// reed, or flute attack pulse polarity
	pm1: f32,
	gm1: f32,
	/// turbulence noise lowpass
	tn: f32,
	/// previous output sample (breath brightness)
	yp: f32,
	// life: per note (start pitch offset, decaying; embouchure brightness; attack speed, tongue kick
	// and breath noise factors) and flicker noises (pitch fast / slow, level, brightness, breath noise)
	lpo: f32,
	lbo: f32,
	lkp: f32,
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
	starts: 0,
	glide: NoteGlide { note: 0.0, goal: 0.0, left: 0, held: false },
	ps: 0.0,
	release_k: 0.0,
	ty: 0.0,
	tongue: 0.0,
	bite: 0.0,
	bite_lag: 0.0,
	air: 0.0,
	growl: 0.0,
	gph: 0.0,
	gsph: 0.0,
	gn: 0.0,
	gd: 0.0,
	gb: 0.0,
	gcd: 0.0,
	gcr: 0.0,
	gpz: 0.0,
	grng: 0,
	gm: 0.0,
	gam: 0.0,
	og: 0.0,
	d1: 0.0,
	d2: 0.0,
	lp: 0.0,
	lp2: 0.0,
	ls: 0.0,
	dcx: 0.0,
	dcy: 0.0,
	jet_phase: 0.0,
	x1: 0.0,
	x2: 0.0,
	pm1: 0.0,
	gm1: 0.0,
	tn: 0.0,
	yp: 0.0,
	lpo: 0.0,
	lbo: 0.0,
	lkp: 0.0,
	ltg: 0.0,
	lnn: 0.0,
	lnf: 0.0,
	lns: 0.0,
	llv: 0.0,
	lbr: 0.0,
	lnz: 0.0,
	lrng: 0,
};

/// Long bore lines for ten voices, 320 KiB on desktop and 80 KiB on the board.
#[repr(C)]
pub struct BulkMemory {
	main: [[f32; MAIN_LEN]; MAX_VOICES],
}

/// Short lines for ten voices, 160 KiB on desktop and 40 KiB on the board.
#[repr(C)]
pub struct StreamMemory {
	tube: [[f32; SHORT_LEN]; MAX_VOICES],
}

/// An SVF's two integrator states (svf.h SvfState)
#[repr(C)]
#[derive(Clone, Copy)]
struct SvfState {
	ic1: f32,
	ic2: f32,
}

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Wind {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	kind: i32,
	/// p[INSTRUMENT] as an index: INSTRUMENTS, tune::CORR
	instrument: usize,
	/// the host's (init)
	stream: *mut StreamMemory,
	bulk: *mut BulkMemory,
	sr: f32,
	/// as set (presets, live edits)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP
	ps: [f32; NPARAMS],
	low_note: f32,
	/// 1 / sample rate
	inv_sr: f32,
	/// a slur's fingering change, in blocks (GLIDE_S)
	glide_n: i32,
	/// sample rate / 48000: CORR and the delay lines' limits are in samples at 48 kHz, of delays
	/// that are times
	x48: f32,
	/// breath smoothing coefficient (per block)
	kp: f32,
	st: Steps,
	/// 1 / (1 - speak)
	inv_1mp0: f32,
	/// 1 / speak
	inv_p0: f32,
	/// period of the lowest note (cone apex length)
	p_low: f32,
	shake: f32,
	/// vibrato phase (turns)
	vph: f32,
	// shared output stage
	/// radiation highpass / brightness lowpass states
	hp_s: f32,
	lp_s: f32,
	f1s: SvfState,
	f2s: SvfState,
	nbs: SvfState,
	dc1: f32,
	dcx: f32,
	vs: [VoiceState; MAX_VOICES],
	/// voices
	mix: [f32; BLOCK],
	/// breath noise bus
	nmix: [f32; BLOCK],
}

/// a voice from silence (the host's count of its notes kept); its delay lines are cleared before it
/// plays (clear_lines), not here: a switch to the engine (init), a preset of another excitation and
/// a reset would clear every voice's 12 KB in one block, over a board's block budget
fn reset_voice(s: &mut VoiceState, v: usize) {
	let starts = s.starts;
	*s = VOICE_ZERO;
	s.rng = 0x9E37_79B9u32.wrapping_mul(v as u32 + 1);
	s.starts = starts;
	s.gm = 1.0;
	s.gcd = 1.0;
	s.gcr = 1.0;
	s.gpz = 1.0;
	s.grng = 0x27D4_EB2Fu32.wrapping_mul(v as u32 + 5).wrapping_add(777);
	s.lkp = 1.0;
	s.ltg = 1.0;
	s.lnn = 1.0;
	s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
	s.d1 = 100.0;
	s.d2 = 10.0;
}

/// a voice's delay lines cleared, if they aren't yet (reset_voice leaves them)
fn clear_lines(s: &mut VoiceState, main: &mut [f32; MAIN_LEN], tube: &mut [f32; SHORT_LEN]) {
	if !s.clean {
		main.fill(0.0);
		tube.fill(0.0);
		s.clean = true;
	}
}

/// breath pressure -> drive (gamma for the reeds, jet gain for the flute); linear to the speaking
/// pressure, then linear to q[DYN] at pressure 1
#[inline(always)]
fn drive_of(q: &[f32; NPARAMS], p: f32, kind: i32, inv_p0: f32, inv_1mp0: f32) -> f32 {
	let p0 = clampr(q[SPEAK], 0.02, 0.6);
	let th = if kind == KIND_JET { G_TH_JET } else { G_TH };
	if p < p0 { p * th * inv_p0 } else { th + (q[DYN] - th) * (p - p0) * inv_1mp0 }
}

/// Reduce the exposed breath behind quiet tones. Leave room for pure air
/// below speaking pressure and for full projection on a strong breath.
fn air_gain(ps: f32, nr: f32, note: f32, sax: bool) -> f32 {
	let quiet = clampr((0.56 - ps) * 3.0, 0.0, 1.0);
	let covered = if sax { 0.42 } else { 0.51 * clampr((note - 72.0) / 12.0, 0.0, 1.0) };
	let seal = 0.27 + 0.73 * clampr((nr - 0.57) / 0.43, 0.0, 1.0);
	1.0 - covered * quiet * seal
}

const MM: u32 = (MAIN_LEN - 1) as u32;
const SM: u32 = (SHORT_LEN - 1) as u32;

/// a delay line's slot: with FAST, the plain index `fast` (the block's slots don't wrap: the caller
/// proved them in range), else the masked index of `slot`. Both name the same slot.
#[inline(always)]
fn at<const FAST: bool, const N: usize>(buf: &[f32; N], fast: i32, slot: u32) -> f32 {
	if FAST {
		debug_assert!(fast >= 0 && (fast as usize) < N);
		// SAFETY: in range (run_voice's fast check, as voice_wind.h's)
		unsafe { *buf.get_unchecked(fast as usize) }
	} else {
		buf[slot as usize & (N - 1)]
	}
}
#[inline(always)]
fn put<const FAST: bool, const N: usize>(buf: &mut [f32; N], fast: i32, slot: u32, v: f32) {
	if FAST {
		debug_assert!(fast >= 0 && (fast as usize) < N);
		// SAFETY: in range (run_voice's fast check)
		unsafe { *buf.get_unchecked_mut(fast as usize) = v }
	} else {
		buf[slot as usize & (N - 1)] = v;
	}
}

/// 3rd order Lagrange read at delay dl (>= 2) behind write index w (FAST: wf, the plain index of
/// w's slot)
#[inline(always)]
fn lagrange_read<const FAST: bool>(buf: &[f32; MAIN_LEN], w: u32, wf: i32, dl: f32) -> f32 {
	let i0 = dl as i32 - 1;
	let d = dl - i0 as f32;
	let (dm1, dm2, dm3) = (d - 1.0, d - 2.0, d - 3.0);
	let (p01, p23) = (d * dm1, dm2 * dm3);
	let b0 = w.wrapping_sub(i0 as u32);
	let t = wf - i0;
	-(dm1 * p23) * (1.0 / 6.0) * at::<FAST, MAIN_LEN>(buf, t, b0) + (d * p23) * 0.5 * at::<FAST, MAIN_LEN>(buf, t - 1, b0.wrapping_sub(1))
		- (p01 * dm3) * 0.5 * at::<FAST, MAIN_LEN>(buf, t - 2, b0.wrapping_sub(2))
		+ (p01 * dm2) * (1.0 / 6.0) * at::<FAST, MAIN_LEN>(buf, t - 3, b0.wrapping_sub(3))
}

/// per-block values of a voice, handed to the sample loops
#[derive(Clone, Copy, Default)]
struct BlockCoef {
	d1: f32,
	dd1: f32,
	d2: f32,
	dd2: f32,
	gam: f32,
	dgam: f32,
	gm: f32,
	dgm: f32,
	og: f32,
	dog: f32,
	/// loop lowpass (2-pole) and reflection gain
	bb0: f32,
	ba1: f32,
	ba2: f32,
	g: f32,
	/// apex lowpass, apex reflection (cone) / flute: one-pole and DC
	cbs: f32,
	gs: f32,
	/// reed
	zeta: f32,
	rb: f32,
	r1: f32,
	r2: f32,
	/// turbulence depth, its lowpass, body mix, breath bus level
	turb: f32,
	ct: f32,
	body: f32,
	bo: f32,
	/// flute: jet offset, its saturated value, jet amplitude, jet noise
	joff: f32,
	soff: f32,
	ja: f32,
	jn: f32,
	/// flute: attack pulse progress per sample and strength
	jet_step: f32,
	jet_kick: f32,
	/// mouth hole: covered tone rolls off the upper modes
	jet_cover: f32,
	/// asymmetric radiation at the lip plate
	jet_h2: f32,
	jet_lp: f32,
	/// breath brightness (first difference)
	kb: f32,
	/// sax subtone: additional radiation loss, outside the waveguide
	cover: f32,
	/// Mouthpiece-end radiation on the saxes.
	apex_wave: f32,
	reed_flow: f32,
}

/// The delay slots: writes at widx & mask, the Lagrange taps at (widx - i0 .. widx - i0 - 3) &
/// (MAIN_LEN - 1) for i0 = (int)d1 - 1, the short line's at (widx - j0, widx - j0 - 1) &
/// (SHORT_LEN - 1) for j0 = (int)d2; widx rises by one per sample and the delays ramp linearly
/// (their integer parts stay within one of the block's start and end values). When no slot wraps
/// around its buffer's end in this block (most blocks), the loop addresses the same slots as plain
/// indices (the same reads and writes in the same order: identical results). The plain indices:
/// main writes cm + n, the Lagrange read's w is cm + n + om; short writes cs + n, its reads
/// cs + n + os - j0 (- 1). (None: a block that wraps.)
fn fast_slots<const KIND: i32>(widx: u32, c: &BlockCoef) -> Option<(i32, i32, i32, i32)> {
	let cm = (widx & MM) as i32;
	let cs = (widx & SM) as i32;
	let mut os = 0;
	let mut fast = cm + BLOCK as i32 <= MAIN_LEN as i32;
	let om = {
		let e1 = c.d1 + BLOCK as f32 * c.dd1;
		let ok = fmin(c.d1, e1) >= 2.0 && fmax(c.d1, e1) <= (MAIN_LEN - 5) as f32; // (false for NaN)
		let lo = if ok { fmin(c.d1, e1) as i32 - 2 } else { 0 };
		let hi = if ok { fmax(c.d1, e1) as i32 + 1 } else { 0 }; // (int)d1 - 1 range
		let y = (widx.wrapping_sub((hi + 3) as u32) & MM) as i32; // lowest slot
		fast &= ok & (y + (BLOCK as i32 - 1) + (hi - lo) + 3 < MAIN_LEN as i32);
		y + hi + 3 - cm
	};
	if KIND != KIND_CYL {
		let e2 = c.d2 + BLOCK as f32 * c.dd2;
		let ok = fmin(c.d2, e2) >= 1.0 && fmax(c.d2, e2) <= (SHORT_LEN - 2) as f32;
		let lo = if ok { fmin(c.d2, e2) as i32 - 1 } else { 0 };
		let hi = if ok { fmax(c.d2, e2) as i32 + 1 } else { 0 };
		let y = (widx.wrapping_sub((hi + 1) as u32) & SM) as i32;
		fast &= ok & (cs + BLOCK as i32 <= SHORT_LEN as i32) & (y + (BLOCK as i32 - 1) + (hi - lo) + 1 < SHORT_LEN as i32);
		os = y + hi + 1 - cs;
	}
	if fast { Some((cm, cs, om, os)) } else { None }
}

/// a voice's block into mix and nmix; its peak
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn run_voice<const KIND: i32, const FAST: bool>(
	s: &mut VoiceState,
	c: &BlockCoef,
	(cm, cs, om, os): (i32, i32, i32, i32),
	mb: &mut [f32; MAIN_LEN],
	sb: &mut [f32; SHORT_LEN],
	mix: &mut [f32; BLOCK],
	nmix: &mut [f32; BLOCK],
) -> f32 {
	let (mut widx, mut rng) = (s.widx, s.rng);
	let (mut lp, mut lp2, mut ls, mut dcx, mut dcy) = (s.lp, s.lp2, s.ls, s.dcx, s.dcy);
	let (mut x1, mut x2, mut pm1, mut gm1, mut tn, mut yp) = (s.x1, s.x2, s.pm1, s.gm1, s.tn, s.yp);
	let (mut d1, mut d2, mut gam, mut gm, mut og) = (c.d1, c.d2, c.gam, c.gm, c.og);
	let (bb0, ba1, ba2, g, cbs, gs) = (c.bb0, c.ba1, c.ba2, c.g, c.cbs, c.gs);
	let (zeta, rb, r1, r2, turb, ct, body, bo) = (c.zeta, c.rb, c.r1, c.r2, c.turb, c.ct, c.body, c.bo);
	let (joff, soff, ja, jn, kb) = (c.joff, c.soff, c.ja, c.jn, c.kb);
	let mut peak = 0.0f32;
	for (n, (mo, no)) in mix.iter_mut().zip(nmix.iter_mut()).enumerate() {
		let n = n as i32;
		d1 += c.dd1;
		gam += c.dgam;
		gm += c.dgm;
		og += c.dog;
		if KIND != KIND_CYL {
			d2 += c.dd2;
		}
		rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		let wn = rng as i32 as f32 * (1.0 / 2147483648.0);
		tn += ct * (wn - tn);
		let drv = gam * (gm + turb * tn);
		let bi = lagrange_read::<FAST>(mb, widx, cm + n + om, d1);
		// At the flute edge the rocking air column alternately masks
		// and exposes the turbulent jet over each cycle of the tone.
		let air = if KIND == KIND_JET { 1.0 + clampr(1.8 * bi, -0.85, 0.85) } else { 1.0 };
		let hiss = if KIND == KIND_JET {
			x1 += c.jet_lp * (wn - x1);
			1.49 * x1 // restore breath level lost to the high-frequency rolloff
		} else {
			wn
		};
		*no += bo * hiss * air;
		let y = if KIND == KIND_JET {
			// bore: one-pole loss lowpass, DC blocker, reflection
			lp += cbs * (bi - lp);
			dcy = lp - dcx + gs * dcy;
			dcx = lp;
			let tmp = g * dcy;
			// jet: deflected by the acoustic flow at the mouth hole, the deflection travels with
			// the jet to the edge (delay d2); the edge splits it (saturating, offset -> even
			// harmonics). The gain grows with the breath (jet speed).
			put::<FAST, SHORT_LEN>(sb, cs + n, widx, tmp);
			let j0 = d2 as i32;
			let fj = d2 - j0 as f32;
			let c0 = widx.wrapping_sub(j0 as u32);
			let sf = cs + n + os - j0;
			let (s0, s1) = (at::<FAST, SHORT_LEN>(sb, sf, c0), at::<FAST, SHORT_LEN>(sb, sf - 1, c0.wrapping_sub(1)));
			let jx = clampr(drv * (jn * tn - JET_GAIN * (s0 + fj * (s1 - s0))) + joff, -1.5, 1.5);
			let jt = (jx * (1.0 - 0.148148148 * jx * jx) - soff) * ja;
			// The first puff of air displaces the column, then recoils. One smooth
			// bipolar pulse seeds the bore's fundamental instead of waiting hundreds
			// of milliseconds for tiny random eddies to build it from silence.
			let mut pulse = 0.0;
			if s.jet_phase < 1.0 {
				let x = 2.0 * s.jet_phase - 1.0;
				pulse = c.jet_kick * x * (1.0 - x.abs());
				s.jet_phase += c.jet_step;
			}
			put::<FAST, MAIN_LEN>(mb, cm + n, widx, jt + tmp + pulse);
			widx = widx.wrapping_add(1);
			// Bore, edge tone and jet asymmetry through the mouth hole.
			let edge = c.jet_h2 * (1.0 + 2.0 * turb * tn);
			lp2 += c.jet_cover * (bi + body * jt + edge * bi * bi - lp2);
			lp2
		} else {
			// lattice / bell: 2-pole lowpass, reflection
			let yl = bb0 * bi + lp;
			lp = 2.0 * bb0 * bi - ba1 * yl + lp2;
			lp2 = bb0 * bi - ba2 * yl;
			let am = -g * yl;
			let mut bm = 0.0f32;
			let vv = if KIND == KIND_CONE {
				let j0 = d2 as i32;
				let fj = d2 - j0 as f32;
				let c0 = widx.wrapping_sub(j0 as u32);
				let sf = cs + n + os - j0;
				let (s0, s1) = (at::<FAST, SHORT_LEN>(sb, sf, c0), at::<FAST, SHORT_LEN>(sb, sf - 1, c0.wrapping_sub(1)));
				ls += cbs * (s0 + fj * (s1 - s0) - ls);
				bm = -gs * ls;
				am + bm
			} else {
				2.0 * am
			};
			// reed displacement from the previous pressure difference, then the flow
			let x = rb * (pm1 - gm1) + r1 * x1 + r2 * x2;
			x2 = x1;
			x1 = x;
			let w = zeta * fmax(1.0 + x, 0.0);
			let xx = drv - vv;
			let uabs = 0.5 * w * (math::sqrt(w * w + 4.0 * xx.abs()) - w);
			let u = if xx >= 0.0 { uabs } else { -uabs };
			let p = vv + u;
			pm1 = p;
			gm1 = drv;
			if KIND == KIND_CONE {
				put::<FAST, MAIN_LEN>(mb, cm + n, widx, bm + u);
				put::<FAST, SHORT_LEN>(sb, cs + n, widx, am + u);
			} else {
				put::<FAST, MAIN_LEN>(mb, cm + n, widx, am + u);
			}
			widx = widx.wrapping_add(1);
			let bell = (bi + am) + body * bi;
			if KIND == KIND_CONE { bell + c.apex_wave * bm + c.reed_flow * u } else { bell }
		};
		let y = if KIND == KIND_CONE { y + c.cover * (yp - y) } else { y };
		let yo = og * (y + kb * (y - yp));
		yp = y;
		*mo += yo;
		peak = fmax(peak, yo.abs());
	}
	s.widx = widx;
	s.rng = rng;
	s.lp = lp;
	s.lp2 = lp2;
	s.ls = ls;
	s.dcx = dcx;
	s.dcy = dcy;
	s.x1 = x1;
	s.x2 = x2;
	s.pm1 = pm1;
	s.gm1 = gm1;
	s.tn = tn;
	s.yp = yp;
	peak
}

/// what a voice's block reads of the engine
/// the smoothers' steps given at 48 kHz, per block unless said, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the parameters' glide (~50 ms); r48: a glide's least step is a share of the range per block
	/// of 48 kHz
	glide: f32,
	r48: f32,
	/// timbre (~20 ms), the tongue's decay (~16 ms), the growl's onset
	timbre: f32,
	tongue: f32,
	growl: f32,
	/// the growl's wandering rate and depth (~0.15-0.25 s)
	growl_rate: NoiseStep,
	growl_depth: NoiseStep,
	/// the shake envelope's attack and release
	shake_up: f32,
	shake_down: f32,
	/// per sample: the jet's DC blocker in the bore (a pole), the output's (~10 Hz)
	jet_dc: f32,
	dc: f32,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			glide: step48(0.012, r48),
			r48,
			timbre: step48(0.03, r48),
			tongue: decay48(0.94, r48),
			growl: step48(0.05, r48),
			growl_rate: NoiseStep::at(0.0027, 14.0, r48),
			growl_depth: NoiseStep::at(0.0045, 11.0, r48),
			shake_up: step48(0.2, r48),
			shake_down: step48(0.02, r48),
			jet_dc: decay48(0.995, r48),
			dc: decay48(0.99871, r48),
		}
	}
}

struct Ctx<'a> {
	q: &'a [f32; NPARAMS],
	sr: f32,
	inv_sr: f32,
	kind: i32,
	instrument: usize,
	glide_n: i32,
	x48: f32,
	kp: f32,
	st: Steps,
	inv_1mp0: f32,
	inv_p0: f32,
	p_low: f32,
	shake: f32,
	vph: f32,
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn process_voice(
	s: &mut VoiceState,
	c: &NoteControls,
	e: &Ctx,
	v: usize,
	mb: &mut [f32; MAIN_LEN],
	sb: &mut [f32; SHORT_LEN],
	mix: &mut [f32; BLOCK],
	nmix: &mut [f32; BLOCK],
) {
	let q = e.q;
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
			s.starts = c.starts; // (a silent voice follows the count: it wakes as a new note)
			return;
		}
		s.active = 1;
		s.quiet = 0;
		wake = true;
	}
	clear_lines(s, mb, sb); // (a voice from silence: its lines before it plays)
	// a new note: the host's count of the notes started on the voice moved (NoteControls::starts),
	// also at the same pitch or while the voice still sounds; a pitch that jumps without it is the
	// same note slid or bent (wake: the voice starts from silence)
	let new_note = c.starts != s.starts;
	s.starts = c.starts;
	// a slur changes the fingering over GLIDE_S (NoteGlide: at once, the reed slaps shut once); a
	// new note starts at its own pitch (NoteGlide's first block of a note)
	if new_note {
		s.glide.held = false;
	}
	let sax = (2..=5).contains(&e.instrument);
	if pres > 0.0 {
		s.release_k = 0.0;
	} else if s.glide.held && (sax || e.kind == KIND_JET) {
		// A quick lift cuts the air in 3 ms. Ease it off for a 22 ms decay.
		let ease = 1.0 - clampr(-c.pressure_rate, 0.0, 1.0);
		let ms = 3.0 + 19.0 * ease * ease;
		s.release_k = 1.0 - math::exp2(-1442.7 * BLOCK as f32 * e.inv_sr / ms);
	}
	let mut note = s.glide.next(c.pitch, pres > 0.0, e.glide_n);
	if note.is_nan() {
		note = 60.0;
	}
	note = clampr(note, NOTE_MIN, NOTE_MAX);

	let sr = e.sr;
	let kind = e.kind;
	// life (micro-randomness, never a vibrato): every note draws its own small offsets; the flicker
	// noises are one-pole filtered uniform noise of unit spread (~10 ms and ~300 ms pitch, ~120 ms
	// level, ~80 ms brightness, ~50 ms breath noise). Off (life 0): the voice as without it.
	let life = clampr(q[LIFE], 0.0, 1.0);
	let life_on = life > 0.0;
	let (mut l_cents, mut l_br, mut l_lv, mut l_nz, mut l_kp, mut l_tg) = (0.0f32, 0.0f32, 1.0f32, 1.0f32, 1.0f32, 1.0f32);
	if life_on {
		let mut r = s.lrng;
		let mut nz = || {
			r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			r as i32 as f32 * (1.0 / 2147483648.0)
		};
		if new_note || wake {
			s.lpo = 3.0 * nz(); // cents
			s.lbo = 0.15 * nz(); // embouchure brightness
			s.lkp = 1.0 + 0.3 * nz();
			s.ltg = 1.0 + 0.25 * nz();
			s.lnn = 1.0 + 0.3 * nz();
		}
		let dt = BLOCK as f32 * e.inv_sr;
		s.lpo *= 1.0 - dt * 10.0; // settles in ~0.1 s
		let mut flick = |x: &mut f32, tau: f32| {
			let a = fmin(dt / tau, 1.0);
			*x = clampr(*x + a * (1.732 * math::sqrt(2.0 / a) * nz() - *x), -3.0, 3.0);
		};
		flick(&mut s.lnf, 0.01);
		flick(&mut s.lns, 0.3);
		flick(&mut s.llv, 0.12);
		flick(&mut s.lbr, 0.08);
		flick(&mut s.lnz, 0.05);
		s.lrng = r;
		l_cents = life * (s.lpo + 1.6 * s.lnf + 1.2 * s.lns);
		l_br = life * (s.lbo + 0.06 * s.lbr);
		l_lv = 1.0 + 0.05 * life * s.llv;
		// Below the flute's speaking pressure, rapid changes in the exposed
		// breath can sound like crackle. Keep the per-note variation.
		let flicker = if kind == KIND_JET { 0.11 } else { 0.35 };
		l_nz = fmax(1.0 + life * (s.lnn - 1.0 + flicker * s.lnz), 0.0);
		l_kp = 1.0 + life * (s.lkp - 1.0);
		l_tg = 1.0 + life * (s.ltg - 1.0);
	}
	// breath smoothing (attack), timbre, tongue, growl
	let kp = if s.release_k > 0.0 { s.release_k } else { fmin(e.kp * l_kp, 1.0) };
	s.ps += kp * (pres - s.ps);
	if s.ps < 1e-6 {
		s.ps = 0.0;
	}
	let ps = s.ps;
	s.ty += e.st.timbre * (clampr(c.timbre, -1.0, 1.0) - s.ty);
	let ty = s.ty;
	// Taper the flute's faster transients below its natural range, where
	// a long bass tube needs more time to establish the fundamental.
	let natural = if kind == KIND_JET { clampr((note - 43.0) / 17.0, 0.0, 1.0) } else { 0.0 };
	let strike = if kind == KIND_JET { vplev + natural * (vp * vp - vplev) } else { vplev };
	// A mono fingering can pass a tongue strike while keeping the note count.
	// Require a jump from a relaxed tongue, not a sustained pressure ramp.
	let retongue = kind == KIND_JET && s.tongue < 0.1 && vp > 0.45;
	s.tongue = fmax(s.tongue * e.st.tongue, strike); // ~16 ms
	if s.tongue < 1e-6 {
		s.tongue = 0.0;
	}
	let tg = s.tongue;
	if sax {
		// 58 ms lip recovery. Reset on a fresh articulation, leave bends and slurs alone.
		if wake || new_note {
			s.bite_lag = 0.0;
			s.air = 0.0;
		}
		s.air += 23.0 * BLOCK as f32 * e.inv_sr * (ps - s.air);
		let hold = if new_note || wake { 0.0 } else { s.bite * (1.0 - 17.0 * BLOCK as f32 * e.inv_sr) };
		s.bite = fmax(hold, vp * q[TONGUE] * l_tg);
		s.bite_lag += 7.2 * BLOCK as f32 * e.inv_sr * (s.bite - s.bite_lag);
		if s.bite_lag < 1e-6 {
			s.bite_lag = 0.0;
		}
		if s.bite < 1e-6 {
			s.bite = 0.0;
		}
	}
	let gr_t = if sax { sax::growl(ps, q[GROWL_FROM]) } else { clampr((ps - q[GROWL_FROM]) * 3.0, 0.0, 1.0) } + e.shake;
	s.growl += e.st.growl * (fmin(gr_t, 1.2) - s.growl);
	if s.growl < 1e-6 {
		s.growl = 0.0;
	}
	let ebr = if life_on { q[TILT_BRIGHT] * ty + l_br } else { q[TILT_BRIGHT] * ty }; // embouchure brightness -1..1
	let sub = q[TILT_BREATH] * fmax(-ty, 0.0); // subtone / covered amount 0..1

	// The flute jet outruns the player's adjustment of the lip opening.
	// A surging breath exposes the edge, a falling breath leaves loose air.
	let (rise, spill) = if kind == KIND_JET {
		if wake || new_note || retongue {
			// A soft articulation gradually opens the lip plate; a hard one
			// exposes the edge immediately. Held pressure then takes over.
			let target = natural * clampr((vp - 0.45) * 2.0 * q[TONGUE] * l_tg, -0.5, 0.65);
			if wake || new_note {
				s.air = 0.0;
				s.bite = target;
				s.bite_lag = 0.0;
			} else {
				// Open the edge over ~5 ms, keeping the breath and bore continuous.
				s.bite_lag = target - s.bite;
			}
		} else {
			s.bite *= 1.0 - 8.0 * BLOCK as f32 * e.inv_sr;
			if s.bite_lag.abs() >= 1e-6 {
				let step = 180.0 * BLOCK as f32 * e.inv_sr * s.bite_lag;
				s.bite += step;
				s.bite_lag -= step;
			}
			if s.bite.abs() < 1e-6 {
				s.bite = 0.0;
			}
		}
		s.air += 16.0 * BLOCK as f32 * e.inv_sr * (ps - s.air);
		(fmax(ps - s.air, 0.0), fmax(s.air - ps, 0.0))
	} else {
		(0.0, 0.0)
	};

	// pitch (with the automatic vibrato) and the fundamental
	let vibs = q[VIB] * sin_turns(e.vph + 0.13 * v as f32);
	let nt = if life_on { note + vibs + 0.01 * l_cents } else { note + vibs };
	let nt = if kind == KIND_JET { nt - natural * (0.14 * rise + 0.20 * spill) } else { nt };
	// Compensate for the few cents the subtone flattens the reed. A tongued attack settles
	// up into the note as lip pressure catches up.
	let nt = if sax {
		// Lip pressure catches up with the tongue after about 85 ms. Let pitch settle
		// there while the slower recovery continues to shape tone and amplitude.
		let scoop = fmax(s.bite - s.bite_lag * s.bite_lag / (s.bite + 1e-6), 0.0);
		nt + 0.072 * sub - 1.55 * scoop * (1.0 + sub) - 0.26 * fmax(s.air - ps, 0.0) + 0.035 * life * s.lns
	} else {
		nt
	};
	let pp = (sr * (1.0 / 440.0)) * math::exp2((69.0 - nt) * (1.0 / 12.0));
	let f0 = 440.0 * math::exp2((nt - 69.0) * (1.0 / 12.0));
	let isr = e.inv_sr;
	let p_2pi = pp * 0.15915494; // 1 / w0
	let w0 = 6.2831853 / pp;
	let (sw, cw) = (sin_poly(w0), cos_poly(w0));

	let mut b = BlockCoef::default();
	let tau;
	// loop filter cutoff: lattice, opening with breath and forward embouchure, at least 2 f0
	let mut fc = q[LATTICE] * math::exp2(q[LAT_BREATH] * (ps - 0.5) + 0.5 * ebr - 0.3 * sub);
	if kind == KIND_JET {
		// at least 3 f0 (its 2nd and 3rd harmonics), at most 7 f0: a jet half a period long drives
		// the 3rd mode as well as the 1st, and a loop that passes it as freely overblows the low notes
		fc = fmin(fmax(fc, 3.0 * f0), 7.0 * f0);
		let cp = math::exp2(-fc * (6.2831853 * 1.442695) * isr);
		b.cbs = 1.0 - cp;
		// On an extended tube the fixed DC blocker would remove much of the
		// fundamental and let the third mode take over. Keep the corner below
		// the playing frequency and account for its phase in the loop length.
		b.gs = fmax(e.st.jet_dc, 1.0 - 0.14 * w0);
		// phase delays at f0: one-pole lowpass (lag) and DC blocker (lead)
		let t_lp = atan_pos(cp * sw / (1.0 - cp * cw)) * p_2pi;
		let ph_dc = atan2_r(sw, 1.0 - cw) - atan2_r(b.gs * sw, 1.0 - b.gs * cw);
		tau = t_lp - ph_dc * p_2pi;
		b.bb0 = 0.0;
		b.ba1 = 0.0;
		b.ba2 = 0.0;
	} else {
		fc = fmax(fc, 2.0 * f0);
		let kk = math::tan0(fmin(fc * 3.1415927 * isr, 1.2));
		let bn = 1.0 / (1.0 + 1.4142136 * kk + kk * kk);
		b.bb0 = kk * kk * bn;
		b.ba1 = 2.0 * (kk * kk - 1.0) * bn;
		b.ba2 = (1.0 - 1.4142136 * kk + kk * kk) * bn;
		let (c2w, s2w) = (2.0 * cw * cw - 1.0, 2.0 * sw * cw);
		tau = 1.0 + atan2_r(-(b.ba1 * sw + b.ba2 * s2w), 1.0 + b.ba1 * cw + b.ba2 * c2w) * p_2pi;
		b.cbs = 1.0;
		b.gs = 0.997;
	}
	// release: once the breath is gone, the bore dies out in ~0.1 s whatever its length
	let rel = clampr(1.0 - ps * 20.0, 0.0, 1.0) * (9.97 / 0.1) * e.inv_sr;
	b.g = clampr(q[LOSS], 0.5, 0.999);

	// reed (mass-spring, centered differences, stable for omega*T < 2)
	{
		let zeta = clampr(q[REED_OPEN], 0.05, 1.0) * (1.0 + 0.25 * ebr) * (1.0 - 0.15 * sub);
		let fr = fmax(clampr(q[REED_FREQ], 500.0, 12000.0), 6.0 * f0);
		let wr = fmin(fr * 6.2831853 * isr, 1.4);
		let qr = clampr(q[REED_DAMP], 0.1, 2.0) * (1.0 - 0.2 * ebr);
		let iw = 1.0 / wr;
		let (a_, b_) = (iw * iw, 0.5 * qr * iw);
		let ia0 = 1.0 / (a_ + b_);
		b.zeta = zeta;
		b.rb = ia0;
		b.r1 = (2.0 * a_ - 1.0) * ia0;
		b.r2 = -(a_ - b_) * ia0;
	}

	// delay lengths: loop delay + filter phase delays + correction = period
	let corr = tuning_corr(e.instrument, nt) * e.x48;
	let d1_t;
	let mut d2_t = 1.0f32;
	if kind == KIND_CYL {
		d1_t = clampr(0.5 * pp - tau - corr, 2.0, delay_max(MAIN48, 5, e.x48));
	} else if kind == KIND_CONE {
		// apex: fixed length (its share at the lowest note is q[APEX]), at most 45% of the period
		let ap = clampr(q[APEX], 0.05, 0.5);
		let beta = clampr(ap * e.p_low * f0 * isr, ap, 0.45); // p_low / P
		let cps = math::exp2(-clampr(q[APEX_LP], 1.0, 30.0) * f0 * (6.2831853 * 1.442695) * isr);
		b.cbs = 1.0 - cps;
		let taus = atan_pos(cps * sw / (1.0 - cps * cw)) * p_2pi;
		d2_t = clampr(beta * pp - taus, 1.0, delay_max(SHORT48, 2, e.x48));
		d1_t = clampr(pp - d2_t - taus - tau - corr, 2.0, delay_max(MAIN48, 5, e.x48));
		b.gs = 0.997 * math::exp2(-rel * d2_t);
	} else {
		d1_t = clampr(pp - tau - corr, 2.0, delay_max(MAIN48, 5, e.x48));
		d2_t = clampr(clampr(q[JET], 0.05, 1.0) * pp, 1.0, delay_max(SHORT48, 2, e.x48));
	}
	b.g *= math::exp2(-rel * d1_t);
	if new_note || wake {
		s.d1 = d1_t;
		s.d2 = d2_t;
	}
	b.d1 = s.d1;
	b.dd1 = (d1_t - s.d1) * (1.0 / BLOCK as f32);
	b.d2 = s.d2;
	b.dd2 = (d2_t - s.d2) * (1.0 / BLOCK as f32);
	s.d1 = d1_t;
	s.d2 = d2_t;

	// breath drive with tongue kick; growl and breath vibrato as a multiplier
	let gam_t = fmin(
		drive_of(q, ps, kind, e.inv_p0, e.inv_1mp0)
			* (1.0 + (if life_on { q[TONGUE] * l_tg } else { q[TONGUE] }) * tg)
			* (1.0 - 0.08 * sub),
		if kind == KIND_JET { 1.4 } else { 0.94 },
	);
	let gam_t = if sax { sax::support(gam_t * (1.0 + s.bite), ps, q[SPEAK], s.air) } else { gam_t };
	b.gam = s.gam;
	b.dgam = (gam_t - s.gam) * (1.0 / BLOCK as f32);
	s.gam = gam_t;
	// Each roll has its own length and depth. The flute and saxes flutter around 24 Hz, with
	// a separate sung growl on the saxes. Other reeds dip the drive around 15 Hz and modulate it
	// at half the pitch (up to 200 Hz) to pull alternate periods apart.
	let mut gmod = 0.0f32;
	if s.growl > 0.0 {
		let bdt = BLOCK as f32 * isr;
		let mut gr = s.grng;
		let mut nz = || {
			gr = gr.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			gr as i32 as f32 * (1.0 / 2147483648.0)
		};
		e.st.growl_rate.tick(&mut s.gn, nz());
		s.gn = clampr(s.gn, -1.0, 1.0);
		e.st.growl_depth.tick(&mut s.gd, nz());
		s.gd = clampr(s.gd, -1.0, 1.0);
		s.gb *= 1.0 - 6.5 * bdt;
		let rate = if kind == KIND_JET || sax { 24.0 } else { 15.0 };
		s.gph += rate * (1.0 + 0.3 * s.gn) * s.gcr * bdt;
		if s.gph >= 1.0 {
			s.gph -= s.gph as i32 as f32;
			s.gcd = 0.75 + 0.25 * nz();
			s.gcr = 1.0 + 0.3 * nz();
			s.gpz = 0.75 + 0.25 * nz();
			if nz() > 0.88 {
				s.gb = 1.0;
			}
		}
		let hz = if sax { 103.0 + 13.0 * s.gn + 8.0 * s.gcr } else { clampr(0.5 * f0, 25.0, 200.0) };
		s.gsph += hz * bdt;
		s.gsph -= s.gsph as i32 as f32;
		s.grng = gr;
		let gdc = fmin(clampr(1.0 + 0.4 * s.gd, 0.3, 1.4) * s.gcd * (1.0 + 0.5 * s.gb), 1.4);
		let w = 0.5 + 0.5 * sin_turns(s.gph);
		gmod = if sax {
			sax::throat(s, e.shake, gdc, w, f0)
		} else if kind == KIND_JET {
			// Flutter tongue: a brief interruption of the jet on each roll.
			-1.4 * w * w * w
		} else {
			-1.1 * gdc * w * w + 0.7 * gdc * s.gpz * sin_turns(s.gsph)
		};
	}
	let mut throat = q[GROWL] * s.growl * gmod;
	if kind == KIND_JET {
		throat = fmax(throat, -1.0); // the tongue closes the jet, never reverses it
	} else if sax {
		throat = fmax(throat, -0.88);
	}
	let mut breath_vib = q[VIB_BREATH] * sin_turns(e.vph + 0.13 * v as f32 + 0.25);
	if kind == KIND_JET {
		// Let the breath pulse bloom after the attack. Life varies its depth.
		breath_vib *= natural * clampr(s.air * 1.8, 0.0, 1.0) * clampr(1.0 + 0.52 * life * s.lbr, 0.0, 1.8);
	}
	let gm_t = 1.0 + throat + breath_vib;
	b.gm = s.gm;
	b.dgm = (gm_t - s.gm) * (1.0 / BLOCK as f32);
	s.gm = gm_t;
	// output gain: physics, optionally scaled with breath
	let psc = clampr(ps, 0.0, 1.3);
	let mut og_t = q[LEVEL] * ((1.0 - q[DYN_GAIN]) + q[DYN_GAIN] * psc);
	if kind == KIND_JET {
		og_t *= fmax(1.0 + 0.32 * throat + breath_vib + natural * (0.12 * life * s.llv - 0.36 * rise), 0.0);
		og_t *= 1.0 + s.bite;
	}
	if sax {
		og_t *= sax::bloom(ps, q[SPEAK], e.p_low * f0 * isr);
		// A fast tongue opens the reed abruptly. Without this transient compensation the
		// reed closes under the pressure kick and a strong attack can be quieter than a soft one.
		let lift = 4.4 * s.bite - 0.95 * fmax(ps - s.air, 0.0);
		og_t *= 1.0 + clampr(lift, -0.28, 0.4) - 0.18 * sax::relax(s);
	}
	if life_on {
		og_t *= l_lv;
	}
	b.og = s.og;
	b.dog = (og_t - s.og) * (1.0 / BLOCK as f32);
	s.og = og_t;
	// noise: turbulence on the drive (lowpass ~2 kHz); audible breath: rises with pres^2 up to the
	// speaking pressure, then settles to a quieter part of the tone; tongue "t" burst
	b.turb = q[TURB] * (1.0 + 2.0 * sub) + 0.1 * tg;
	b.ct = 0.25;
	let mut nr = clampr(ps * e.inv_p0, 0.0, 1.0);
	if kind == KIND_JET {
		// Round seven-bit pressure steps in exposed air over ~18 ms.
		// Keep tongue attacks, releases and bore excitation immediate.
		if wake || new_note || pres <= 0.0 || tg > 0.1 {
			s.x2 = nr;
		} else {
			// Limit the lag to roughly one step at the default threshold.
			let prev = clampr(s.x2, nr - 0.08, nr + 0.08);
			s.x2 = prev + 56.0 * BLOCK as f32 * e.inv_sr * (nr - prev);
			nr = s.x2;
		}
	}
	let speaking = clampr((ps - clampr(q[SPEAK], 0.02, 0.6)) * 4.0, 0.0, 1.0);
	b.bo = 0.02 * (q[BREATH] * nr * nr * (1.0 - 0.6 * speaking) * (1.0 + 2.0 * sub) * (0.5 + 0.5 * psc) + q[TONGUE_NOISE] * tg * nr);
	if life_on {
		b.bo *= l_nz;
	}
	b.body = q[BODY];
	b.kb = clampr(q[BR_BREATH], 0.0, 8.0) * psc * psc;
	if sax {
		sax::voicing(&mut b, s, e, sub, ebr, e.p_low * f0 * isr);
	}
	if kind == KIND_JET {
		// Also re-arm when a player takes a breath with the key held.
		if new_note || wake || ps < q[SPEAK] * 0.25 {
			s.jet_phase = 0.0;
		}
		if s.jet_phase < 1.0 && (ps >= q[SPEAK] || s.jet_phase > 0.0) {
			// A quickly rearticulated tube may still be ringing. Align the
			// first push with it so a soft attack cannot cancel the column.
			if s.jet_phase == 0.0 {
				let first = mb[(s.widx.wrapping_sub((0.75 * s.d1) as u32) & MM) as usize];
				let last = mb[(s.widx.wrapping_sub((0.25 * s.d1) as u32) & MM) as usize];
				s.pm1 = if first - last > 0.008 { -1.0 } else { 1.0 };
			}
			b.jet_step = f0 * isr;
			b.jet_kick = s.pm1 * (0.22 + 0.82 * q[TONGUE] * tg * l_tg);
		}
		let upper = clampr((note - 58.0) / 28.0, 0.0, 1.0);
		// A short upper-register tube needs a more definite puff to
		// establish its tone before the player reaches full pressure.
		let top = clampr((note - 72.0) / 12.0, 0.0, 1.0);
		b.jet_kick *= 1.0 + 0.44 * top * clampr((0.35 - pres) * 5.0, 0.0, 1.0);
		// A faster, narrower jet favours even harmonics in the upper
		// register. Shape the radiation outside the feedback loop.
		b.joff = clampr(q[JET_OFF] * (0.5 + 0.75 * psc + 0.7 * ebr), 0.0, 0.8);
		let edge = 0.38 + 1.08 * psc + 0.36 * ebr + life * (1.1 * s.lbr + 0.6 * s.lns) + 1.8 * (gm_t - 1.0);
		b.jet_h2 = b.joff * clampr(1.0 + upper * edge + 2.25 * rise - 1.6 * spill + 2.0 * s.bite, 0.25, 3.5);
		// The breath bus bypasses the radiation high-pass. Follow its low
		// register attenuation so air cannot drown out a transposed bass note.
		let radiation = fmin(f0 / fmax(q[RAD_HP], 1.0), 1.0);
		b.bo *= (1.0 + 2.5 * speaking - 2.0 * throat) * radiation;
		b.bo *= 1.0 + 0.42 * upper + 1.35 * rise + spill;
		b.turb = fmin(b.turb * (1.0 - 2.5 * throat + upper * (0.65 + 0.75 * rise)), 0.4);
		b.body *= clampr(0.25 + 0.8 * psc + 0.32 * ebr + 0.45 * rise - 0.5 * spill, 0.1, 1.4);
		b.jet_cover = 1.0 - math::exp2(-w0 * 1.442695 * fmax(1.2 + 1.55 * psc + 1.15 * ebr, 1.0));
		// Round off the white hiss above the breath formant. Filter only
		// the radiated air so the waveguide keeps its original turbulence.
		b.jet_lp = 1.0 - math::exp2(-(1.4 - 0.46 * top) * q[NOISE_HZ] * (6.2831853 * 1.442695) * isr);
	}
	if sax || kind == KIND_JET {
		b.bo *= air_gain(ps, nr, note, sax);
	}
	b.soff = b.joff * (1.0 - 0.148148148 * b.joff * b.joff);
	b.ja = JET_AMP;
	b.jn = if kind == KIND_JET { 4.0 * b.turb } else { 0.0 };

	let peak = match kind {
		KIND_CYL => match fast_slots::<KIND_CYL>(s.widx, &b) {
			Some(f) => run_voice::<KIND_CYL, true>(s, &b, f, mb, sb, mix, nmix),
			None => run_voice::<KIND_CYL, false>(s, &b, (0, 0, 0, 0), mb, sb, mix, nmix),
		},
		KIND_CONE => match fast_slots::<KIND_CONE>(s.widx, &b) {
			Some(f) => run_voice::<KIND_CONE, true>(s, &b, f, mb, sb, mix, nmix),
			None => run_voice::<KIND_CONE, false>(s, &b, (0, 0, 0, 0), mb, sb, mix, nmix),
		},
		_ => match fast_slots::<KIND_JET>(s.widx, &b) {
			Some(f) => run_voice::<KIND_JET, true>(s, &b, f, mb, sb, mix, nmix),
			None => run_voice::<KIND_JET, false>(s, &b, (0, 0, 0, 0), mb, sb, mix, nmix),
		},
	};

	// safety: reset a voice whose state went non-finite or absurd
	if !(s.lp.abs() + s.x1.abs() + s.pm1.abs() + s.dcy.abs() + peak < 1000.0) {
		reset_voice(s, v);
		return;
	}
	if kind == KIND_JET {
		// A held key can fade to breath alone. Track the peak through
		// zero crossings and scale the quiet threshold by voice gain.
		// Re-arm well below speaking pressure so slight fluctuations
		// can't repeatedly kick a sounding note.
		s.ls = fmax(peak, s.ls * e.st.tongue);
		if s.jet_phase >= 1.0 && ps < 0.88 * q[SPEAK] && s.ls < 0.025 * s.og {
			s.jet_phase = 0.0;
		}
	}
	if pres <= 0.0 && peak < 2e-5 && (!sax || s.air < 0.006) {
		s.quiet += 1;
		if s.quiet > (pp * (1.0 / BLOCK as f32)) as i32 + 3 {
			s.active = 0;
		}
	} else {
		s.quiet = 0;
	}
}

impl Wind {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.g = INSTRUMENT_AT_REST;
		self.shake = 0.0;
		self.vph = 0.0;
		self.hp_s = 0.0;
		self.lp_s = 0.0;
		self.f1s = SvfState { ic1: 0.0, ic2: 0.0 };
		self.f2s = self.f1s;
		self.nbs = self.f1s;
		self.dc1 = 0.0;
		self.dcx = 0.0;
		self.mix = [0.0; BLOCK];
		self.nmix = [0.0; BLOCK];
		for (v, (c, s)) in self.vc.iter_mut().zip(self.vs.iter_mut()).enumerate() {
			*c = NOTE_AT_REST;
			s.starts = 0;
			reset_voice(s, v);
		}
	}
	/// the instrument of p: its lowest note and tuning; a change of excitation kind silences the voices
	fn instrument_changed(&mut self) {
		let k = clampr(self.p[INSTRUMENT], 0.0, (NUM_INSTRUMENTS - 1) as f32) as usize;
		self.instrument = k;
		self.low_note = INSTRUMENTS[k].low_note;
		if INSTRUMENTS[k].kind != self.kind {
			self.kind = INSTRUMENTS[k].kind;
			for (v, s) in self.vs.iter_mut().enumerate() {
				reset_voice(s, v);
			}
		}
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.ps = self.p;
		self.instrument_changed();
		// A silent preset change must not inherit the previous instrument's
		// vibrato clock. Keep the phase continuous across a live edit.
		if self.active_voices() == 0 {
			self.vph = 0.0;
		}
	}
}

// SAFETY: plain data (numbers, arrays and structs of them, a raw pointer): zeroed memory is a value
unsafe impl Engine for Wind {
	const INFO: EngineInfo = EngineInfo {
		name: c"wind",
		title: Some(c"Wind"),
		short_name: c"wind",
		summary: c"woodwinds: reed and jet driven bores, cylindrical and conical (9 presets)",
		// pressure, pressure_rate, timbre (the embouchure), motion.accel_g (saxes and flute); sustain is not read
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::ACCEL,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 2.0,
		cost: 62.5,
		led: 0x004000,
		mono: MonoFamily::Finger,
		heroes: heroes([c"reed_open", c"attack", c"bright", c"breath", c"growl", c"vib", c"body", c"tongue"]),
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// the rates whose pitch is further from 48 kHz than the default 3 cents, each a known fault with
	// its bound (a cent or two above every preset's worst, measured 2026-10-25)
	const CONFORMANCE: Conformance = Conformance {
		rate_tolerances: &[RateTolerance {
			rate: 11025,
			cents: 16.0,
			may_not_sound: false,
			why: c"not diagnosed yet (the bore's delay correction scales with the rate)",
		}], // 14.2
		..Conformance::DEFAULT
	};
	// (init() leaves the delay lines to the blocks after it: a voice's are cleared before it plays,
	// one silent voice's a block; so the regions' bytes after init are what they were, and the
	// sound is as over zeros)
	type Stream = StreamMemory;
	type Bulk = BulkMemory;

	// (the regions are the host's, valid until the next init: the Engine contract)
	#[allow(clippy::not_unsafe_ptr_arg_deref)]
	fn init(&mut self, stream: *mut StreamMemory, bulk: *mut BulkMemory, sample_rate: i32, voices: usize) {
		self.stream = stream;
		self.bulk = bulk;
		self.sr = sample_rate as f32;
		self.inv_sr = 1.0 / self.sr;
		self.glide_n = NoteGlide::blocks_for(GLIDE_S, self.sr, BLOCK as i32);
		self.x48 = self.sr / 48000.0; // (exactly 1 at 48 kHz)
		self.st = Steps::at(r48(self.sr));
		self.nvoices = voices;
		self.kind = INSTRUMENTS[FACTORY[DEFAULT_PRESET][INSTRUMENT] as i32 as usize].kind;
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
		// smooth the live parameters towards the written values (~50 ms time constant: bore and reed
		// edits then glide the pitch of a held note by a few cents instead of stepping it; the glide
		// arrives, params.h glide_param)
		for ((ps, &pt), d) in self.ps.iter_mut().zip(&self.p).zip(&PARAMS) {
			*ps = glide_value(*ps, pt, self.st.glide, (d.max - d.min) * self.st.r48);
		}
		let sr = self.sr;
		{
			let q = &self.ps;
			self.kp = 1.0 - math::exp2(-1442.7 * BLOCK as f32 * self.inv_sr / clampr(q[ATTACK], 0.3, 100.0));
			self.inv_1mp0 = 1.0 / (1.0 - clampr(q[SPEAK], 0.02, 0.6));
			self.inv_p0 = 1.0 / clampr(q[SPEAK], 0.02, 0.6);
		}
		self.p_low = (sr * (1.0 / 440.0)) * math::exp2((69.0 - self.low_note) * (1.0 / 12.0));
		let sh = clampr((self.g.motion.accel_g - 1.15) * 0.8, 0.0, 1.0);
		self.shake += (if sh > self.shake { self.st.shake_up } else { self.st.shake_down }) * (sh - self.shake);
		if self.shake.is_nan() {
			self.shake = 0.0;
		}
		// Start a fresh air pulse after silence. A vibrato rate edit between
		// phrases must not shift the attack of the next flute note.
		if self.kind == KIND_JET && self.active_voices() == 0 {
			self.vph = 0.0;
		}
		self.vph += clampr(self.ps[VIB_HZ], 0.1, 12.0) * (BLOCK as f32 / sr);
		self.vph -= self.vph as i32 as f32;

		self.mix = [0.0; BLOCK];
		self.nmix = [0.0; BLOCK];
		let ctx = Ctx {
			q: &self.ps,
			sr,
			inv_sr: self.inv_sr,
			kind: self.kind,
			instrument: self.instrument,
			glide_n: self.glide_n,
			x48: self.x48,
			kp: self.kp,
			st: self.st,
			inv_1mp0: self.inv_1mp0,
			inv_p0: self.inv_p0,
			p_low: self.p_low,
			shake: self.shake,
			vph: self.vph,
		};
		// SAFETY: the host lends separate stream and bulk regions until the next init
		let (b, short) = unsafe { (&mut *self.bulk, &mut *self.stream) };
		let nv = self.nvoices;
		for (v, ((s, c), (main, tube))) in
			self.vs[..nv].iter_mut().zip(&self.vc[..nv]).zip(b.main.iter_mut().zip(short.tube.iter_mut())).enumerate()
		{
			process_voice(s, c, &ctx, v, main, tube, &mut self.mix, &mut self.nmix);
		}
		// one silent voice's lines cleared a block (reset_voice leaves them), so a voice that wakes
		// finds them clear and no block clears them all
		if let Some(v) = self.vs[..nv].iter().position(|s| !s.clean) {
			clear_lines(&mut self.vs[v], &mut b.main[v], &mut short.tube[v]);
		}

		// shared output stage: radiation highpass, brightness lowpass, formants, breath bus
		let q = &self.ps;
		let chp = 1.0 - math::exp2(-clampr(q[RAD_HP], 10.0, 5000.0) * (6.2831853 * 1.442695) / sr);
		let clp = 1.0 - math::exp2(-clampr(q[BRIGHT], 200.0, 20000.0) * (6.2831853 * 1.442695) / sr);
		let fq = clampr(q[F_Q], 0.3, 8.0);
		let (c1, c2) = (svf_hz(q[F1_HZ], sr, fq), svf_hz(q[F2_HZ], sr, fq));
		let g1 = (db2lin(clampr(q[F1_DB], -24.0, 24.0)) - 1.0) * c1.k;
		let g2 = (db2lin(clampr(q[F2_DB], -24.0, 24.0)) - 1.0) * c2.k;
		let cn = svf_hz(q[NOISE_HZ], sr, 0.7);
		let sax = (2..=5).contains(&self.instrument);
		let (mut hp, mut lpo, mut a1, mut a2, mut b1, mut b2) =
			(self.hp_s, self.lp_s, self.f1s.ic1, self.f1s.ic2, self.f2s.ic1, self.f2s.ic2);
		let (mut n1, mut n2) = (self.nbs.ic1, self.nbs.ic2);
		let (mut s1, mut xp, dc) = (self.dc1, self.dcx, self.st.dc);
		for ((o, &m), &nm) in output.iter_mut().zip(&self.mix).zip(&self.nmix) {
			let x = if m.abs() < 1e4 { m } else { 0.0 }; // also catches NaN
			hp += chp * (x - hp);
			let xr = x - hp; // radiation highpass
			lpo += clp * (xr - lpo); // brightness lowpass
			let (v1, _) = svf_tick(lpo, &mut a1, &mut a2, &c1);
			let (w1, _) = svf_tick(lpo, &mut b1, &mut b2, &c2);
			let nb = if nm.abs() < 1e4 { nm } else { 0.0 };
			let (u1, u2) = svf_tick(nb, &mut n1, &mut n2, &cn);
			// Blend the lower skirt of the breath formant into the sax
			// sound, keeping air audible without a separate bright hiss.
			let air = if sax { 0.49 * u1 + 0.69 * u2 } else { u1 };
			let y = lpo + g1 * v1 + g2 * w1 + cn.k * air;
			// DC blocker (~10 Hz) and soft limit above 4 (asymptote 8)
			s1 = dc * s1 + y - xp;
			xp = y;
			let a = s1.abs();
			let lim = if a > 4.0 { 4.0 + (a - 4.0) / (1.0 + 0.25 * (a - 4.0)) } else { a };
			*o = clampr(if s1 < 0.0 { -lim } else { lim }, -8.0, 8.0);
		}
		// NaN guards; exact 0 when silent
		let sum = hp.abs() + lpo.abs() + a1.abs() + a2.abs() + b1.abs() + b2.abs() + n1.abs() + n2.abs() + s1.abs();
		if !(sum < 1e6) {
			(hp, lpo, a1, a2, b1, b2, n1, n2, s1, xp) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
		}
		if hp.abs() + lpo.abs() + a1.abs() + a2.abs() + b1.abs() + b2.abs() + n1.abs() + n2.abs() + s1.abs() + xp.abs() < 1e-9 {
			(hp, lpo, a1, a2, b1, b2, n1, n2, s1, xp) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
		}
		self.hp_s = hp;
		self.lp_s = lpo;
		self.f1s = SvfState { ic1: a1, ic2: a2 };
		self.f2s = SvfState { ic1: b1, ic2: b2 };
		self.nbs = SvfState { ic1: n1, ic2: n2 };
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
		// the DSP follows p through its smoothed copy
		if i == INSTRUMENT {
			self.instrument_changed();
		}
	}
	fn load_params(&mut self, values: &[f32], index: i32) {
		for (p, v) in self.p.iter_mut().zip(values) {
			*p = *v;
		}
		self.params_loaded(index);
	}
}

awva_component::nsc_tables!(Wind, "wind");
awva_component::nsc_component!(Wind, awva_wind_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Wind, awva_wind_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Wind, awva_wind_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Wind, awva_wind_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_wind_embedded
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

	/// A staccato low C used to give only hiss for its first 100-200 ms. Measure
	/// the pitch itself, so turning up the breath doesn't make the test pass.
	#[test]
	fn flute_speaks_in_a_short_note() {
		for rate in [22050, 48000, 96000] {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, rate, 1);
			e.set_preset(8);
			let mut c = NoteControls { pitch: 60.0, starts: 1, pressure: 0.05, gate: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut tone = |c: NoteControls| {
				let mut re = 0.0;
				let mut im = 0.0;
				let mut n = 0;
				while n < rate / 10 {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					for sample in out {
						let phase = n as f32 * 261.626 / rate as f32;
						re += sample * sin_turns(phase + 0.25);
						im += sample * sin_turns(phase);
						n += 1;
					}
				}
				2.0 * math::sqrt(re * re + im * im) / n as f32
			};
			assert!(tone(c) < 0.001, "{rate}: below the speaking pressure");
			c.pressure = 0.55;
			assert!(tone(c) > 0.01, "{rate}: no low C in the first 100 ms");
		}
	}

	#[test]
	fn sax_and_flute_hold_the_release_velocity_until_the_next_breath() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(&mut *stream, &mut *bulk, 48000, 1);
		for preset in [2, 3, 4, 5, 8] {
			e.set_preset(preset);
			let mut out = [0.0; BLOCK];
			let mut release = |speed: f32| {
				let mut c = NoteControls { pitch: 67.0, pressure: 0.7, starts: 1, gate: 1, ..NOTE_AT_REST };
				for _ in 0..150 {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				}
				assert_eq!(e.vs[0].release_k, 0.0);
				(c.gate, c.pressure, c.pressure_rate) = (0, 0.0, -speed);
				for _ in 0..15 {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					c.pressure_rate = 0.0;
				}
				e.vs[0].ps
			};
			assert!(release(0.1) > 4.0 * release(0.9));
		}
	}

	/// At the same held pressure a quick tongue should speak more strongly
	/// than a soft one, then the two should settle to a similar level.
	#[test]
	fn flute_strike_shapes_the_attack_then_yields_to_pressure() {
		let play = |strike: f32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(8);
			let mut c = NoteControls { pitch: 72.0, starts: 1, pressure: 0.625, pressure_rate: strike, gate: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut energy = [0.0; 6];
			for window in &mut energy {
				for _ in 0..4800 / BLOCK {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					c.pressure_rate = 0.0;
					*window += out.iter().map(|x| x * x).sum::<f32>();
				}
			}
			energy
		};
		let soft = play(0.25);
		let sharp = play(0.82);
		assert!(sharp[0] > 2.0 * soft[0]);
		assert!((0.9..1.1).contains(&(sharp[5] / soft[5])));
	}

	/// A mono finger change can re-tongue without advancing starts. The strike
	/// opens the edge once, leaving the air column and sustained pressure alone.
	#[test]
	fn flute_retongues_on_a_strike_but_not_a_pressure_ramp() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(&mut *stream, &mut *bulk, 48000, 1);
		e.set_preset(8);
		let mut c = NoteControls { pitch: 72.0, starts: 1, pressure: 0.6, pressure_rate: 0.47, gate: 1, ..NOTE_AT_REST };
		let mut out = [0.0; BLOCK];
		let mut play = |rate: f32, blocks: usize| {
			c.pressure_rate = rate;
			for _ in 0..blocks {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			}
			let s = &e.vs[0];
			assert!(s.air > 0.59 && s.jet_phase >= 1.0);
			s.bite
		};
		assert_eq!(play(0.47, 1000), 0.0);
		for i in 0..=100 {
			assert_eq!(play(i as f32 * 0.01, 1), 0.0);
		}
		play(0.0, 150);
		let peak = play(0.95, 40);
		assert!(peak > 0.3);
		assert!(play(0.95, 300) < peak * 0.3);
	}

	/// Let the tail of each low C ring into the next. Vary the gap by a
	/// little more than one period to cover both signs of the returning wave.
	#[test]
	fn flute_soft_repeats_keep_the_fundamental() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(&mut *stream, &mut *bulk, 48000, 1);
		e.set_preset(8);
		let mut out = [0.0; BLOCK];
		let mut first = 0.0;
		for starts in 1..=24 {
			let mut c = NoteControls { pitch: 60.0, starts, pressure_rate: 0.35, gate: 1, ..NOTE_AT_REST };
			let (mut re, mut im) = (0.0, 0.0);
			for block in 0..165 {
				c.pressure = fmin(0.05 + 0.01 * block as f32, 0.25);
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				if block >= 45 {
					for (i, y) in out.iter().enumerate() {
						let phase = (block * BLOCK + i) as f32 * (261.626 / 48000.0);
						re += y * sin_turns(phase + 0.25);
						im += y * sin_turns(phase);
					}
				}
			}
			let power = re * re + im * im;
			if starts == 1 {
				first = power;
			}
			assert!(power > 0.4 * first, "strike {starts}: {power} vs {first}");
			(c.gate, c.pressure, c.pressure_rate) = (0, 0.0, -0.55);
			for _ in 0..56 + starts % 9 {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
			}
		}
	}

	/// Preserve the crescendo up to speaking pressure, then let a quiet
	/// sounding note stand out from the hiss, especially high on the flute.
	#[test]
	fn winds_keep_the_air_crescendo_and_full_breath() {
		for (sax, pitch) in [(true, 44.0), (true, 63.0), (false, 84.0)] {
			let mut last = 0.0;
			for step in 1..=127 {
				let nr = step as f32 / 127.0;
				let level = nr * nr * air_gain(0.12 * nr, nr, pitch, sax);
				assert!(level > last);
				last = level;
			}
			assert!(air_gain(0.06, 0.5, pitch, sax) > 0.8);
			assert!((0.45..0.62).contains(&last));
			assert_eq!(air_gain(0.7, 1.0, pitch, sax), 1.0);
		}
		assert_eq!(air_gain(0.13, 1.0, 72.0, false), 1.0);
	}

	/// A steady, sub-threshold breath should have audible air without
	/// random dropouts or bright static. Measure 50 ms windows after onset.
	#[test]
	fn flute_air_stays_even_below_the_speaking_pressure() {
		// SAFETY: plain data, zeroed is a value (the Engine contract).
		let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		e.init(&mut *stream, &mut *bulk, 48000, 1);
		e.set_preset(8);
		e.p[LIFE] = 0.52;
		e.ps[LIFE] = 0.52;
		let mut c = NoteControls { pitch: 72.0, starts: 1, gate: 1, pressure: 11.0 / 127.0, ..NOTE_AT_REST };
		let mut out = [0.0; BLOCK];
		let (mut min, mut max, mut energy, mut diff, mut prev) = (1.0, 0.0, 0.0, 0.0, 0.0);
		for i in 0..32 {
			let mut power = 0.0;
			for _ in 0..2400 / BLOCK {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				for y in out {
					power += y * y;
					diff += (y - prev) * (y - prev);
					prev = y;
				}
			}
			energy += power;
			if i >= 4 {
				min = fmin(min, power);
				max = fmax(max, power);
			}
		}
		assert!(min > 1e-6 && max < 2.0 * min, "{min}..{max}");
		assert!(diff < 0.22 * energy, "{diff} vs {energy}");

		// One MPE pressure step: take the edge off, then settle.
		let start = e.vs[0].x2;
		c.pressure = 12.0 / 127.0;
		let target = c.pressure / e.ps[SPEAK];
		for _ in 0..288 / BLOCK {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		assert!(e.vs[0].x2 > start && e.vs[0].x2 < (start + target) * 0.5);
		for _ in 0..4800 / BLOCK {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		assert!((e.vs[0].x2 - target).abs() < 0.001);
	}

	/// Two gentle swells with one held key. A small pressure dip must not kick
	/// the tube again, but a breath-only interval must allow the next swell to speak.
	#[test]
	fn flute_recovers_after_the_tone_fades_with_the_key_held() {
		for rate in [48000, 96000, 192000] {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, rate, 1);
			e.set_preset(8);
			let mut out = [0.0; BLOCK];
			let mut blow = |pressure: f32| {
				let c = NoteControls { pitch: 72.0, starts: 1, gate: 1, pressure, ..NOTE_AT_REST };
				for _ in 0..rate as usize / (2 * BLOCK) {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				}
				e.vs[0].jet_phase
			};
			assert!(blow(0.147) >= 1.0);
			assert!(blow(0.115) >= 1.0);
			assert_eq!(blow(0.06), 0.0);
			assert!(blow(0.147) >= 1.0);
		}
	}

	/// the output's DC blocker has the same corner (~10 Hz) at every rate (the per-sample and
	/// per-block steps given at 48 kHz: step48)
	#[test]
	fn the_dc_blocker_has_its_corner_at_every_rate() {
		let corner = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, rate, 1);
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

	/// A new note is the host's count of the notes started on the voice moving
	/// (NoteControls::starts), never the pitch: a held note slid two semitones a block, up an octave
	/// and back, keeps its life's draws, as a slower slide does; a new note half a semitone from a
	/// ringing one, or at its pitch, starts afresh: the life redrawn, its pitch at once (no
	/// fingering glide from the last note).
	#[test]
	fn a_new_note_is_the_count_not_the_pitch() {
		for preset in 0..NUM_PRESETS as i32 {
			// SAFETY: plain data, zeroed is a value (the Engine contract).
			let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(&mut *stream, &mut *bulk, 48000, 1);
			e.set_preset(preset);
			(e.p[LIFE], e.ps[LIFE]) = (1.0, 1.0);
			let mut c = NOTE_AT_REST;
			(c.pitch, c.velocity, c.gate, c.starts, c.pressure, c.pressure_rate) = (50.0, 0.7, 1, 1, 0.7, 0.5);
			let mut out = [0.0f32; BLOCK];
			let mut block = |e: &mut Wind, c: &mut NoteControls| {
				e.process(&[*c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				let s = &e.vs[0];
				(s.glide.note, [s.lbo, s.lkp, s.ltg, s.lnn])
			};
			for _ in 0..300 {
				block(&mut e, &mut c);
			}
			let (_, draws) = block(&mut e, &mut c);
			for k in 0..24 {
				c.pitch += if k < 12 { 2.0 } else { -2.0 };
				let (_, d) = block(&mut e, &mut c);
				assert_eq!(d, draws, "preset {preset}: the slide's block {k} redrew the life");
			}
			let mut prev = draws;
			for pitch in [55.0, 55.5, 55.5] {
				for _ in 0..100 {
					block(&mut e, &mut c); // (the slide's fingering arrived)
				}
				(c.pitch, c.starts) = (pitch, c.starts.wrapping_add(1));
				let (note, d) = block(&mut e, &mut c);
				assert_eq!(note, pitch, "preset {preset}: a new note at {pitch} glided from the last");
				assert_ne!(d, prev, "preset {preset}: a new note at {pitch} kept the life's draws");
				prev = d;
			}
		}
	}

	/// Striso runs ten voices. Virtual has twice the board's capacity per region.
	#[test]
	fn delay_lines_fit_separate_host_regions() {
		let scale = if DELAY_RATE == 48_000 { 1 } else { 2 };
		assert!(core::mem::size_of::<StreamMemory>() <= scale * 100 * 1024);
		assert!(core::mem::size_of::<BulkMemory>() <= scale * 160 * 1024);
	}

	/// A switch to the engine clears no delay line in init (the board's block budget): a voice clears
	/// its own when it wakes, and the blocks after init one silent voice's each; so the engine plays
	/// the same bits over regions another engine left (bytes of 0x5a, a NaN's) as over zeros,
	/// ten notes at once in the first block too
	#[test]
	fn init_leaves_the_lines_to_the_blocks_and_plays_as_over_zeros() {
		for preset in 0..NUM_PRESETS as i32 {
			let play = |fill: u8| {
				// SAFETY: plain data, zeroed is a value (the Engine contract); both regions allow any bytes
				let mut e: std::boxed::Box<Wind> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				let mut stream: std::boxed::Box<StreamMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
				// SAFETY: plain f32 data: any bytes are a value
				unsafe {
					core::ptr::write_bytes(&mut *bulk as *mut BulkMemory, fill, 1);
					core::ptr::write_bytes(&mut *stream as *mut StreamMemory, fill, 1);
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
