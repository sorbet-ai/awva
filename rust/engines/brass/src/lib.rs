// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! brass: lip-reed brass voice (trumpet, flugelhorn, trombone, horn, euphonium, tuba, muted brass).
//!
//! A hybrid of a lip source that sets the pitch and a physical bore that shapes it:
//!
//!   lips     an outward-striking valve that opens once per period. The flow pulse is
//!            max(cos(2 pi phi) - c, 0)^2 (smooth closure, no aliasing edges); the closure c follows
//!            the breath: soft playing keeps the lips almost sinusoidal (c < -1: fundamental and a
//!            weak 2nd harmonic), loud playing closes them for most of the cycle (c -> 0.7: a narrow,
//!            harmonic-rich pulse). The oscillator is the pitch master, so the voice is always in
//!            tune with `note` and can never jump registers or squeal. Lip life: a little pitch
//!            jitter (~3 cents), breath turbulence that is modulated by the lip opening
//!            (pulse-synchronous noise), a free air stream at soft entries and fades, and at a
//!            tongued attack a short "blat": a pitch scoop from
//!            below, a burst of irregular buzz (random FM), a brighter lip pulse, an overshoot and a
//!            tongue noise "t".
//!   bore     a waveguide loop one period long (two half-period delay lines in bulk memory:
//!            mouthpiece -> bell -> mouthpiece). At the bell the wave splits: the low frequencies
//!            reflect (one-pole lowpass at the bell cutoff, times the round-trip loss g, set from a
//!            decay time in seconds), the rest radiates. The loop delay is the period minus the bell
//!            filter's phase delay, so its resonances sit on the harmonics; in steady state the
//!            radiated wave equals the source (the loop is transparent), but in time it behaves like
//!            a real bore: the attack starts as a bright buzz while the low resonances build up (the
//!            bloom), a release leaves a short ringing tail, legato note changes smear for a moment.
//!   brassiness  the wave steepens on its way to the bell like a finite-amplitude wave in a real
//!            bore (pressure crests travel faster, fronts sharpen towards shock waves): the wave that
//!            radiates is read at a delay that moves with the pressure, d = D - k * p, in two explicit
//!            stages in series (the bore line itself, then a short line on the radiated path); in
//!            series they sharpen a front far more than one stage, like the physical (implicit)
//!            solution. The read speed of each stage is limited (fronts never fold back, never get
//!            shorter than ~5 samples: no aliasing grit on high notes). This is the dominant
//!            brightness mechanism: high harmonics grow like powers of the amplitude, so soft is round
//!            and loud blares, from mf upwards. The loop itself reflects the linear wave, so it stays
//!            linear (no chaos, no subharmonics), and the bell transmits (1 - reflection) of the
//!            steepened wave. k is a time shift in samples (~ bore length), longer for low notes.
//!   body     radiation high-pass, mouthpiece cup formant (peaking band-pass), bell/tone low-pass
//!            (its cutoff also rises with the level: a gentler second brightness mechanism), mutes:
//!            one state-variable filter whose high/band/low-pass mix makes a straight mute
//!            (high-pass with a resonance) or a harmon mute (narrow nasal resonance); timbre sweeps
//!            the mute resonance (wah, level compensated) and/or the tone low-pass (plunger / hand).
//!   section  optional second player: a second lip oscillator a few cents apart, own jitter.
//!
//! Every element is passive or bounded: the source is bounded, the loop gain is < 0.95 at all
//! frequencies (the bell lowpass has a non-negative impulse response, the interpolated reads are
//! convex combinations), the steepening only re-times samples (it can't add amplitude), filter
//! coefficients and gains are clamped. A per-voice guard resets a voice whose state is non-finite
//! or absurd; the master has a DC blocker and a soft ceiling at 4.2.
//!
//! Playing:
//!   pressure   breath: dynamics and brightness together (pp mellow -> ff blaring)
//!   strike     tonguing (positive pressure_rate while held): a hard strike gives a bright blat, an
//!              accent, a slight scoop from below and a tongue "t"; re-striking a held key re-tongues
//!   release    the lips stop, the bore rings out briefly (pedal lengthens the tail a little)
//!   timbre     open presets: brighter / darker (lips and bell; the horn's hand). Mute presets: wah
//!              (harmon: above 0 = open "wow", below 0 = closed "wu"; plunger: below 0 closes it)
//!   shake      flutter tongue: short interruptions of the airflow relax the lips and darken
//!              the bell. The roll quickens with pressure and varies with lip jitter.
//!   life       (a dial) micro-randomness, never a vibrato: every note a little different (a start
//!              pitch offset of a few cents that settles, brightness, accent and tongue noise), and
//!              a tiny broadband pitch, level, brightness and breath-noise flicker, each voice its own
//!   growl      pushed past growl_from the player sings into the instrument (growl.rs: a rough
//!              voice in the air supply, a valve upstream of the lips): sample by sample the lip
//!              pulses follow the mouth pressure in strength, opening (the closure) and a little in
//!              phase, and their nonlinear shape roughens the note. Separate from the flutter tongue
//!              (shake). growl 0: no voice
//!
//! Cost (per voice-sample): lips 38 instructions (59 with the section's second player), bore +
//! steepening 93, body filters 47 (58 with a mute); no divisions. Control rate (4 per block): pulse
//! shape, level, tone coefficients (~4 divisions, 2 square roots); block rate: pitch, loop and
//! filter coefficients (~10 divisions). Memory: the engine (hot), bore delay lines 80 KB (bulk).
//! Silent voices are skipped.
#![no_std]
// (the constants as the model was tuned: 3.14159265 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use awva_component::conformance::{Conformance, RateTolerance};
use awva_component::dsp::{
	BLOCK, DELAY_RATE, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NOTE_AT_REST, NoiseStep, NoteControls, ParamDesc, ParamKind,
	ParamText, SvfCoef, delay_len, input,
	math::{self, fmax, fmin},
	max_hz, r48, step48, svf_from_g, svf_pade, svf_tick,
};
use awva_component::engine::{Engine, EngineInfo, Heroes, PresetInfo};
use core::ffi::CStr;

mod growl;
#[rustfmt::skip]
mod param_text;
#[rustfmt::skip]
mod presets;

/// the voices (arrays sized by it)
pub const MAX_VOICES: usize = 10;
/// control rate divider (6.1 kHz)
const CTRL: usize = 8;
const NCTRL: usize = BLOCK / CTRL;
/// interpolated control values (see process_voice)
const NCV: usize = 10;
const _: () = assert!(BLOCK.is_multiple_of(CTRL), "CTRL must divide BLOCK");
/// each half of the bore loop as made at 48 kHz (period <= ~2040 samples, MIDI >= 19.5); its
/// memory, and the longest half at a rate (bore_max: the same time, within it)
const BLEN48: usize = 1024;
/// The highest rate the bore holds its longest half at: 192 kHz on a PC (every note at every
/// rate: 320 KB for 10 voices, within an embedded host's other RAM, awva_sdk's example profile
/// 512 KB), more than the other engines' delay lines (DELAY_RATE: 96 kHz) as the bore is in the
/// bulk region, not the fast RAM's stream region; a board module's 48 kHz (DELAY_RATE), its memory
/// the board's (80 KB)
const BORE_RATE: i32 = if DELAY_RATE == 48_000 { 48_000 } else { 192_000 };
const BLEN: usize = BLEN48 * (BORE_RATE / 48_000) as usize;
const _: () = assert!(BLEN.is_power_of_two() && BLEN >= delay_len(BLEN48));
/// the longest bore half, less margin, at the rate x48 times 48 kHz: the same time as at 48 kHz,
/// within the memory (delay_max's rule at BORE_RATE)
fn bore_max(margin: usize, x48: f32) -> f32 {
	fmin((BLEN48 - margin) as f32 * x48, (BLEN - margin) as f32)
}
const BMASK: u32 = BLEN as u32 - 1;
const DMAX: f32 = (BLEN - 3) as f32;
/// second steepening stage buffer
const SLEN: usize = 128;
const SMASK: u32 = SLEN as u32 - 1;
/// its nominal delay (latency of the radiated wave, 1.3 ms)
const SD: u32 = 64;
/// steepening: each stage compresses fronts at most (1 + RL) times
const RL: f32 = 3.0;
/// ... and stretches to at most 1/(1 - RU) (never folds back)
const RU: f32 = 0.95;
/// ... and both stages together at most P0 / RLDIV times
const RLDIV: f32 = 20.0;
/// total steepening shift cap (fraction of the period)
const KCAP: f32 = 0.3;

/// the factory presets (presets/brass: presets.rs)
const NUM_PRESETS: usize = presets::COUNT;
/// the preset after init()
const DEFAULT_PRESET: usize = 0;

/// The bore delay lines, 32 KB a voice (8 KB in a board module): the bulk region the host gives the
/// engine
#[repr(C)]
pub struct BulkMemory {
	bore: [[[f32; BLEN]; 2]; MAX_VOICES],
}

// --- the sound design parameters, in their table's order. lb = brightness level: the breath
// level (0..~1.3) plus the strike accent.
// level
/// output level
const GAIN: usize = 0;
/// breath level from pressure: pres * (pc_a + pc_b * pres)
const PC_A: usize = 1;
const PC_B: usize = 2;
/// pressure smoothing (critically damped 2-pole)
const LV_HZ: usize = 3;
/// release time constant (s): rel + rel_ped * pedal^2
const REL: usize = 4;
const REL_PED: usize = 5;
// lips
/// lip closure c at lb = 0 and lb = 1 (-2 = sinusoidal .. 0.8 = narrow pulse)
const LIP_SOFT: usize = 6;
const LIP_LOUD: usize = 7;
/// closure added by timbre above 0 (subtle lip brightness)
const LIP_TILT: usize = 8;
/// pitch jitter (cents, ~35 Hz band)
const JITTER: usize = 9;
/// breath turbulence, modulated by the lip opening
const BREATH: usize = 10;
// bore
/// wave steepening: time shift (samples) at full level
const BRASS: usize = 11;
/// bore resonance decay time (s): bloom and tail
const BORE_T: usize = 12;
/// bell reflection cutoff (resonances above it fade)
const BELL_HZ: usize = 13;
// body
/// radiation high-pass corner
const RAD_HZ: usize = 14;
/// mouthpiece cup formant: frequency, Q, peak boost (linear, +1)
const CUP_HZ: usize = 15;
const CUP_Q: usize = 16;
const CUP_G: usize = 17;
/// bell/tone low-pass at full level
const TONE_HZ: usize = 18;
const TONE_Q: usize = 19;
/// the tone low-pass closes by this many octaves from lb = 1 to lb = 0
const TONE_DYN: usize = 20;
/// timbre: tone low-pass octaves per unit (below 0 = darker / closed)
const TILT_TONE: usize = 21;
// mute
/// mute depth 0..1
const MUTE: usize = 22;
/// mute resonance
const MUTE_HZ: usize = 23;
const MUTE_Q: usize = 24;
/// output mix: high-pass (straight) / band-pass (harmon) / low-pass
const MUTE_HP: usize = 25;
const MUTE_BP: usize = 26;
const MUTE_LP: usize = 27;
/// timbre: mute resonance octaves per unit (above 0 = open)
const WAH: usize = 28;
// attack / tonguing
/// strike sensitivity
const TONGUE: usize = 29;
/// accent: level overshoot
const ACC_AMP: usize = 30;
/// accent decay (s)
const ACC_T: usize = 31;
/// accent: added brightness (lip closure, tone)
const ACC_BRIGHT: usize = 32;
/// pitch scoop from below at a strike (semitones at full strike)
const SCOOP: usize = 33;
/// attack buzz: random pitch flutter during the accent (semitones)
const BLAT: usize = 34;
/// tongue noise burst
const T_NOISE: usize = 35;
/// accent on a legato note change
const SLUR: usize = 36;
// modulation
/// automatic (delayed) lip vibrato, semitones
const VIB: usize = 37;
const VIB_HZ: usize = 38;
/// shake -> flutter tongue
const FLUTTER: usize = 39;
const FLUT_HZ: usize = 40;
/// micro-randomness (0 = none)
const LIFE: usize = 41;
// growl (growl.rs)
const GROWL: usize = 42;
const GROWL_FROM: usize = 43;
const GROWL_INTERVAL: usize = 44;
const GROWL_DETUNE: usize = 45;
const GROWL_ROUGH: usize = 46;
const GROWL_WANDER: usize = 47;
const GROWL_ATTACK: usize = 48;
// section
/// second player (detuned copy of the lips), 0 = solo
const PAIR: usize = 49;
/// its detune (cents)
const DETUNE: usize = 50;
const NPARAMS: usize = 51;

const fn d(name: &'static CStr, group: &'static CStr, min: f32, max: f32, text: ParamText) -> ParamDesc {
	ParamDesc { name, group, min, max, kind: ParamKind::Continuous, def: 0.0, text }
}
/// Live parameters: every sound design value, with ranges that are safe at both ends. Writes go to
/// p; the DSP follows through the smoothed copy ps, so edits never step or click.
const DESCS: [ParamDesc; NPARAMS] = [
	// level
	d(c"gain", c"level", 0.1, 6.0, param_text::GAIN),
	d(c"pres_lin", c"level", 0.0, 1.0, param_text::PRES_LIN), // level = pres*(pres_lin + pres_sq*pres)
	d(c"pres_sq", c"level", 0.0, 1.5, param_text::PRES_SQ),
	d(c"pres_hz", c"level", 2.0, 200.0, param_text::PRES_HZ), // breath response speed
	d(c"release", c"level", 0.005, 1.0, param_text::RELEASE), // lip stop time constant (s)
	d(c"rel_pedal", c"level", 0.0, 3.0, param_text::REL_PEDAL), // + rel_pedal * pedal^2
	// lips
	d(c"lip_soft", c"lips", -2.0, 0.8, param_text::LIP_SOFT), // lip closure when soft (-2 = pure)
	d(c"lip_loud", c"lips", -2.0, 0.85, param_text::LIP_LOUD), // lip closure when loud (0.85 = buzzy)
	d(c"lip_tilt", c"lips", -0.5, 0.5, param_text::LIP_TILT), // timbre above 0 brightens the lips
	d(c"jitter", c"lips", 0.0, 20.0, param_text::JITTER),     // cents
	d(c"breath", c"lips", 0.0, 0.8, param_text::BREATH),      // breath turbulence
	// bore
	d(c"brassiness", c"bore", 0.0, 60.0, param_text::BRASSINESS), // wave steepening (samples at ff)
	d(c"bore_decay", c"bore", 0.005, 0.2, param_text::BORE_DECAY), // resonance decay (s): bloom, tail
	d(c"bell_hz", c"bore", 150.0, 4000.0, param_text::BELL_HZ),   // bell reflection cutoff
	// body
	d(c"rad_hz", c"body", 20.0, 2000.0, param_text::RAD_HZ),  // radiation high-pass
	d(c"cup_hz", c"body", 150.0, 3000.0, param_text::CUP_HZ), // mouthpiece formant
	d(c"cup_q", c"body", 0.5, 5.0, param_text::CUP_Q),
	d(c"cup_gain", c"body", 0.0, 4.0, param_text::CUP_GAIN),
	d(c"tone_hz", c"body", 500.0, 12000.0, param_text::TONE_HZ), // bell low-pass at ff
	d(c"tone_q", c"body", 0.5, 2.0, param_text::TONE_Q),
	d(c"tone_dyn", c"body", 0.0, 4.0, param_text::TONE_DYN), // octaves darker when soft
	d(c"tilt_tone", c"body", -2.0, 2.0, param_text::TILT_TONE), // timbre: octaves (below 0 = darker/closed)
	// mute
	d(c"mute", c"mute", 0.0, 1.0, param_text::MUTE), // depth
	d(c"mute_hz", c"mute", 300.0, 5000.0, param_text::MUTE_HZ),
	d(c"mute_q", c"mute", 0.5, 10.0, param_text::MUTE_Q),
	d(c"mute_hp", c"mute", 0.0, 3.0, param_text::MUTE_HP), // straight-mute character
	d(c"mute_bp", c"mute", 0.0, 4.0, param_text::MUTE_BP), // harmon character
	d(c"mute_lp", c"mute", 0.0, 2.0, param_text::MUTE_LP),
	d(c"wah", c"mute", -2.0, 2.0, param_text::WAH), // timbre: mute resonance octaves
	// attack
	d(c"tongue", c"attack", 0.0, 2.0, param_text::TONGUE),       // strike sensitivity
	d(c"acc_level", c"attack", 0.0, 1.5, param_text::ACC_LEVEL), // accent overshoot
	d(c"acc_decay", c"attack", 0.01, 0.3, param_text::ACC_DECAY),
	d(c"acc_bright", c"attack", 0.0, 1.5, param_text::ACC_BRIGHT),
	d(c"scoop", c"attack", 0.0, 1.5, param_text::SCOOP),     // semitones from below
	d(c"blat", c"attack", 0.0, 1.5, param_text::BLAT),       // attack buzz (semitones)
	d(c"t_noise", c"attack", 0.0, 1.0, param_text::T_NOISE), // tongue "t" noise
	d(c"slur", c"attack", 0.0, 1.0, param_text::SLUR),       // articulation on legato changes
	// modulation
	d(c"vibrato", c"mod", 0.0, 1.0, param_text::VIBRATO), // delayed lip vibrato (semitones)
	d(c"vib_hz", c"mod", 2.0, 9.0, param_text::VIB_HZ),
	d(c"flutter", c"mod", 0.0, 1.0, param_text::FLUTTER), // shake -> flutter tongue
	d(c"flut_hz", c"mod", 8.0, 40.0, param_text::FLUT_HZ),
	d(c"life", c"mod", 0.0, 1.0, param_text::LIFE), // micro-randomness
	// growl
	d(c"growl", c"growl", 0.0, 1.0, param_text::GROWL),           // depth (0 = off)
	d(c"growl_from", c"growl", 0.0, 1.5, param_text::GROWL_FROM), // pressure where it sets in
	ParamDesc { kind: ParamKind::Steps, ..d(c"growl_interval", c"growl", 0.0, 2.0, param_text::GROWL_INTERVAL) },
	d(c"growl_detune", c"growl", 6.0, 50.0, param_text::GROWL_DETUNE),
	d(c"growl_rough", c"growl", 0.0, 1.0, param_text::GROWL_ROUGH),
	d(c"growl_wander", c"growl", 0.0, 6.0, param_text::GROWL_WANDER),
	d(c"growl_attack", c"growl", 0.0, 3.0, param_text::GROWL_ATTACK),
	// section
	d(c"pair", c"section", 0.0, 1.0, param_text::PAIR),      // second player level
	d(c"detune", c"section", 0.0, 30.0, param_text::DETUNE), // cents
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
	(c"harmon", heroes([c"mute", c"mute_bp", c"mute_hz", c"wah", c"brassiness", c"tone_hz", c"vibrato", c"release"])),
	(c"plunger", heroes([c"mute", c"mute_lp", c"mute_hz", c"wah", c"brassiness", c"tone_hz", c"vibrato", c"release"])),
	(c"section", heroes([c"pair", c"detune", c"brassiness", c"lip_loud", c"tone_hz", c"breath", c"vibrato", c"release"])),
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
	/// lip phases (32 bit fixed point, wrap = one period)
	ph: u32,
	ph2: u32,
	/// phase increments at the end of the previous block
	inc: u32,
	inc2: u32,
	/// pressure smoother (control rate SVF)
	lv1: f32,
	lv2: f32,
	/// breath level after the release logic
	amp: f32,
	/// accent, tongue noise and scoop envelopes
	acc: f32,
	tn: f32,
	sc: f32,
	/// timbre smoother (block rate SVF)
	ty1: f32,
	ty2: f32,
	/// stage 1 steepened read delay
	d1: f32,
	/// bell reflection lowpass state
	lps: f32,
	/// radiation high-pass state
	rs: f32,
	/// cup, tone and mute filter states
	c1: f32,
	c2: f32,
	t1: f32,
	t2: f32,
	m1: f32,
	m2: f32,
	/// last control point of the previous block
	ctrl_prev: [f32; NCV],
	/// jitter (both players), blat noise, slow pitch wander (block rate)
	jn: f32,
	jn2: f32,
	bn: f32,
	dr: f32,
	/// block-rate and audio-rate noise generators
	rng: u32,
	nrng: u32,
	vib_ph: f32,
	vib_env: f32,
	flut_ph: f32,
	// life: per note (start pitch offset, decaying; brightness; accent, accent decay, tongue noise
	// factors) and flicker noises (pitch fast / slow, level, brightness, breath noise)
	lpo: f32,
	lbo: f32,
	lac: f32,
	lat: f32,
	ltn: f32,
	lnf: f32,
	lns: f32,
	llv: f32,
	lbr: f32,
	lnz: f32,
	lrng: u32,
	/// the growl's voice
	gv: growl::Voice,
	/// the host's count of the notes started on the voice (NoteControls::starts) at the last block
	starts: u32,
	/// release speed latch
	vneg: f32,
	/// remaining tongue impulse while a new breath builds
	strike: f32,
	held: bool,
	/// delay line write index
	w: u32,
	/// second steepening stage: read delay
	ds: f32,
	/// second stage write index
	ws: u32,
	/// bell lowpass state of the transmitted (steepened) wave
	lpt: f32,
	/// second stage: the steepened wave
	sb: [f32; SLEN],
	active: i32,
}

const VOICE_ZERO: VoiceState = VoiceState {
	ph: 0,
	ph2: 0,
	inc: 0,
	inc2: 0,
	lv1: 0.0,
	lv2: 0.0,
	amp: 0.0,
	acc: 0.0,
	tn: 0.0,
	sc: 0.0,
	ty1: 0.0,
	ty2: 0.0,
	d1: 0.0,
	lps: 0.0,
	rs: 0.0,
	c1: 0.0,
	c2: 0.0,
	t1: 0.0,
	t2: 0.0,
	m1: 0.0,
	m2: 0.0,
	ctrl_prev: [0.0; NCV],
	jn: 0.0,
	jn2: 0.0,
	bn: 0.0,
	dr: 0.0,
	rng: 0,
	nrng: 0,
	vib_ph: 0.0,
	vib_env: 0.0,
	flut_ph: 0.0,
	lpo: 0.0,
	lbo: 0.0,
	lac: 0.0,
	lat: 0.0,
	ltn: 0.0,
	lnf: 0.0,
	lns: 0.0,
	llv: 0.0,
	lbr: 0.0,
	lnz: 0.0,
	lrng: 0,
	gv: growl::VOICE_ZERO,
	starts: 0,
	vneg: 0.0,
	strike: 0.0,
	held: false,
	w: 0,
	ds: 0.0,
	ws: 0,
	lpt: 0.0,
	sb: [0.0; SLEN],
	active: 0,
};

/// The engine (the hot region holds it)
#[repr(C)]
pub struct Brass {
	g: InstrumentControls,
	vc: [NoteControls; MAX_VOICES],
	nvoices: usize,
	preset: i32,
	/// the host's (init)
	bulk: *mut BulkMemory,
	/// parameters as set (presets, live edits)
	p: [f32; NPARAMS],
	/// smoothed copy used by the DSP (de-zippers live edits)
	ps: [f32; NPARAMS],
	sr: f32,
	/// sr / 48000
	x48: f32,
	pi_sr: f32,
	ph_scale: f32,
	ctrl_dt: f32,
	block_dt: f32,
	st: Steps,
	lv_c: SvfCoef,
	ty_c: SvfCoef,
	/// global shake envelope
	shake_pk: f32,
	shake: f32,
	/// master DC blocker
	dc: f32,
	dc_c: f32,
	vs: [VoiceState; MAX_VOICES],
	src: [f32; BLOCK],
	/// the voice being processed: the growl's multiplier on its breath, when growl_on
	hum: [f32; BLOCK],
	vout: [f32; BLOCK],
	mix: [f32; BLOCK],
	ctrl: [[f32; NCV]; NCTRL],
}

// ---------------------------------------------------------------------------------------------
// helpers (no libm)

/// 2^p for any p: math::fastpow2 with its floor taken as (p + 64) as i32 - 64, which differs from
/// fastpow2's in the last ulps where p + 64 rounds up to a whole number. The bore's oscillation
/// carries that difference into every later sample (with fastpow2 the level gate measured one
/// render's true peak 0.19 dB up), so the brass keeps this one: its output stays bit for bit.
#[inline(always)]
fn exp2s(p: f32) -> f32 {
	let p = fmin(fmax(p, -60.0), 60.0);
	let wi = (p + 64.0) as i32 - 64; // floor
	let z = p - wi as f32;
	f32::from_bits(((1 << 23) as f32 * (p + 121.2740575 + 27.7280233 / (4.84252568 - z) - 1.49012907 * z)) as u32)
}

#[inline(always)]
fn note_freq(note: f32) -> f32 {
	8.1757989 * exp2s(note * (1.0 / 12.0))
}

/// atan(x) for x >= 0 (max error ~1e-5)
#[inline(always)]
fn atanp(x: f32) -> f32 {
	let inv = x > 1.0;
	let t = if inv { 1.0 / x } else { x };
	let t2 = t * t;
	let a = t * (0.9998660 + t2 * (-0.3302995 + t2 * (0.1801410 + t2 * (-0.0851330 + t2 * 0.0208351))));
	if inv { 1.5707963 - a } else { a }
}

/// The square root (the board's vsqrt). The crate's tests see every argument (tests::sqrt_check).
#[inline(always)]
pub(crate) fn fsqrt(x: f32) -> f32 {
	#[cfg(test)]
	tests::sqrt_check(x);
	math::sqrt(x)
}

/// parabolic sine of a phase in [0, 1) (LFOs)
#[inline(always)]
fn psin(ph: f32) -> f32 {
	let q = ph - 0.5;
	-8.0 * q * (1.0 - 2.0 * q.abs())
}

/// soft clipper: x - 4/27 x^3 on |x| <= 1.5, +-1 beyond
#[inline(always)]
fn sat(x: f32) -> f32 {
	let x = fmin(fmax(x, -1.5), 1.5);
	x * (1.0 - 0.148148148 * x * x)
}

/// lip pulse u = max(cos - c, 0)^2 / (1 - c)^2: (1/(1-c)^2, the mean of u, the amplitude of its
/// fundamental) (all exact)
fn pulse_norm(c: f32) -> (f32, f32, f32) {
	let omc = 1.0 - c;
	let inv = 1.0 / (omc * omc);
	let (m, f);
	if c <= -0.999 {
		m = 0.5 + c * c; // never closes: mean of (cos - c)^2
		f = -2.0 * c;
	} else {
		// open for |theta| < alpha = acos(c), s = sin(alpha):
		//   mean = (alpha (1/2 + c^2) - 3/2 c s) / pi,  fundamental = 2/pi (s - s^3/3 - c alpha)
		let sn = fsqrt(fmax(1.0 - c * c, 0.0));
		let alpha = 2.0 * atanp(fsqrt(omc / (1.0 + c)));
		m = (alpha * (0.5 + c * c) - 1.5 * c * sn) * 0.318309886;
		f = (sn - sn * sn * sn * (1.0 / 3.0) - c * alpha) * 0.636619772;
	}
	(inv, m * inv, fmax(f * inv, 0.05))
}

fn reset_voice(s: &mut VoiceState, bore: &mut [[f32; BLEN]; 2]) {
	s.lv1 = 0.0;
	s.lv2 = 0.0;
	s.amp = 0.0;
	s.acc = 0.0;
	s.tn = 0.0;
	s.sc = 0.0;
	s.ty1 = 0.0;
	s.ty2 = 0.0;
	s.d1 = 0.0;
	s.lps = 0.0;
	s.rs = 0.0;
	s.c1 = 0.0;
	s.c2 = 0.0;
	s.t1 = 0.0;
	s.t2 = 0.0;
	s.m1 = 0.0;
	s.m2 = 0.0;
	s.ctrl_prev = [0.0; NCV];
	s.jn = 0.0;
	s.jn2 = 0.0;
	s.bn = 0.0;
	s.dr = 0.0;
	s.vneg = 0.0;
	s.strike = 0.0;
	s.held = false;
	s.vib_env = 0.0;
	s.lpo = 0.0;
	s.lbo = 0.0;
	s.lnf = 0.0;
	s.lns = 0.0;
	s.llv = 0.0;
	s.lbr = 0.0;
	s.lnz = 0.0;
	s.lac = 1.0;
	s.lat = 1.0;
	s.ltn = 1.0;
	s.inc = 0;
	s.inc2 = 0;
	s.w = 0;
	s.ds = SD as f32;
	s.ws = 0;
	s.lpt = 0.0;
	s.sb = [0.0; SLEN];
	for h in bore.iter_mut() {
		h.fill(0.0);
	}
}

#[inline(always)]
fn block_noise(r: &mut u32) -> f32 {
	*r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
	*r as i32 as f32 * 4.656613e-10 // uniform -1..1
}

/// the smoothers' steps given at 48 kHz, per block, at this rate (step48)
#[derive(Clone, Copy)]
struct Steps {
	/// the parameters' glide (~13 ms)
	glide: f32,
	/// the shake envelope
	shake: f32,
	/// the lips' noises: jitter (~35 Hz), blat buzz (wide band), drift (~0.7 Hz, spread ~1)
	jitter: NoiseStep,
	blat: NoiseStep,
	drift: NoiseStep,
}

impl Steps {
	fn at(r48: f32) -> Steps {
		Steps {
			glide: step48(0.05, r48),
			shake: step48(0.03, r48),
			jitter: NoiseStep::at(0.15, 6.0, r48),
			blat: NoiseStep::at(0.6, 1.7, r48),
			drift: NoiseStep::at(0.003, 45.0, r48),
		}
	}
}

/// what a voice's block reads of the engine
struct Ctx<'a> {
	p: &'a [f32; NPARAMS],
	ty_c: SvfCoef,
	lv_c: SvfCoef,
	sr: f32,
	/// sr / 48000
	x48: f32,
	pi_sr: f32,
	ph_scale: f32,
	ctrl_dt: f32,
	block_dt: f32,
	st: Steps,
	shake: f32,
	sustain: f32,
}

/// the engine's block buffers a voice writes
struct Bufs<'a> {
	src: &'a mut [f32; BLOCK],
	hum: &'a mut [f32; BLOCK],
	vout: &'a mut [f32; BLOCK],
	mix: &'a mut [f32; BLOCK],
	ctrl: &'a mut [[f32; NCV]; NCTRL],
}

/// bore loop, both steepening stages and the bell: the radiated wave -> out. The two linear reads
/// use the block's delays (they move by < 0.05 samples per block under vibrato).
#[allow(clippy::too_many_arguments)]
fn audio_bore(
	s: &mut VoiceState,
	bore: &mut [[f32; BLEN]; 2],
	src: &[f32; BLOCK],
	out: &mut [f32; BLOCK],
	d1n: f32,
	d2: f32,
	ks: f32,
	ks2: f32,
	rl: f32,
	g: f32,
	gb: f32,
) {
	let i2 = d2 as i32 as u32;
	let inn = d1n as i32 as u32;
	// The bore reads: (w - i2, w - i2 - 1), (w - in, w - in - 1) and the steepened (w - i1, w - i1 - 1)
	// & BMASK, w rising by one per sample. d1 moves by at most RU (up) or rl (down) per sample, so
	// over the block i1 stays within [d1 - 32 rl - 1, d1 + 32 RU + 1] of its start. When none of the
	// reads wraps around the buffer's end in this block (most blocks), the loop addresses the same
	// slots as plain indices from per-block offsets (identical results).
	let w = s.w as i32; // (w is kept masked)
	let d1 = s.d1;
	let d1ok = (0.0..=DMAX).contains(&d1); // (false for NaN)
	let i1lo = w - (if d1ok { d1 as i32 } else { 0 }) - 4;
	let span1 = 4 + 33 + (32.0 * fmin(rl, RL)) as i32 + 2;
	let y2 = (s.w.wrapping_sub(i2).wrapping_sub(1) & BMASK) as i32;
	let ya = (s.w.wrapping_sub(inn).wrapping_sub(1) & BMASK) as i32;
	let y1 = (i1lo as u32 & BMASK) as i32;
	let blen = BLEN as i32;
	let fast = d1ok && w + BLOCK as i32 <= blen && y2 + (BLOCK as i32) < blen && ya + (BLOCK as i32) < blen && y1 + span1 < blen;
	// fast: slot = w + offset (o2, oa: the fixed reads; o1 - i1: the steepened read)
	let offsets = (y2 + 1 - w, ya + 1 - w, y1 - i1lo);
	if fast {
		bore_loop::<true>(s, bore, src, out, d1n, d2, ks, ks2, rl, g, gb, offsets);
	} else {
		bore_loop::<false>(s, bore, src, out, d1n, d2, ks, ks2, rl, g, gb, offsets);
	}
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn bore_loop<const FAST: bool>(
	s: &mut VoiceState,
	bore: &mut [[f32; BLEN]; 2],
	src: &[f32; BLOCK],
	out: &mut [f32; BLOCK],
	d1n: f32,
	d2: f32,
	ks: f32,
	ks2: f32,
	rl: f32,
	g: f32,
	gb: f32,
	(o2, oa, o1): (i32, i32, i32),
) {
	let (mut d1, mut lps, mut lpt, mut ds) = (s.d1, s.lps, s.lpt, s.ds);
	let (mut w, mut ws) = (s.w, s.ws);
	let i2 = d2 as i32 as u32;
	let inn = d1n as i32 as u32;
	let f2 = d2 - i2 as i32 as f32;
	let fnn = d1n - inn as i32 as f32;
	let sb = &mut s.sb;
	let [b1, b2] = bore;
	let m = |x: u32| (x & BMASK) as usize;
	let ms = |x: u32| (x & SMASK) as usize;
	// a bore read: slot (FAST) or the masked index
	macro_rules! rd {
		($b:expr, $slot:expr, $masked:expr) => {
			if FAST {
				// (the same slot as the masked index: the tests' builds check it)
				debug_assert_eq!($slot as u32, $masked & BMASK);
				// SAFETY: audio_bore checked that every slot of this block is in the buffer
				unsafe { *$b.get_unchecked($slot as usize) }
			} else {
				$b[m($masked)]
			}
		};
	}
	// a bore write at w
	macro_rules! wr {
		($b:expr, $w:expr, $x:expr) => {
			if FAST {
				debug_assert!(($w as usize) < BLEN);
				// SAFETY: audio_bore checked that w stays below BLEN within this block
				unsafe { *$b.get_unchecked_mut($w as usize) = $x }
			} else {
				$b[m($w)] = $x
			}
		};
	}
	for (o, &sn) in out.iter_mut().zip(src) {
		let wi = w as i32;
		// return wave (bell -> mouthpiece), read at d2 >= 1, plus the lips -> outgoing wave
		let r0 = rd!(b2, wi + o2, w.wrapping_sub(i2));
		let r1 = rd!(b2, wi + o2 - 1, w.wrapping_sub(i2).wrapping_sub(1));
		let x1 = sn + r0 + f2 * (r1 - r0);
		wr!(b1, w, x1);
		// the outgoing wave arriving at the bell: the linear wave closes the loop ...
		let a0 = rd!(b1, wi + oa, w.wrapping_sub(inn));
		let a1 = rd!(b1, wi + oa - 1, w.wrapping_sub(inn).wrapping_sub(1));
		let bl = a0 + fnn * (a1 - a0);
		let v = (bl - lps) * gb; // bell: low frequencies reflect (one-pole TPT lowpass x g)
		let lp = v + lps;
		lps = lp + v;
		wr!(b2, w, g * lp);
		// ... and the steepened wave radiates: higher pressure arrives earlier. Stage 1 reads the
		// bore line at d1 = d1n - ks * (pressure at the nominal position); the read speed stays
		// within 1 - RU .. 1 + rl samples per sample (fronts never fold back, never shorter than
		// ~5 samples)
		let mut dn = d1n - ks * bl;
		dn = fmin(fmax(dn, d1 - rl), d1 + RU);
		d1 = fmin(fmax(dn, 0.0), DMAX);
		let i1 = d1 as i32;
		let f1 = d1 - i1 as f32;
		let bb0 = rd!(b1, wi - i1 + o1, w.wrapping_sub(i1 as u32));
		let bb1 = rd!(b1, wi - i1 + o1 - 1, w.wrapping_sub(i1 as u32).wrapping_sub(1));
		let b = bb0 + f1 * (bb1 - bb0);
		// (the fast path's w stays below BLEN within the block)
		w = if FAST { w + 1 } else { (w + 1) & BMASK };
		// stage 2: the same on stage 1's output (in series they sharpen a front far more than one stage)
		sb[ms(ws)] = b;
		let ynom = sb[ms(ws.wrapping_sub(SD))];
		let mut dsn = SD as f32 - ks2 * ynom;
		dsn = fmin(fmax(dsn, ds - rl), ds + RU);
		ds = fmin(fmax(dsn, 1.0), (SLEN - 3) as f32);
		let is = ds as i32;
		let fs = ds - is as f32;
		let y0 = sb[ms(ws.wrapping_sub(is as u32))];
		let y1 = sb[ms(ws.wrapping_sub(is as u32).wrapping_sub(1))];
		let yst = y0 + fs * (y1 - y0);
		ws = (ws + 1) & SMASK;
		// the bell transmits what it doesn't reflect: (1 - g LP) of the steepened wave. (The loop
		// reflects the linear wave, so it stays linear and can't turn chaotic.)
		let vt = (yst - lpt) * gb;
		let lt = vt + lpt;
		lpt = lt + vt;
		*o = yst - g * lt;
	}
	s.d1 = d1;
	s.lps = lps;
	s.lpt = lpt;
	s.ds = ds;
	s.w = w & BMASK;
	s.ws = ws;
}

/// radiation high-pass, cup formant, tone low-pass, mute, gain: out in place
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn audio_body<const MUTE: bool>(
	s: &mut VoiceState,
	ctrl: &[[f32; NCV]; NCTRL],
	out: &mut [f32; BLOCK],
	gr: f32,
	cupc: &SvfCoef,
	cup_g: f32,
	mc: &SvfCoef,
	mdep: f32,
	wh: f32,
	wb: f32,
	wl: f32,
	gain: f32,
) {
	let (mut rs, mut c1, mut c2, mut t1, mut t2, mut m1, mut m2) = (s.rs, s.c1, s.c2, s.t1, s.t2, s.m1, s.m2);
	let (mut ta, mut tga, mut tg2a) = (s.ctrl_prev[7], s.ctrl_prev[8], s.ctrl_prev[9]);
	for (cur, ob) in ctrl.iter().zip(out.as_chunks_mut::<CTRL>().0) {
		let r = 1.0 / CTRL as f32;
		let (dta, dtga, dtg2a) = ((cur[7] - ta) * r, (cur[8] - tga) * r, (cur[9] - tg2a) * r);
		for o in ob.iter_mut() {
			ta += dta;
			tga += dtga;
			tg2a += dtg2a;
			let x = *o;
			// radiation high-pass (one-pole TPT)
			let vr = (x - rs) * gr;
			let lr = vr + rs;
			rs = lr + vr;
			let hp = x - lr;
			// mouthpiece cup formant: peaking band-pass
			let (bp, _) = svf_tick(hp, &mut c1, &mut c2, cupc);
			let y = hp + cup_g * bp;
			// tone / bell low-pass (level dependent, interpolated coefficients)
			let tc = SvfCoef { a: ta, ga: tga, g2a: tg2a, k: 0.0 };
			let (_, ty) = svf_tick(y, &mut t1, &mut t2, &tc);
			let mut o2 = ty;
			if MUTE {
				let (mb, ml) = svf_tick(ty, &mut m1, &mut m2, mc);
				let mh = ty - mc.k * mb - ml;
				o2 = ty + mdep * (wh * mh + wb * mb + wl * ml - ty);
			}
			*o = o2 * gain;
		}
		// exact control point (no drift)
		ta = cur[7];
		tga = cur[8];
		tg2a = cur[9];
	}
	s.rs = rs;
	s.c1 = c1;
	s.c2 = c2;
	s.t1 = t1;
	s.t2 = t2;
	s.m1 = m1;
	s.m2 = m2;
	s.ctrl_prev[7] = ta;
	s.ctrl_prev[8] = tga;
	s.ctrl_prev[9] = tg2a;
}

/// the lips' cosine shape from a phase: cos(2 pi phase) = sin(2 pi (phase + 1/4)), parabolic, refined
#[inline(always)]
fn lip_cos(ph: u32) -> f32 {
	const M32: f32 = 2.3283064e-10; // 2^-32
	let q = ph.wrapping_add(0x4000_0000) as i32 as f32 * M32;
	let ps = 8.0 * q * (1.0 - 2.0 * q.abs());
	ps * (0.775 + 0.225 * ps.abs())
}

fn process_voice(s: &mut VoiceState, cc: &NoteControls, e: &Ctx, b: &mut Bufs, bore: &mut [[f32; BLEN]; 2]) {
	let pp = e.p;
	let pres = fmin(fmax(cc.pressure, 0.0), 1.5);
	// (a released note's rate is never positive: NoteControls; negative values set the release speed)
	let pressure_rate = fmin(fmax(cc.pressure_rate, -1.0), 1.0);
	let held = pres > 0.0;
	let connected = held && s.held;
	s.held = held;
	let vp1 = fmax(pressure_rate - 0.02, 0.0);
	let mut vplev = fmin(pp[TONGUE] * vp1 / (0.4 + vp1), 1.0);
	// A controller can strike hard with almost no breath, then swell. Below a
	// quarter pressure the air available for the tongue burst falls with it.
	let air_gate = fmin(4.0 * pres, 1.0);
	vplev *= air_gate;
	let note = fmin(fmax(cc.pitch, 0.0), 132.0);
	let mut start = false;
	if s.active == 0 {
		if !held && vplev <= 0.0 {
			s.starts = cc.starts; // (a silent voice follows the count: it wakes as a new note)
			return;
		}
		s.active = 1;
		start = true;
	}

	// ---- block rate -------------------------------------------------------------------------
	// a new note: the voice starts, or the host's count of the notes started on it moved
	// (NoteControls::starts), also at the same pitch or while it still sounds; a pitch that jumps
	// without it is the same note slid or bent
	let new_note = start || cc.starts != s.starts;
	s.starts = cc.starts;
	if new_note && !start && connected {
		s.acc = fmax(s.acc, pp[SLUR]); // legato change: a small articulation
	}
	if new_note {
		s.vib_env = 0.0;
		s.vneg = 0.0;
	}
	// life (micro-randomness): every note draws its own small offsets; the flicker noises are
	// one-pole filtered uniform noise of unit spread (~10 ms and ~300 ms pitch, ~120 ms level, ~80 ms
	// brightness, ~50 ms breath noise). Off (life 0): the voice as without it.
	let life = fmin(fmax(pp[LIFE], 0.0), 1.0);
	let life_on = life > 0.0;
	// The original saturating response crowded soft and hard attacks
	// together. Give the player room to articulate at constant breath.
	vplev *= 1.0 + life * (1.74 * vp1 - 0.84);
	let (mut l_cents, mut l_oct, mut l_lv, mut l_nz) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
	if life_on {
		if new_note {
			s.lpo = 3.0 * block_noise(&mut s.lrng); // cents
			s.lbo = 0.2 * block_noise(&mut s.lrng); // octaves
			s.lac = 1.0 + 0.2 * block_noise(&mut s.lrng);
			s.lat = 1.0 + 0.25 * block_noise(&mut s.lrng);
			s.ltn = 1.0 + 0.4 * block_noise(&mut s.lrng);
		}
		s.lpo *= 1.0 - e.block_dt * 10.0; // settles in ~0.1 s
		let dt = e.block_dt;
		let flick = |x: &mut f32, tau: f32, r: &mut u32| {
			let a = fmin(dt / tau, 1.0);
			*x += a * (1.732 * fsqrt(2.0 / a) * block_noise(r) - *x);
			*x = fmin(fmax(*x, -3.0), 3.0);
		};
		flick(&mut s.lnf, 0.01, &mut s.lrng);
		flick(&mut s.lns, 0.3, &mut s.lrng);
		flick(&mut s.llv, 0.12, &mut s.lrng);
		flick(&mut s.lbr, 0.08, &mut s.lrng);
		flick(&mut s.lnz, 0.05, &mut s.lrng);
		l_cents = life * (s.lpo + 1.6 * s.lnf + 1.2 * s.lns);
		l_oct = life * (s.lbo + 0.12 * s.lbr);
		l_lv = 1.0 + 0.05 * life * s.llv;
		l_nz = fmax(1.0 + 0.21 * life * s.lnz, 0.0);
		vplev = fmin(vplev * (1.0 + life * (s.lac - 1.0)), 1.0);
	}
	let by = fmin(fmax(cc.timbre, -1.0), 1.0);
	if start {
		s.ty1 = 0.0;
		s.ty2 = by;
	}
	let (_, y) = svf_tick(by, &mut s.ty1, &mut s.ty2, &e.ty_c);
	let y = fmin(fmax(y, -1.0), 1.0);

	// lip life: jitter (~35 Hz noise) and blat buzz (wide band, only during the accent)
	e.st.jitter.tick(&mut s.jn, block_noise(&mut s.rng));
	e.st.blat.tick(&mut s.bn, block_noise(&mut s.rng));
	s.jn = fmin(fmax(s.jn, -4.0), 4.0);
	e.st.drift.tick(&mut s.dr, block_noise(&mut s.rng));
	s.dr = fmin(fmax(s.dr, -4.0), 4.0);
	s.bn = fmin(fmax(s.bn, -3.0), 3.0);
	// delayed automatic vibrato
	s.vib_ph += pp[VIB_HZ] * e.block_dt;
	if s.vib_ph >= 1.0 {
		s.vib_ph -= s.vib_ph as i32 as f32;
	}
	if held {
		s.vib_env = fmin(s.vib_env + e.block_dt * 1.6, 1.0);
	}
	let vib = fmin(fmax(pp[VIB], 0.0), 2.0) * fmax(s.vib_env - 0.3, 0.0) * 1.43 * psin(s.vib_ph);
	// growl: the voice in the air supply, a multiplier on the breath per sample (growl.rs)
	let growl_on = {
		let gp = growl::Params {
			growl: pp[GROWL],
			from: pp[GROWL_FROM],
			interval: pp[GROWL_INTERVAL],
			detune: pp[GROWL_DETUNE],
			rough: pp[GROWL_ROUGH],
			wander: pp[GROWL_WANDER],
			attack: pp[GROWL_ATTACK],
		};
		growl::block(&mut s.gv, &gp, pres, held, new_note, vplev, 0.0, note_freq(note), e.sr, 1.0, &mut b.hum[..])
	};

	// pitches: the bore follows the note; the lips add scoop, jitter and buzz on top
	let mut nloop = note + vib + 0.005 * pp[JITTER] * s.dr; // slow wander: the bore follows
	if life_on {
		nloop += 0.01 * l_cents;
	}
	let acc0 = s.acc;
	let pair_on = pp[PAIR] > 0.001;
	// section: the two players sit symmetrically around the note, each with its own jitter
	let half_det = if pair_on { 0.005 * fmin(fmax(pp[DETUNE], 0.0), 50.0) * fmin(pp[PAIR], 1.0) } else { 0.0 };
	// The lip settles into the slot as it seals. Blow through the note
	// and the pitch steadies, ease off the pressure and it falls away.
	let seal = fmin(4.0 * s.amp, 1.0);
	let loose = life * (1.0 - seal);
	// The lips can center a quiet sustained pitch before they seal fully.
	// Keep the fall into silence and the tongue's attack scoop.
	let sag = loose / (1.0 + 50.0 * s.amp);
	let nlip =
		nloop - pp[SCOOP] * (s.sc + 0.58 * sag) + 0.01 * pp[JITTER] * (1.0 + loose) * s.jn + pp[BLAT] * acc0 * acc0 * s.bn - half_det;
	let fmax_ = 0.45 * e.sr;
	let f0 = fmin(note_freq(nlip), fmax_);
	let inc1 = (f0 * e.ph_scale) as u32 | 1;
	if pair_on {
		e.st.jitter.tick(&mut s.jn2, block_noise(&mut s.rng));
		s.jn2 = fmin(fmax(s.jn2, -4.0), 4.0);
	}
	let n2 = nloop - 0.8 * pp[SCOOP] * s.sc + 0.01 * pp[JITTER] * s.jn2 + pp[BLAT] * acc0 * acc0 * s.bn + half_det;
	let f2r = fmin(note_freq(n2), fmax_);
	let inc2 = (f2r * e.ph_scale) as u32 | 1;
	if new_note || s.inc == 0 {
		s.inc = inc1;
		s.inc2 = inc2;
	}
	let d_a = (inc1.wrapping_sub(s.inc) as i32) / BLOCK as i32;
	let d_b = (inc2.wrapping_sub(s.inc2) as i32) / BLOCK as i32;

	// bore loop: period P0, bell reflection lowpass, round trip loss from the decay time
	let fl = fmin(note_freq(nloop), fmax_);
	let p0 = e.sr / fl;
	let mut tone_y = pp[TILT_TONE] * y;
	if life_on {
		tone_y += l_oct;
	}
	let fb = fmin(fmax(pp[BELL_HZ] * exp2s(0.5 * tone_y), 50.0), fmin(8000.0, max_hz(e.sr)));
	let gb = math::tan(e.pi_sr * fb);
	let gbn = gb / (1.0 + gb);
	let t0 = math::tan(fmin(3.14159265 / p0, 1.3));
	let ratio = t0 / gb;
	let lag = atanp(ratio); // bell lowpass phase lag at f0
	let lpmag = 1.0 / fsqrt(1.0 + ratio * ratio); // and its magnitude
	let dtot = fmax(p0 - lag * p0 * 0.159154943, 2.0);
	let mut g = exp2s(-1.442695 * p0 / (fmax(pp[BORE_T], 0.002) * e.sr));
	// no resonance where the bore's halves can't hold the period (below MIDI ~19.5 at 48 kHz)
	let dcap = bore_max(24, e.x48);
	g = fmin(g, 0.95) * fmin(fmax((2040.0 * (dcap / 1000.0) - p0) * (0.01 / e.x48), 0.0), 1.0);
	// Leaking air at the lips reduces the reflected wave during the growl.
	let rough = if growl_on { fmin(0.9, s.gv.sp * fmax(pp[GROWL], 0.0)) } else { 0.0 };
	g *= 1.0 - 0.14 * rough;
	let geff = g * lpmag;
	let d1t = fmin(fmax(0.5 * dtot, 0.5), dcap);
	let d2t = fmin(fmax(dtot - d1t, 1.0), dcap);
	if start {
		s.d1 = d1t;
	}
	// steepening: total time shift ~ brass samples at full level (the internal wave is ~1/(1-geff)
	// larger than the source), split over two explicit stages (each one is safe on its own; in
	// series they sharpen a front much more than one stage, like the physical, implicit solution).
	// Low notes get a longer shift (~ sqrt(period)): their mouthpiece pressure swings are larger and
	// their spectra reach as high as the upper notes' when loud. A strike steepens more (the blat).
	let kkey = fmin(fmax(fsqrt(p0 * (1.0 / 120.0)), 0.6), 3.0);
	let ktot = fmin(fmax(pp[BRASS], 0.0) * kkey * (1.0 + 1.5 * fmax(pp[ACC_BRIGHT], 0.0) * acc0), KCAP * p0);
	let knorm = 2.5 * (1.0 - geff);
	let ks = fmin(0.5 * ktot, 0.8 * d1t) * knorm;
	let ks2 = fmin(0.5 * ktot, (SD - 8) as f32) * knorm;
	// each stage compresses a front at most (1 + rl) times: together at most ~P0/12 times, so a
	// front (~P0/4 long) never gets shorter than ~3 samples (no aliasing on high notes)
	let rl = fmin(fmax(fsqrt(p0 * (1.0 / RLDIV)) - 1.0, 0.15), RL);

	// body filters (block rate)
	let fr = fmin(fmax(pp[RAD_HZ], 10.0), 4000.0);
	let gr = math::tan(e.pi_sr * fr);
	let grn = gr / (1.0 + gr);
	// Lip tension briefly eases after the initial attack, then recovers as the
	// player's air steadies. vib_env measures time since this note began.
	let settling = fmin(s.vib_env * 6.0, 1.0) * fmax(1.0 - 1.75 * s.vib_env, 0.0);
	let cq = fmin(fmax(pp[CUP_Q] * (1.0 + life * (0.4 - seal)), 0.3), 8.0);
	// The lip position in the cup changes with the breath, the tongue and timbre.
	let lip_y = pp[LIP_TILT] * y;
	let support = fsqrt(fmin(s.amp, 1.0));
	// When blowing softly up high, the lip still has to close and the
	// mouthpiece resonance stays above the fundamental. Ease the extra
	// tension away as the normal bright pulse takes over.
	let high = fmin(fmax((note - 54.0) / 22.0, 0.0), 1.0);
	let soft = life * fmin(fmax((0.76 - support) * 1.9, 0.0), 1.0);
	let focus = soft * (0.25 + 0.75 * high);
	let seat = 0.9 * focus + life * (1.05 * (support - 0.62) + 0.55 * s.acc + 0.105 * s.lns - 0.39 * settling);
	let fcup = fmin(fmax(pp[CUP_HZ] * (1.0 + 0.8 * lip_y + seat), 50.0), fmin(8000.0, max_hz(e.sr)));
	let cupc0 = svf_pade(e.pi_sr * fcup, cq);
	let cupc = SvfCoef { a: cupc0.a, ga: cupc0.ga, g2a: cupc0.g2a, k: 1.0 / cq };
	let cup_g = fmin(fmax(pp[CUP_G], 0.0), 6.0) / cq; // band-pass (peak gain Q) -> boost cup_g
	let mdep = fmin(fmax(pp[MUTE], 0.0), 1.0);
	let mute_on = mdep > 0.0;
	let mut mc = SvfCoef { a: 0.0, ga: 0.0, g2a: 0.0, k: 1.0 };
	let (mut wh, mut wb, mut wl) = (0.0f32, 0.0f32, 0.0f32);
	if mute_on {
		let mq = fmin(fmax(pp[MUTE_Q], 0.3), 12.0);
		let fm = fmin(fmax(pp[MUTE_HZ] * exp2s(pp[WAH] * y), 100.0), fmin(8000.0, max_hz(e.sr)));
		let m0 = svf_pade(e.pi_sr * fm, mq);
		mc = SvfCoef { a: m0.a, ga: m0.ga, g2a: m0.g2a, k: 1.0 / mq };
		// a resonance swept up sits on weaker harmonics: keep the open (forward) wah as loud as closed
		let wcomp = exp2s(fmin(fmax(0.8 * pp[WAH] * y, -2.0), 2.0));
		wh = pp[MUTE_HP] * wcomp;
		wb = pp[MUTE_BP] / mq * wcomp;
		wl = pp[MUTE_LP] * wcomp;
	}

	// envelope rates
	if pressure_rate > 0.1 {
		s.vneg = 0.0;
	}
	// Sensors can report a falling pressure before release. MIDI Note Off
	// supplies the negative rate on the block where pressure is already zero.
	if pressure_rate < 0.0 {
		s.vneg = fmax(s.vneg, -pressure_rate);
	}
	let ped = fmin(fmax(e.sustain, 0.0), 1.0);
	let rel_tc = fmax(pp[REL] + pp[REL_PED] * ped * ped, 0.004) / (1.0 + 3.0 * s.vneg);
	let fac = 1.0 - e.ctrl_dt / (if held { 0.03 } else { rel_tc });
	let fac_acc = 1.0 - e.ctrl_dt / fmax(if life_on { pp[ACC_T] * (1.0 + life * (s.lat - 1.0)) } else { pp[ACC_T] }, 0.005);
	// A MIDI strike can precede the breath. Keep a decaying accent in
	// reserve until pressure catches up. Never retrigger noise or scoop.
	if new_note || !connected || pressure_rate < 0.0 {
		s.strike = 0.0;
	}
	let accent = fmax(vplev, s.strike * air_gate);
	s.strike = if held && air_gate < 1.0 && s.vib_env < 1.6 * 0.040 {
		let impulse = fmin(vplev / fmax(air_gate, 0.001), 1.0);
		fmax(s.strike, impulse) * (1.0 - 8.0 * e.block_dt)
	} else {
		0.0
	};
	let t_noise = if life_on { pp[T_NOISE] * (1.0 + life * (s.ltn - 1.0)) } else { pp[T_NOISE] };
	let fac_sc = 1.0 - e.ctrl_dt / fmax(0.6 * pp[ACC_T], 0.005);
	let fac_tn = 1.0 - e.ctrl_dt / 0.006;
	let pc = pres * (pp[PC_A] + pp[PC_B] * pres);
	// Zero aftertouch on a held key still supplies 1/127. Let the air
	// fall away there while keeping the note active for a new swell.
	let pc = if pres < 3.0 / 127.0 {
		let edge = fmin(0.5 * (3.0 - 127.0 * pres), 1.0);
		pc * (1.0 - 0.97 * edge * edge)
	} else {
		pc
	};
	// lip closure: soft -> loud; the narrowest pulse is limited for high notes (bandwidth)
	let cmax = fmin(fmax(0.85 - (note - 84.0) * 0.035, -0.6), 0.85);
	// Small variations in the player's support change the harmonic balance
	// along with the level. The two registers don't close equally hard.
	let tension = life * (0.061 * s.llv + 0.034 * s.lbr + 0.009 * fmin(fmax(note - 64.0, -12.0), 18.0));
	let lip_d = pp[LIP_LOUD] - pp[LIP_SOFT];
	let lip_lo = pp[LIP_SOFT] + tension + 0.84 * lip_d * focus;
	let c_knee = fmin(pp[LIP_LOUD], cmax - 0.1);
	let c_span = cmax - c_knee;
	let c_span_inv = 1.0 / c_span;
	let pairlv = if pair_on { fmin(pp[PAIR], 1.0) } else { 0.0 };
	let pnorm = 1.0 / (1.0 + 0.75 * pairlv);
	let tone_lo = fmin(fmax(pp[TONE_HZ], 100.0), 16000.0);
	let tq = fmin(fmax(pp[TONE_Q], 0.5), 4.0);
	let shake = e.shake * fmax(pp[FLUTTER], 0.0);
	// A rolling tongue spends more time open than closed. The rate follows the
	// air supply and the voice's existing low-passed jitter, independently of pitch.
	let roll = 1.0 + shake * (0.28 * (pres - 0.65) + 0.065 * s.jn + life * (0.115 * s.llv + 0.065 * s.lnf));
	let flut_inc = pp[FLUT_HZ] * e.ctrl_dt * fmin(fmax(roll, 0.5), 1.5);
	// Contact with the palate varies from stroke to stroke. A softer
	// breath still supports the pitch when the tongue briefly lifts.
	let contact = 1.0 + life * fmin(fmax(-0.12 + 0.28 * s.lbr - 0.17 * s.lnz, -0.59), 0.0);
	// Air can pass between pulses while the lips are barely vibrating. A
	// softer embouchure lets more through. Taper it below the trumpet's
	// register where radiation already attenuates the pitched component.
	let air = pp[BREATH] * l_nz * fmin(fl / 260.0, 1.0) * (1.0 - lip_y);

	// ---- control rate: breath level, accent, lip closure, tone ----------------------------------
	{
		let (mut lv1, mut lv2, mut amp, mut acc, mut tn, mut sc, mut fph) = (s.lv1, s.lv2, s.amp, s.acc, s.tn, s.sc, s.flut_ph);
		let lc = e.lv_c;
		for cv in b.ctrl.iter_mut() {
			acc = fmax(acc * fac_acc, accent);
			sc = fmax(sc * fac_sc, vplev);
			tn = fmax(tn * fac_tn, vplev);
			// Lifting during the attack also cuts off the accent's air supply.
			let drive = if held { fmin(pc + pp[ACC_AMP] * acc, 2.0) } else { 0.0 };
			let (_, ls) = svf_tick(drive, &mut lv1, &mut lv2, &lc);
			amp = fmax(fmax(ls, 0.0), amp * fac);
			fph += flut_inc;
			if fph >= 1.0 {
				fph -= 1.0;
			}
			let tongue = 0.5 + 0.5 * psin(fph);
			let closure = fmin(shake * contact * tongue * tongue * tongue, 1.0);
			let flow = amp * (1.0 - closure);
			// The interruption acts before lip closure and radiation, so the
			// bright partials fade faster than the fundamental on each cycle.
			let blowing = fsqrt(flow);
			let buzz = blowing * fmax(1.0 - life * (1.37 * fmax(0.8 - blowing, 0.0) + 0.31 * settling), 0.0);
			let lb = fmin(buzz + pp[ACC_BRIGHT] * acc, 1.5);
			// lip closure: linear in lb up to lip_loud, then saturating smoothly towards cmax
			let mut c = fmax(lip_lo + lip_d * lb + lip_y, -2.0);
			if c > c_knee {
				let t = (c - c_knee) * c_span_inv;
				c = c_knee + c_span * t / (1.0 + t);
			}
			let (inv, mean, a1) = pulse_norm(c);
			let (inv2, mean2) = if pair_on {
				let (i2, m2, _) = pulse_norm(fmin(c + 0.12, cmax));
				(i2, m2)
			} else {
				(0.0, 0.0)
			};
			let ft = fmin(tone_lo * exp2s(pp[TONE_DYN] * (lb - 1.0) + tone_y + 0.48 * focus), fmin(16000.0, max_hz(e.sr)));
			let tcf = svf_pade(e.pi_sr * fmax(ft, 40.0), tq);
			let voiced = 1.0 - life * fmax(1.0 - flow * 7.5, 0.0);
			// A soft tongue lets the buzzing lips build more gradually than
			// a firm release. Keep airflow during this brief attack.
			let opening = 1.0 - life * fmax(1.0 - 14.0 * s.vib_env - 1.8 * acc, 0.0);
			let voiced = voiced * opening;
			cv[0] = flow * voiced * pnorm * (0.5 / a1);
			cv[1] = c;
			cv[2] = inv;
			cv[3] = mean + pairlv * mean2;
			// Air leads the tone on a swell. As the lips seal, leave the
			// pulse-synchronous noise. Flutter briefly opens this path again.
			let seal_air = fmax(1.0 - (0.86 + 0.18 * y) * soft * fmin(18.0 * flow, 1.0), 0.0);
			let leak = seal_air * fmax(1.0 - 1.3 * blowing, 0.0) + life * (1.0 - opening);
			let rush = (0.52 + life) * fmax(pc - amp, 0.0) + life * fmax(amp - pc, 0.0) * (1.0 - acc);
			// The turbulent puff follows the reopening edge. Its gain joins
			// smoothly at the wrap and vanishes while the tongue is still.
			let reopening = fmax(1.0 - 16.0 * (fph - 0.5) * (fph - 0.5), 0.0);
			let release = closure * (1.0 + 1.9 * life * reopening);
			cv[4] = t_noise * tn * tn + air * (flow * ((4.2 + 5.5 * life) * leak * leak + release) + rush);
			cv[5] = inv2 * pairlv;
			cv[6] = fmin(c + 0.12, cmax);
			cv[7] = tcf.a;
			cv[8] = tcf.ga;
			cv[9] = tcf.g2a;
		}
		s.lv1 = lv1;
		s.lv2 = lv2;
		s.amp = amp;
		s.acc = acc;
		s.tn = tn;
		s.sc = sc;
		s.flut_ph = fph;
	}
	if start {
		// first block of a note from silence: no interpolation from stale control values
		for k in 0..NCV {
			s.ctrl_prev[k] = if k == 0 || k == 4 { 0.0 } else { b.ctrl[0][k] };
		}
	}

	// ---- audio rate: lips ------------------------------------------------------------------------
	{
		let (mut pa, mut pb, mut ia, mut ib, mut nr) = (s.ph, s.ph2, s.inc, s.inc2, s.nrng);
		let lsoft = pp[LIP_SOFT];
		// Opening and closing take unequal fractions of one cycle. Their sum is one
		// period so both mean flow and playing pitch stay fixed as the seal tightens.
		// Limit asymmetry on high notes. The section's second player retains the
		// symmetric pulse, so the pair does not acquire a common phase shift.
		let skew = fmin(life * (0.28 + 0.64 * support + 0.53 * lip_y + 0.28 * s.acc), 0.52) * fmin(e.sr * 0.027 / f0, 1.0);
		let rise = 4.0 / (1.0 + skew);
		let fall = 4.0 / (1.0 - skew);
		let aperture = |phase: u32| {
			if !life_on {
				return lip_cos(phase);
			}
			let x = phase as i32 as f32 * 2.3283064e-10 - 0.5 * skew;
			let t = 1.0 - x.abs() * if x < 0.0 { rise } else { fall };
			let ps = t * (2.0 - t.abs());
			ps * (0.775 + 0.225 * ps.abs())
		};
		let gch = if growl_on { s.gv.chan } else { 1.0 }; // the lips' breath noise grows with the growl
		// A comparable lip delay occupies more of each cycle in the upper register.
		let delay = fmin(0.125 + fl * 0.00032, 0.31) * 4294967296.0;
		let [mut sg, mut c, mut inv, mut mn, mut tnl, mut inv2, mut cb, ..] = s.ctrl_prev;
		// The bell attenuates pedal tones more than the turbulent air. Taper
		// the pulse noise too, so it cannot mask the low note's periodicity.
		let br = if life_on { pp[BREATH] * l_nz * fmin(fl / 130.0, 1.0) } else { pp[BREATH] };
		let src = b.src.as_chunks_mut::<CTRL>().0;
		let hum = b.hum.as_chunks::<CTRL>().0;
		for ((cur, sk), hk) in b.ctrl.iter().zip(src.iter_mut()).zip(hum) {
			let r = 1.0 / CTRL as f32;
			let (dsg, dc, dinv) = ((cur[0] - sg) * r, (cur[1] - c) * r, (cur[2] - inv) * r);
			let (dmn, dtn) = ((cur[3] - mn) * r, (cur[4] - tnl) * r);
			let (dinv2, dcb) = ((cur[5] - inv2) * r, (cur[6] - cb) * r);
			if growl_on {
				// as below (both players; the second is silent when solo), with the voice on the
				// breath: the pulses' strength and opening follow it, their phase a little
				for (o, &mh) in sk.iter_mut().zip(hk) {
					sg += dsg;
					c += dc;
					inv += dinv;
					mn += dmn;
					tnl += dtn;
					inv2 += dinv2;
					cb += dcb;
					ia = ia.wrapping_add(d_a as u32);
					ib = ib.wrapping_add(d_b as u32);
					let lo = 1.0 - mh;
					// Retard the lip pulse by a fraction of a cycle. Offsetting the read
					// phase leaves the average pitch intact even on a long growl.
					pa = pa.wrapping_add(ia);
					pb = pb.wrapping_add(ib);
					let lag = (lo * delay) as u32;
					let ch = c - 0.5 * lo * fmax(c - lsoft, 0.0);
					let cbh = cb - 0.5 * lo * fmax(cb - lsoft, 0.0);
					let cs = aperture(pa.wrapping_sub(lag));
					let cs2 = lip_cos(pb.wrapping_sub(lag));
					// (a wider pulse at the same peak: (1 - c) / (1 - ch), so the voice only takes level away)
					let w1 = (1.0 - c) / fmax(1.0 - ch, 0.05);
					let w2 = (1.0 - cb) / fmax(1.0 - cbh, 0.05);
					let h = fmax(cs - ch, 0.0) * w1;
					let h2 = fmax(cs2 - cbh, 0.0) * w2;
					let u = h * h * inv + h2 * h2 * inv2;
					nr = nr.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
					let nz = nr as i32 as f32 * 4.656613e-10;
					*o = sg * mh * (u + gch * br * u * nz - mn) + tnl * nz;
				}
			} else if pair_on {
				for o in sk.iter_mut() {
					sg += dsg;
					c += dc;
					inv += dinv;
					mn += dmn;
					tnl += dtn;
					inv2 += dinv2;
					cb += dcb;
					ia = ia.wrapping_add(d_a as u32);
					ib = ib.wrapping_add(d_b as u32);
					pa = pa.wrapping_add(ia);
					pb = pb.wrapping_add(ib);
					let cs = aperture(pa);
					let cs2 = lip_cos(pb);
					let h = fmax(cs - c, 0.0);
					let h2 = fmax(cs2 - cb, 0.0);
					let u = h * h * inv + h2 * h2 * inv2;
					nr = nr.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
					let nz = nr as i32 as f32 * 4.656613e-10;
					*o = sg * (u + br * u * nz - mn) + tnl * nz;
				}
			} else {
				// (solo: the second player's values aren't needed, the chunk's end sets them)
				for o in sk.iter_mut() {
					sg += dsg;
					c += dc;
					inv += dinv;
					mn += dmn;
					tnl += dtn;
					ia = ia.wrapping_add(d_a as u32);
					pa = pa.wrapping_add(ia);
					let cs = aperture(pa);
					let h = fmax(cs - c, 0.0);
					let u = h * h * inv;
					nr = nr.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
					let nz = nr as i32 as f32 * 4.656613e-10;
					*o = sg * (u + br * u * nz - mn) + tnl * nz;
				}
			}
			sg = cur[0];
			c = cur[1];
			inv = cur[2];
			mn = cur[3];
			tnl = cur[4];
			inv2 = cur[5];
			cb = cur[6];
		}
		if !pair_on && !growl_on {
			pb = pb.wrapping_add(inc2.wrapping_mul(BLOCK as u32));
		}
		s.ph = pa;
		s.ph2 = pb;
		s.inc = inc1;
		s.inc2 = inc2;
		s.nrng = nr;
		s.ctrl_prev[..7].copy_from_slice(&[sg, c, inv, mn, tnl, inv2, cb]);
	}

	// ---- audio rate: bore, bell, body, mute ----------------------------------------------------
	// level keytracking: the radiation high-pass takes the fundamental of notes below rad_hz; give
	// part of it back ((1 + (rad_hz/f0)^2)^0.375) so low notes keep their weight
	let rq = fr / fl;
	let rx = 1.0 + rq * rq;
	let rx4 = fsqrt(fsqrt(rx));
	let mut gain = fmin(fmax(pp[GAIN], 0.0), 8.0) * fmin(rx4 * fsqrt(rx4), 2.5);
	gain *= 1.0 + 0.53 * rough;
	if life_on {
		gain *= l_lv;
	}
	audio_bore(s, bore, b.src, b.vout, d1t, d2t, ks, ks2, rl, g, gbn);
	if mute_on {
		audio_body::<true>(s, b.ctrl, b.vout, grn, &cupc, cup_g, &mc, mdep, wh, wb, wl, gain);
	} else {
		audio_body::<false>(s, b.ctrl, b.vout, grn, &cupc, cup_g, &mc, mdep, wh, wb, wl, gain);
	}

	// peak of this voice's block
	let mut peak = 0.0f32;
	for o in b.vout.iter() {
		peak = fmax(peak, o.abs());
	}
	// guard: non-finite or absurd state -> reset this voice and drop its block
	let st = s.lps.abs()
		+ s.lpt.abs()
		+ s.rs.abs()
		+ s.c1.abs()
		+ s.c2.abs()
		+ s.t1.abs()
		+ s.t2.abs()
		+ s.m1.abs()
		+ s.m2.abs()
		+ s.amp.abs()
		+ s.lv1.abs()
		+ s.lv2.abs()
		+ s.d1.abs();
	if !(peak < 1e5) || !(st < 1e6) {
		reset_voice(s, bore);
		s.active = 0;
		return;
	}
	for (m, o) in b.mix.iter_mut().zip(b.vout.iter()) {
		*m += *o;
	}

	// go idle once released and faded out (about -100 dB); the state is kept
	if !held && vplev <= 0.0 && s.amp < 1e-5 && s.acc < 1e-4 && peak < 1e-5 {
		s.active = 0;
	}
}

impl Brass {
	/// every voice and the instrument's state as init() leaves them: silence (the parameters, their
	/// smoothed copy and the preset are the sound's, kept)
	fn silence(&mut self) {
		self.shake_pk = 0.0;
		self.shake = 0.0;
		self.dc = 0.0;
		self.g = INSTRUMENT_AT_REST;
		// SAFETY: the host's bulk region, the engine's until the next init
		let bk = unsafe { &mut *self.bulk };
		for (v, (s, bore)) in self.vs.iter_mut().zip(bk.bore.iter_mut()).enumerate() {
			*s = VOICE_ZERO;
			reset_voice(s, bore);
			s.rng = 0x9E37_79B9u32.wrapping_mul(v as u32 + 1).wrapping_add(12345);
			s.nrng = 0x85EB_CA6Bu32.wrapping_mul(v as u32 + 3).wrapping_add(999);
			s.ph = s.rng.wrapping_mul(2_654_435_761);
			s.ph2 = s.ph.wrapping_add(0x3000_0000);
			s.vib_ph = 0.17 * v as f32;
			s.vib_ph -= s.vib_ph as i32 as f32;
			s.flut_ph = 0.31 * v as f32;
			s.flut_ph -= s.flut_ph as i32 as f32;
			s.lrng = 0x1656_67B1u32.wrapping_mul(v as u32 + 7).wrapping_add(4242);
			growl::init(&mut s.gv, v as u32 + 5);
			s.active = 0;
		}
		let nv = self.nvoices;
		for c in self.vc[..nv].iter_mut() {
			*c = NOTE_AT_REST;
		}
	}
	fn update_derived(&mut self) {
		self.lv_c = svf_from_g(math::tan0(self.pi_sr * CTRL as f32 * fmin(self.p[LV_HZ], 400.0)), 0.5); // critically damped
	}
	/// p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
	fn params_loaded(&mut self, index: i32) {
		self.preset = index;
		self.ps = self.p;
		self.update_derived();
	}
	fn process_global(&mut self) {
		// Bridge short gaps between shake peaks, then let a clean note follow.
		let sh = fmin(fmax(self.g.motion.accel_g - 1.1, 0.0), 1.0);
		self.shake_pk = fmax(sh, self.shake_pk * (1.0 - self.block_dt * 12.0));
		self.shake += self.st.shake * (self.shake_pk - self.shake);
	}
}

const fn rt(rate: i32, cents: f32) -> RateTolerance {
	RateTolerance { rate, cents, may_not_sound: false, why: c"not diagnosed yet" }
}

// SAFETY: plain data (numbers, arrays and structs of them, a raw pointer): zeroed memory is a value
unsafe impl Engine for Brass {
	const INFO: EngineInfo = EngineInfo {
		name: c"brass",
		title: Some(c"Brass"),
		short_name: c"brass",
		summary: c"brass: a lip source and a physical bore, bell, mutes (9 presets)",
		inputs: input::PRESSURE | input::PRESSURE_RATE | input::TIMBRE | input::ACCEL | input::SUSTAIN,
		max_voices: MAX_VOICES as i32,
		tail_seconds: 2.0,
		cost: 93.75,
		led: 0x402800,
		mono: MonoFamily::Finger,
		heroes: heroes([c"brassiness", c"lip_loud", c"tone_hz", c"breath", c"mute", c"release", c"vibrato", c"pair"]),
		min_rate: 11025,
	};
	const PARAMS: &'static [ParamDesc] = &PARAMS;
	const PRESETS: &'static [PresetInfo] = &PRESETS;
	// the rates whose pitch is further from 48 kHz than the default 3 cents, each a known fault with
	// its bound (a cent or two above every preset's worst, measured 2026-12-20)
	const CONFORMANCE: Conformance = Conformance {
		rate_tolerances: &[
			rt(11025, 5.0), // 3.5
			rt(22050, 7.0), // 5.2
		],
		..Conformance::DEFAULT
	};
	// init() writes every byte of its bulk region (reset of every voice)
	const INIT_WRITES_MEMORY: bool = true;
	type Stream = ();
	type Bulk = BulkMemory;

	// (the regions are the host's, valid until the next init: the Engine contract)
	#[allow(clippy::not_unsafe_ptr_arg_deref)]
	fn init(&mut self, _stream: *mut (), bulk: *mut BulkMemory, sample_rate: i32, voices: usize) {
		self.bulk = bulk;
		let sr = sample_rate as f32;
		self.sr = sr;
		self.pi_sr = 3.14159265 / sr;
		self.x48 = sr / 48000.0;
		self.ph_scale = 4294967296.0 / sr;
		self.ctrl_dt = CTRL as f32 / sr;
		self.block_dt = BLOCK as f32 / sr;
		self.st = Steps::at(r48(sr));
		self.ty_c = svf_from_g(math::tan0(self.pi_sr * BLOCK as f32 * 12.0), 0.5); // 12 Hz
		self.dc_c = 2.0 * 3.14159265 * 12.0 / sr;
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
		// smooth the parameters towards the set values (live edits glide in ~13 ms instead of stepping)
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
			sr: self.sr,
			x48: self.x48,
			pi_sr: self.pi_sr,
			ph_scale: self.ph_scale,
			ctrl_dt: self.ctrl_dt,
			block_dt: self.block_dt,
			st: self.st,
			shake: self.shake,
			sustain: self.g.sustain,
		};
		let mut bufs = Bufs { src: &mut self.src, hum: &mut self.hum, vout: &mut self.vout, mix: &mut self.mix, ctrl: &mut self.ctrl };
		// SAFETY: the host's bulk region (init)
		let bk = unsafe { &mut *self.bulk };
		let nv = self.nvoices;
		for ((s, c), bore) in self.vs[..nv].iter_mut().zip(&self.vc[..nv]).zip(bk.bore.iter_mut()) {
			process_voice(s, c, &ctx, &mut bufs, bore);
		}
		// master: DC blocker, then a gentle soft clip with a ceiling of 4.2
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

awva_component::nsc_tables!(Brass, "brass");
awva_component::nsc_component!(Brass, awva_brass_embedded, awva_component::shim::NoMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Brass, awva_brass_full, awva_component::shim::FullMidi);
#[cfg(feature = "pc")]
awva_component::nsc_component!(Brass, awva_brass_package, awva_component::shim::PackageMidi);
awva_component::nsc_conformance!(Brass, awva_brass_conformance);

/// A board module's one export: the embedded component (its section first in the image, module.ld)
#[cfg(feature = "module")]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.nsc_entry")]
pub extern "C" fn nsc_entry() -> *const awva_component::abi::NscComponent {
	&awva_brass_embedded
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
	use std::boxed::Box;
	use std::cell::Cell;

	std::thread_local! {
		/// square roots taken, and those of an argument that was not >= 0 (negative, or a NaN)
		static ROOTS: Cell<u64> = const { Cell::new(0) };
		static BAD_ROOTS: Cell<u64> = const { Cell::new(0) };
		static FIRST_BAD: Cell<f32> = const { Cell::new(0.0) };
	}
	pub(crate) fn sqrt_check(x: f32) {
		ROOTS.with(|r| r.set(r.get() + 1));
		if !(x >= 0.0) {
			BAD_ROOTS.with(|b| {
				if b.get() == 0 {
					FIRST_BAD.with(|f| f.set(x));
				}
				b.set(b.get() + 1)
			});
		}
	}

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

	/// a zeroed engine and its bulk region, on the heap
	fn engine() -> (Box<Brass>, Box<BulkMemory>) {
		// SAFETY: plain data: zeroed memory is a value of each
		unsafe { (Box::new_zeroed().assume_init(), Box::new_zeroed().assume_init()) }
	}

	/// One voice per note in turn: struck, the pressure up to 1.5 and back, timbre across its range,
	/// then released (lifting fast); a second voice a fifth up on every other note. The non-finite
	/// samples.
	fn sweep(rate: i32, preset: i32, growl: f32, rough: f32) -> u64 {
		let (mut e, mut bulk) = engine();
		e.init(core::ptr::null_mut(), &mut *bulk, rate, 10);
		e.set_preset(preset);
		if growl >= 0.0 {
			e.p[GROWL] = growl;
			e.p[GROWL_ROUGH] = rough;
		}
		let per_note = (0.6 * rate as f32) as i32 / BLOCK as i32;
		let mut vc = [NOTE_AT_REST; MAX_VOICES];
		let mut g = INSTRUMENT_AT_REST;
		let mut out = [0.0f32; BLOCK];
		let mut nonfinite = 0;
		for (k, note) in (34..=94).step_by(5).enumerate() {
			for b in 0..per_note + 40 {
				let u = b as f32 / per_note as f32;
				let held = u < 1.0;
				let p = if held { 1.5 * (if u < 0.5 { 2.0 * u } else { 2.0 - 2.0 * u }) } else { 0.0 };
				for (v, c) in vc[..2].iter_mut().enumerate() {
					let on = held && (v == 0 || k % 2 == 1);
					c.pitch = (note + 7 * v) as f32;
					c.pressure = if on { p } else { 0.0 };
					c.pressure_rate = if on {
						if b == 0 { 1.0 - 0.25 * (k % 4) as f32 } else { 0.0 }
					} else if b == per_note {
						-0.9
					} else {
						0.0
					};
					c.timbre = -1.0 + 2.0 * u.min(1.0);
					c.velocity = 0.8;
					c.gate = on as u8;
					if on && b == 0 {
						c.starts = c.starts.wrapping_add(1); // (a new note)
					}
				}
				g.motion.accel_g = (k % 3) as f32 * 1.2; // (shake: the flutter tongue)
				e.process(&vc, &g, &mut out);
				nonfinite += out.iter().filter(|y| !y.is_finite()).count() as u64;
			}
		}
		nonfinite
	}

	/// brass never takes the square root of a negative number or a NaN, and its output stays finite,
	/// over the trumpet's (and a full growl's) pressure range: every argument of its square roots
	/// seen. A root of a negative number is a NaN, and one build's NaN is not another's, so the board
	/// and the PC would differ.
	#[test]
	fn no_root_of_a_negative_number_or_a_nan_the_output_finite() {
		// the trumpet as it is (its growl), with a full growl at both roughness ends, and every
		// preset, at the board's rate and the rates around it
		let cases: [(i32, i32, f32, f32); 15] = [
			(48000, 0, -1.0, 0.0),
			(44100, 0, -1.0, 0.0),
			(96000, 0, -1.0, 0.0),
			(22050, 0, -1.0, 0.0),
			(48000, 0, 1.0, 0.0),
			(48000, 0, 1.0, 1.0),
			(48000, 1, -1.0, 0.0),
			(48000, 2, -1.0, 0.0),
			(48000, 3, -1.0, 0.0),
			(48000, 4, -1.0, 0.0),
			(48000, 5, -1.0, 0.0),
			(48000, 6, -1.0, 0.0),
			(48000, 7, -1.0, 0.0),
			(48000, 8, -1.0, 0.0),
			(48000, 8, 1.0, 1.0),
		];
		for (rate, preset, growl, rough) in cases {
			ROOTS.with(|r| r.set(0));
			BAD_ROOTS.with(|b| b.set(0));
			let nonfinite = sweep(rate, preset, growl, rough);
			let (roots, bad, first) = (ROOTS.with(Cell::get), BAD_ROOTS.with(Cell::get), FIRST_BAD.with(Cell::get));
			assert!(roots > 0, "{rate} Hz, preset {preset}, growl {growl}: no roots seen");
			assert_eq!(bad, 0, "{rate} Hz, preset {preset}, growl {growl} {rough}: the first bad root {first}");
			assert_eq!(nonfinite, 0, "{rate} Hz, preset {preset}, growl {growl} {rough}");
		}
	}

	#[test]
	fn flutter_changes_lip_closure_then_clears_for_the_next_note() {
		let (mut e, mut bulk) = engine();
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		let c = NoteControls { pitch: 67.0, pressure: 0.72, gate: 1, starts: 1, ..NOTE_AT_REST };
		let mut g = INSTRUMENT_AT_REST;
		let mut out = [0.0f32; BLOCK];
		g.motion.accel_g = 2.5;
		let (mut lo, mut hi) = (1.0f32, -2.0f32);
		for i in 0..600 {
			e.process(&[c], &g, &mut out);
			if i >= 300 {
				let lip = e.vs[0].ctrl_prev[1];
				lo = lo.min(lip);
				hi = hi.max(lip);
			}
		}
		assert!(hi - lo > 0.3, "lip range {lo}..{hi}");
		for _ in 0..525 {
			e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		}
		assert!(e.shake < 0.05);
	}

	/// Flutter on a quiet held note should vary the air cut from stroke
	/// to stroke without moving the lip oscillator off the playing pitch.
	#[test]
	fn soft_flutter_varies_the_cut_but_not_the_pitch() {
		let (mut straight, mut a) = engine();
		let (mut rolling, mut b) = engine();
		straight.init(core::ptr::null_mut(), &mut *a, 48000, 1);
		rolling.init(core::ptr::null_mut(), &mut *b, 48000, 1);
		for e in [&mut straight, &mut rolling] {
			e.p[LIFE] = 0.69;
			e.ps[LIFE] = 0.69;
			e.p[FLUTTER] = 0.98;
			e.ps[FLUTTER] = 0.98;
		}
		let c = NoteControls { pitch: 65.0, pressure: 0.17, gate: 1, starts: 1, ..NOTE_AT_REST };
		let mut g = INSTRUMENT_AT_REST;
		g.motion.accel_g = 2.2;
		let mut out = [0.0; BLOCK];
		let (mut lo, mut hi) = (1.0f32, 0.0f32);
		for i in 0..2400 {
			straight.process(&[c], &INSTRUMENT_AT_REST, &mut out);
			rolling.process(&[c], &g, &mut out);
			let r = &rolling.vs[0];
			let s = &straight.vs[0];
			assert_eq!(s.ph, r.ph);
			if i >= 600 && (0.24..0.26).contains(&r.flut_ph) {
				let gain = r.ctrl_prev[0] / s.ctrl_prev[0];
				lo = lo.min(gain);
				hi = hi.max(gain);
			}
		}
		assert!(lo < 0.08 && hi > 0.16 && hi < 0.7, "closure gain {lo}..{hi}");
	}

	#[test]
	fn soft_trumpet_centers_after_the_tongue_attack() {
		for rate in [44100, 48000, 96000] {
			let (mut e, mut bulk) = engine();
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			e.p[LIFE] = 0.69;
			e.ps[LIFE] = 0.69;
			let mut held = |pressure| {
				e.reset();
				let mut c = NoteControls { pitch: 65.0, pressure, pressure_rate: 0.45, gate: 1, starts: 1, ..NOTE_AT_REST };
				let mut sum = 0.0;
				for i in 0..rate as usize / BLOCK {
					e.process(&[c], &INSTRUMENT_AT_REST, &mut [0.0; BLOCK]);
					c.pressure_rate = 0.0;
					if i == 0 {
						assert!(e.vs[0].sc > 0.0);
					}
					if i * BLOCK >= rate as usize / 3 {
						sum += e.vs[0].inc as f64;
					}
				}
				sum
			};
			// Same player and note, only breath pressure differs. The center
			// of the quiet sustain should be within five cents of the firm one.
			let ratio = held(0.145) / held(0.52);
			assert!((ratio - 1.0).abs() < 0.00289, "rate {rate}, ratio {ratio}");
		}
	}

	#[test]
	fn midi_pressure_reaches_the_growl_without_accumulating_pitch_error() {
		let (mut clear, mut a) = engine();
		let (mut rough, mut b) = engine();
		clear.init(core::ptr::null_mut(), &mut *a, 48000, 1);
		rough.init(core::ptr::null_mut(), &mut *b, 48000, 1);
		clear.p[GROWL] = 0.0;
		clear.ps[GROWL] = 0.0;
		let mut c = NoteControls { pitch: 62.0, pressure: 0.7, gate: 1, starts: 1, ..NOTE_AT_REST };
		let (mut x, mut y) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
		let mut delta = 0.0f32;
		for i in 0..1200 {
			if i == 300 {
				c.pressure = 1.0;
			}
			clear.process(&[c], &INSTRUMENT_AT_REST, &mut x);
			rough.process(&[c], &INSTRUMENT_AT_REST, &mut y);
			assert_eq!(clear.vs[0].ph, rough.vs[0].ph);
			if i < 300 {
				assert_eq!(x, y);
			} else {
				for (a, b) in x.iter().zip(y) {
					delta = delta.max((a - b).abs());
				}
			}
		}
		assert!(delta > 0.01);
	}

	/// Half-period addition cancels a sine and keeps the even harmonics.
	/// Also check a full cycle, so extra hiss alone cannot pass this test.
	#[test]
	fn quiet_upper_trumpet_keeps_a_periodic_buzz() {
		for rate in [44100, 48000, 96000] {
			let (mut e, mut bulk) = engine();
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			let c = NoteControls { pitch: 76.0, pressure: 0.2, gate: 1, starts: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut ring = [0.0; 256];
			let period = rate as f32 / note_freq(c.pitch);
			let full = (period + 0.5) as usize;
			let half = (0.5 * period + 0.5) as usize;
			let (mut energy, mut even, mut error) = (0.0, 0.0, 0.0);
			for block in 0..rate as usize / (2 * BLOCK) {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				for (i, x) in out.iter().enumerate() {
					let t = block * BLOCK + i;
					if t > rate as usize / 5 {
						let a = x + ring[(t - half) & 255];
						let b = x - ring[(t - full) & 255];
						energy += x * x;
						even += a * a;
						error += b * b;
					}
					ring[t & 255] = *x;
				}
			}
			assert!(even > 0.75 * energy && error < 0.13 * energy, "{rate} Hz: {energy}, {even}, {error}");
		}
	}

	/// The MIDI host converts Note On velocity to a positive pressure rate.
	#[test]
	fn trumpet_velocity_shapes_the_attack_at_fixed_pressure() {
		let energy = |velocity| {
			let (mut e, mut bulk) = engine();
			e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
			let mut c =
				NoteControls { pitch: 64.0, velocity, pressure_rate: velocity, pressure: 0.625, gate: 1, starts: 1, ..NOTE_AT_REST };
			let mut out = [0.0; BLOCK];
			let mut sums = [0.0; 2];
			for block in 0..(12000 / BLOCK) {
				e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				if block * BLOCK < 2400 || block * BLOCK >= 9600 {
					sums[usize::from(block * BLOCK >= 9600)] += out.iter().map(|x| x * x).sum::<f32>();
				}
			}
			sums
		};
		let soft = energy(0.25);
		let hard = energy(0.82);
		assert!(hard[0] > soft[0] * 1.3, "{soft:?} {hard:?}");
		assert!((0.75..1.33).contains(&(hard[1] / soft[1])), "{soft:?} {hard:?}");
	}

	#[test]
	fn a_single_strike_reaches_the_rising_breath_then_clears() {
		for rate in [44100, 48000, 96000, 192000] {
			let attack = |velocity: f32| {
				let (mut e, mut bulk) = engine();
				e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
				let mut c = NoteControls { pitch: 65.0, velocity, pressure_rate: velocity, gate: 1, starts: 1, ..NOTE_AT_REST };
				let mut out = [0.0; BLOCK];
				let mut energy = 0.0;
				for block in 0..rate as usize / (10 * BLOCK) {
					let t = (block * BLOCK) as f32 / rate as f32;
					c.pressure = 0.07 + 0.34 * (t / 0.045).min(1.0);
					e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
					c.pressure_rate = 0.0;
					if t > 0.050 {
						assert_eq!(e.vs[0].strike, 0.0);
						assert!(e.vs[0].tn < 0.001);
					}
					energy += out.iter().map(|s| s * s).sum::<f32>();
				}
				energy
			};
			let (soft, hard) = (attack(0.21), attack(0.88));
			assert!(hard > 1.4 * soft, "{rate} Hz: {soft}, {hard}");
		}
	}

	#[test]
	fn a_released_key_does_not_turn_a_soft_repeat_into_a_slur() {
		let (mut e, mut bulk) = engine();
		e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
		let mut c = NoteControls { pitch: 64.0, pressure: 0.04, pressure_rate: 0.85, gate: 1, starts: 1, ..NOTE_AT_REST };
		let mut out = [0.0; BLOCK];
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert!(e.vs[0].strike > 0.2);
		(c.gate, c.pressure, c.pressure_rate) = (0, 0.0, -0.3);
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert_eq!(e.vs[0].strike, 0.0);
		let prior = e.vs[0].acc;
		(c.gate, c.starts, c.pressure, c.pressure_rate) = (1, 2, 0.25, 0.0);
		e.process(&[c], &INSTRUMENT_AT_REST, &mut out);
		assert!(e.vs[0].acc <= prior);
	}

	/// the shake's envelope follows in the same time at every rate (the per-block steps given at
	/// 48 kHz: step48)
	#[test]
	fn the_shake_follows_in_the_same_time_at_every_rate() {
		let tau = |rate: i32| {
			// SAFETY: plain data, zeroed is a value (the Engine contract); the bore's bulk region
			let mut e: std::boxed::Box<Brass> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			let mut bulk: std::boxed::Box<BulkMemory> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
			e.init(core::ptr::null_mut(), &mut *bulk, rate, 1);
			let mut g = INSTRUMENT_AT_REST;
			g.motion.accel_g = 3.0; // (a full shake: its peak held at 1)
			let mut out = [0.0f32; BLOCK];
			for _ in 0..6 {
				e.process(&[NOTE_AT_REST], &g, &mut out);
			}
			-6.0 * BLOCK as f32 / rate as f32 / (1.0 - e.shake).ln()
		};
		let t48 = tau(48000);
		for rate in [11025, 22050, 44100, 96000, 192000] {
			let t = tau(rate);
			assert!((t / t48 - 1.0).abs() < 0.02, "{rate} Hz: {t} s against {t48} s");
		}
	}

	/// A new note is the host's count of the notes started on the voice moving
	/// (NoteControls::starts), never the pitch: a held note slid two semitones a block, up an octave
	/// and back, keeps its vibrato's delay and its life's draws, as a slower slide does; a new note
	/// half a semitone from a ringing one, or at its pitch, starts afresh (the vibrato's delay again,
	/// the life redrawn, the slur's articulation).
	#[test]
	fn a_new_note_is_the_count_not_the_pitch() {
		for preset in 0..NUM_PRESETS as i32 {
			let (mut e, mut bulk) = engine();
			e.init(core::ptr::null_mut(), &mut *bulk, 48000, 1);
			e.set_preset(preset);
			(e.p[LIFE], e.ps[LIFE], e.p[SLUR], e.ps[SLUR]) = (1.0, 1.0, 0.5, 0.5);
			let mut c = NOTE_AT_REST;
			(c.pitch, c.velocity, c.gate, c.starts, c.pressure, c.pressure_rate) = (50.0, 0.7, 1, 1, 0.7, 0.5);
			let mut out = [0.0f32; BLOCK];
			let mut block = |e: &mut Brass, c: &mut NoteControls| {
				e.process(&[*c], &INSTRUMENT_AT_REST, &mut out);
				c.pressure_rate = 0.0;
				let s = &e.vs[0];
				(s.vib_env, s.acc, [s.lbo, s.lac, s.lat, s.ltn])
			};
			for _ in 0..300 {
				block(&mut e, &mut c);
			}
			let (mut env, _, draws) = block(&mut e, &mut c);
			for k in 0..24 {
				c.pitch += if k < 12 { 2.0 } else { -2.0 };
				let (v, _, d) = block(&mut e, &mut c);
				assert!(v > env || v == 1.0, "preset {preset}: the slide's block {k} started a new note (vibrato delay {v} after {env})");
				assert_eq!(d, draws, "preset {preset}: the slide's block {k} redrew the life");
				env = v;
			}
			let mut prev = draws;
			for pitch in [50.5, 50.5] {
				for _ in 0..200 {
					block(&mut e, &mut c); // (the last articulation over)
				}
				(c.pitch, c.starts) = (pitch, c.starts.wrapping_add(1));
				let (v, acc, d) = block(&mut e, &mut c);
				assert!(v <= 1.6 * e.block_dt * 1.001, "preset {preset}: a new note at {pitch} kept the vibrato's delay {v}");
				assert!(acc >= 0.4, "preset {preset}: a new note at {pitch}, held: no slur articulation ({acc})");
				assert_ne!(d, prev, "preset {preset}: a new note at {pitch} kept the life's draws");
				prev = d;
			}
		}
	}
}
