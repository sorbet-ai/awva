// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
/**
 * ep: physically inspired electric piano (Rhodes first, Wurlitzer and friends as presets).
 * Traits: engines/ep.h; presets with set_preset() (host renders: -DEP_PRESET=n).
 *
 * Per voice:
 *   tine     four damped modal resonators (coupled form, exact frequency, stable for any decay):
 *              0 tine fundamental, with a two-stage decay (fast "prompt" part after the strike,
 *                then the long tonebar-fed sustain)
 *              1 tonebar partner: the coupled tine + tonebar pair splits into two normal modes a
 *                cent or two apart, heard as a slow bloom / waver of the sustain
 *              2 the tine's second bending mode (inharmonic, ~7x): the "bell", kept modest
 *              3 the third mode (~19x): a short attack tick
 *   hammer   a velocity impulse into the modes at the strike (displacement starts at 0, no click).
 *            The neoprene tip's contact time shortens with velocity and hardness; the upper modes
 *            are weighted by the contact pulse spectrum, so harder strikes ring brighter.
 *   pickup   the Rhodes magnetic pickup: flux through the coil as a function of the tine tip
 *            position, a Lorentzian bump  phi(u) = 1/(1+u^2),  u = drive * x - align. Small tine
 *            motion stays almost linear (round, pure); a hard strike swings the tip across the
 *            pole piece and the curve's asymmetry turns it into harmonics and bark. align is the
 *            tine's offset from the pole (0.58 = inflection, sweetest; > 0.8 barky; < 0.5 hollow,
 *            octave-ish). The Wurlitzer's electrostatic pickup is a biased soft clip instead
 *            (square, nasal); "wurli" morphs between the two. The output is normalised by the
 *            pickup's small-signal slope, so align/drive change the timbre, not the soft level.
 *   damper   on release a felt damper engages (smoothed, stronger on the upper modes); the
 *            pedal lifts it (sustain pedal).
 * Master: body EQ (band-pass boost/cut), amp grit (asymmetric soft clip), tone low-pass, DC
 * blocker, soft safety ceiling at 4.0 (full scale at the usual x0.25 output volume). Optional tape wobble (wow + flutter) on all voices.
 *
 * Playing:
 *   strike (pressure_rate at key-down)  velocity: soft = warm and round, hard = bright, barking
 *   pressure while holding              digging in adds a little pickup drive (bark); and, from a light
 *                                       hold (0.35) to full pressure, per note: swell (the tine's decay
 *                                       slows, with firm pressure it swells back up), the note's own
 *                                       vibrato (pvib) and tremolo (ptrem) at the rate modhz
 *   timbre                              pickup alignment: below 0 = sweeter/rounder, above 0 = barkier;
 *                                       and bright: above 0 the tine's 2nd and 3rd harmonics, at any
 *                                       level of the note, below 0 a low-pass towards 2.5 times the note
 *   release / pedal                     damper; pedal 0..1 is a sustain pedal (fully lifted at 0.8)
 *   repeated strikes                    lifting a held key a little and striking again re-strikes
 *   life (a dial)                       micro-randomness, never a vibrato or tremolo: every strike a little
 *                                       different (velocity, hardness, bell / tick, decay, pickup alignment,
 *                                       a start pitch offset of a few cents that settles), a tiny broadband
 *                                       pitch and pickup (brightness) flicker, each voice its own
 *
 * Cost: the per-sample loop is 43 instructions per voice-sample (30 FP, 1 division, all in
 * registers; 49 for the Wurlitzer curve, 67 with 2 divisions while morphing between the two),
 * coefficients once per block (~1.5k cycles per voice). Estimate ~3.5k cycles per voice per block,
 * ~37k cycles per block for 10 voices + master (~14 % CPU). Silent voices are skipped. The
 * expression adds per voice-sample: tremolo 2, the brightening harmonics 6, the darkening low-pass
 * 5 instructions, each only while on; at their 0 the loops are as without them.
 * Engine 2.2 KB (hot), no other buffers. No libm, no doubles. Per-voice NaN/energy guard,
 * energy cap, slewed frequency-ratio parameters, master ceiling.
 */
#ifndef VOICE_EP_H_
#define VOICE_EP_H_

#include <stdint.h>
#include <math.h>
#include "controls.h"
#include "dspmath.h"
#include "params.h"
#include "param_text/ep.inc" // the parameters' text (AWVA_TEXT)
#include "preset.h"
#include "svf.h"

namespace ep {

using real = float;
static constexpr int BLOCK = awva::BLOCK;
// the voices (arrays sized by it): 10 unless the build says another (AWVA_VOICES_EP)
#ifndef AWVA_VOICES_EP
#define AWVA_VOICES_EP 10
#endif
static constexpr int MAX_VOICES = AWVA_VOICES_EP;
static constexpr int NM = 4; // modes per voice

using awva::rmax;
using awva::rmin;

// ---------------------------------------------------------------------------------------------
// Sound design parameters (all floats: they are the live parameters, see EngineParams below)

struct Params {
	// hammer
	real hard;  // hammer hardness (shorter contact -> brighter, more bell/tick)
	real vsens; // velocity sensitivity: vel = (pressure_rate - 0.02) * vsens
	real dyn;   // dynamic range: amplitude = vel * ((1 - dyn) + dyn * vel)
	// tine
	real decay;  // T60 of the fundamental at C4 (s)
	real dkey;   // decay keytracking: T60 ~ 2^(-(note-60)/12 * dkey)
	real prompt; // amount of the fast initial decay (0..1, about 0..20 dB in the first 0.3 s)
	real bell;   // level of the 2nd tine mode (relative displacement at a medium strike)
	real bratio; // its frequency ratio
	real bdecay; // its T60 at C4 (s)
	real tick;   // level of the 3rd tine mode (attack tick)
	real tratio; // its frequency ratio
	// tonebar
	real beat;   // level of the tonebar partner mode
	real bcents; // its detune (cents): bloom / waver speed
	// pickup
	real align; // tine offset from the pole piece (0.58 sweet, > 0.8 bark, < 0.5 hollow)
	real tilt;  // timbre -> align depth
	real drive; // tine displacement into the pickup (more = more bark at the same velocity)
	real dig;   // pressure while holding -> extra drive
	real wurli; // 0 magnetic (Rhodes) .. 1 electrostatic (Wurlitzer) pickup curve
	// damper
	real damper; // damper strength (0 = no dampers)
	// amp
	real gain;   // output level
	real grit;   // amp drive 0..1
	real tone;   // amp/speaker low-pass (Hz)
	real bodyhz; // body EQ centre (Hz)
	real body;   // body EQ gain (-0.9 cut .. 2 boost)
	// mod
	real wobble; // tape wow + flutter depth (cents)
	real life;   // micro-randomness (0 = none)
	// expression while holding (each 0 = off: the engine as without it)
	real swell;  // pressure -> sustain: the fundamental's decay slows, and with firm pressure swells back up
	real pvib;   // pressure -> the note's own vibrato depth (cents at full pressure)
	real ptrem;  // pressure -> the note's own tremolo depth (0..1 at full pressure)
	real modhz;  // rate of the per-note vibrato and tremolo (Hz)
	real bright; // timbre -> the note's brightness: above 0 its 2nd and 3rd harmonics, below 0 a low-pass
};
static constexpr int NUM_PARAMS = 31;
static_assert(sizeof(Params) == NUM_PARAMS * sizeof(real), "Params must be plain floats");

// the factory presets: presets/ep/NN-<name>.preset.json, compiled in (the end of this file)
static constexpr int NUM_PRESETS = 14;
[[nodiscard]] static constexpr const char* preset_name(int i);
[[nodiscard]] static inline Params preset_params(int i);

// preset after init() (host renders: -DEP_PRESET=n)
#ifdef EP_PRESET
static constexpr int DEFAULT_PRESET = EP_PRESET;
#else
static constexpr int DEFAULT_PRESET = 0;
#endif

// ---------------------------------------------------------------------------------------------
// Constants

static constexpr real F_HI0 = 14000.0f, F_HI1 = 19000.0f; // upper modes fade out between these
static constexpr real STRIKE_THR = 0.15f;                 // pressure_rate re-striking a held (re-armed) key
static constexpr real DAMP_PRES = 0.06f;                  // below this key pressure the damper starts to touch
static constexpr int ARM_BLOCKS = 2;                      // strike fires at the pressure_rate peak, at most 2 blocks later
static constexpr int FADE_BLOCKS = 3;                     // fade-out of a voice taken over by a new key (2 ms)
static constexpr real VEL_MIN = 0.06f;                    // softest note (a very slow press still sounds)
static constexpr real PROMPT_SIG = 7.0f;                  // extra decay rate (1/s) of the prompt stage at prompt = 1
static constexpr real PROMPT_TAU = 0.3f;                  // prompt stage time constant at C4 (s)
static constexpr real DAMP_SIG = 40.0f;                   // damper decay rate (1/s, T60 0.17 s) at C4, damper = 1
static constexpr real DIG_MAX = 0.6f;                     // pressure -> drive: up to +60 % at dig = 1
static constexpr real HAMMER_C = 0.25f;                   // f0 * contact time at vel 0 is HAMMER_C * 1.5 / hard
static constexpr real U_REF = 0.225f;                     // f0 * contact time of the reference strike (vel 0.6)
static constexpr real ENERGY_CAP = 12.0f;                 // soft cap on the mode energy (sum |z|^2) of a voice
static constexpr real ENERGY_BAD = 1e4f;                  // above this (or NaN) the voice is reset
static constexpr real GATE_ENERGY = 1e-11f;               // a voice below this goes idle (about -110 dB)
// expression while holding: the amount is the smoothed pressure from EXPR_P0 (a light hold: none) to 1
static constexpr real EXPR_P0 = 0.35f;
static constexpr real SWELL_HOLD = 0.9f; // swell = 1, full pressure: the fundamental decays 10x slower
static constexpr real SWELL_SIG = 2.0f;  // its growth rate (1/s, at most 17 dB/s) when it swells back up
static constexpr real SWELL_LVL = 0.5f;  // ... towards this share of the strike's energy (-3 dB)
static constexpr real BRIGHT_H2 = 0.5f;  // bright = 1, timbre +1: the tine's 2nd harmonic at -6 dB of its fundamental
static constexpr real BRIGHT_H3 = 0.3f;  // ... and its 3rd at -10 dB, at any level of the note

struct VoiceState {
	real re[NM], im[NM];           // mode states; im is the displacement
	real cc[NM], ss[NM];           // rotation coefficients of the last block (r cos w, r sin w)
	real a[NM];                    // smoothed per-sample decay of each mode
	real pk;                       // prompt-stage envelope (1 at the strike)
	real damp;                     // smoothed damper engagement 0..1
	real ty, ps;                   // smoothed timbre and pressure
	real pD, pA, pB, pP0, pNG, pW; // pickup values at the end of the last block
	real vpk;                      // pressure_rate peak while arming
	real ppk;                      // pressure peak since the strike
	real note_prev;
	int arm;   // blocks until the armed strike fires (0: none)
	int rearm; // a held key may strike again
	int held_prev;
	int active;
	int fresh; // pickup interpolation starts from this block's values
	int fade;  // blocks left of the fade-out of a stolen voice
	// life: per strike (start pitch offset, decaying; velocity, hardness, bell / tick, decay
	// factors; alignment offset) and flicker noises (pitch fast / slow, alignment)
	real lpo, lva, lhd, lbt, ldc, lal;
	real lnf, lns, lna;
	uint32_t lrng;
	// expression: the strike's energy of the fundamental pair (swell's target), the per-note
	// vibrato / tremolo phase, the tremolo gain and the darkening blend at the end of the last block,
	// the darkening low-pass's state and coefficient, the brightening harmonics' coefficients
	real e01, mph, tg, bg, blp, bc;
	real hk[3];
	int xact; // the voice's expression isn't neutral (it ramps back after its parameters go to 0)
};

struct Engine {
	awva::InstrumentControls g;
	awva::NoteControls vc[MAX_VOICES];
	int nvoices;
	int preset;
	Params p;
	real sr, inv_sr, w_hz, block_dt;
	// master
	awva::SvfCoef body_c, tone_c;
	real b1, b2, t1, t2, dc, dc_c;
	real grit_L, grit_iL, grit_b, grit_sb;
	// tape wobble
	real wph1, wph2, wob;
	// frequency-ratio parameters, slewed so live writes glide instead of jumping partials
	real sm_beat, sm_boct, sm_bratio, sm_tratio;
	int xon; // an expression parameter is on (this block)
	real out[BLOCK];
	real mix[BLOCK];
	VoiceState vs[MAX_VOICES];
};

// ---------------------------------------------------------------------------------------------
// Helpers (no libm)

[[nodiscard]] static inline real clampr(real x, real lo, real hi) { return rmin(rmax(x, lo), hi); }

// cos and sin for |x| <= pi/2 (Taylor to x^8 / x^9, error below 4e-6)
[[nodiscard]] static inline real cos_poly(real x) {
	real x2 = x * x;
	return 1.0f + x2 * (-0.5f + x2 * (1.0f / 24 + x2 * (-1.0f / 720 + x2 * (1.0f / 40320))));
}
[[nodiscard]] static inline real sin_poly(real x) {
	real x2 = x * x;
	return x * (1.0f + x2 * (-1.0f / 6 + x2 * (1.0f / 120 + x2 * (-1.0f / 5040 + x2 * (1.0f / 362880)))));
}
// sin(2 pi p) for p in [0, 1)
[[nodiscard]] static inline real sin_turn(real p) {
	real x = 6.2831853f * p - 3.1415927f;
	if (x > 1.5707963f) x = 3.1415927f - x;
	else if (x < -1.5707963f) x = -3.1415927f - x;
	return -sin_poly(x);
}
// 2^p for |p| < 100, relative error ~2e-7
[[nodiscard]] static inline real exp2_poly(real p) {
	p = clampr(p, -100.0f, 100.0f);
	int i = (int)p;
	if ((real)i > p) i--;
	const real z = p - (real)i - 0.5f;
	const real y = 1.4142136f * (1.0f + z * (0.69314718f + z * (0.24022651f + z * (0.055504109f + z * (0.0096181291f + z * (0.0013333558f + z * 0.00015403530f))))));
	union {
		uint32_t u;
		float f;
	} s = {(uint32_t)(i + 127) << 23};
	return y * s.f;
}
// 1/sqrt(x) for x > 0, relative error ~5e-6
[[nodiscard]] static inline real rsqrt_fast(real x) {
	union {
		float f;
		uint32_t i;
	} u = {x};
	u.i = 0x5f375a86u - (u.i >> 1);
	real y = u.f;
	y = y * (1.5f - 0.5f * x * y * y);
	y = y * (1.5f - 0.5f * x * y * y);
	return y;
}
// tan(x) for 0 <= x < 1.5 ([7/6] Pade, as awva::svf_pade)
[[nodiscard]] static inline real tan_pade(real x) {
	const real x2 = x * x;
	return x * (135135.0f + x2 * (-17325.0f + x2 * (378.0f - x2))) /
	    (135135.0f + x2 * (-62370.0f + x2 * (3150.0f - 28.0f * x2)));
}
// soft clipper: x - 4/27 x^3 on |x| <= 1.5, +-1 beyond (C1, slope 1 at 0)
[[nodiscard]] static inline real sat(real x) {
	x = clampr(x, -1.5f, 1.5f);
	return x * (1.0f - 0.148148148f * x * x);
}
// electrostatic pickup curve: tanh Pade x(27+x^2)/(27+9x^2), +-1 at |x| >= 3 (C1)
[[nodiscard]] static inline real wcurve(real x) {
	x = clampr(x, -3.0f, 3.0f);
	const real x2 = x * x;
	return x * (27.0f + x2) / (27.0f + 9.0f * x2);
}
[[nodiscard]] static inline real wslope(real x) {
	x = clampr(x, -3.0f, 3.0f);
	const real x2 = x * x;
	const real d = 27.0f + 9.0f * x2;
	return ((27.0f + 3.0f * x2) * d - (27.0f + x2) * 18.0f * x2) / (d * d);
}
// hammer contact spectrum weight of a mode at f * contact time u (smooth low-pass)
[[nodiscard]] static inline real hammer_w(real u) {
	const real u2 = u * u;
	return 1.0f / (1.0f + u2 * (4.0f + u2));
}
// level of a mode with frequency ratio relative to the reference strike, soft-limited to 3x
// (a very hard hammer cannot make the upper modes louder without bound)
[[nodiscard]] static inline real hammer_rel(real ratio, real u1) {
	const real h = hammer_w(ratio * u1) / hammer_w(ratio * U_REF);
	return 3.0f * h / (h + 2.0f);
}

static inline void reset_voice(VoiceState& s) {
	for (int k = 0; k < NM; k++) {
		s.re[k] = s.im[k] = 0.0f;
		s.cc[k] = s.ss[k] = 0.0f;
		s.a[k] = 0.0f;
	}
	s.pk = 0.0f;
	s.damp = 0.0f;
	s.fresh = 1;
	s.fade = 0;
	s.active = 0;
	s.e01 = 0.0f;
	s.mph = 0.0f;
	s.tg = 1.0f;
	s.bg = 0.0f;
	s.blp = 0.0f;
	s.hk[0] = s.hk[1] = s.hk[2] = 0.0f;
	s.xact = 0;
}

// derived master values (filters, grit); called after any parameter change
static inline void derive(Engine& e) {
	const Params& P = e.p;
	const real ft = clampr(P.tone, 200.0f, 0.4f * e.sr);
	e.tone_c = awva::svf_from_g(tan_pade(3.14159265f * ft * e.inv_sr), 0.707f);
	const real fb = clampr(P.bodyhz, 30.0f, 0.4f * e.sr);
	e.body_c = awva::svf_from_g(tan_pade(3.14159265f * fb * e.inv_sr), 0.9f);
	const real gr = clampr(P.grit, 0.0f, 1.0f);
	e.grit_L = 6.0f - 5.1f * gr; // soft clip ceiling: 6 (clean) .. 0.9 (gritty)
	e.grit_iL = 1.0f / e.grit_L;
	e.grit_b = 0.25f * gr; // asymmetry (even harmonics) grows with grit
	e.grit_sb = sat(e.grit_b);
}

// Select a preset; callable between blocks at any time. Sounding voices continue with the new
// parameters (every state stays bounded for any parameter set).
// targets of the slewed frequency-ratio values
static inline void ratio_targets(const Params& P, real& beat, real& boct, real& br, real& tr) {
	beat = clampr(P.beat, 0.0f, 1.0f);
	boct = clampr(P.bcents, 0.0f, 50.0f) * (1.0f / 1200.0f) / (1.0f + beat);
	br = clampr(P.bratio, 1.5f, 30.0f);
	tr = clampr(P.tratio, 2.0f, 40.0f);
}

// e.p, as a preset leaves it, takes effect (index: the factory preset, -1 a preset by name)
static inline void params_loaded(Engine& e, int index) {
	e.preset = index;
	derive(e);
	ratio_targets(e.p, e.sm_beat, e.sm_boct, e.sm_bratio, e.sm_tratio);
}

static inline void set_preset(Engine& e, int i) {
	if (i < 0 || i >= NUM_PRESETS) i = 0;
	e.p = preset_params(i);
	params_loaded(e, i);
}

static inline void init(Engine& e, int sample_rate, int nvoices) {
	e.sr = (real)sample_rate;
	e.inv_sr = 1.0f / e.sr;
	e.w_hz = 6.2831853f / e.sr;
	e.block_dt = (real)BLOCK / e.sr;
	e.b1 = e.b2 = e.t1 = e.t2 = e.dc = 0.0f;
	e.dc_c = 6.2831853f * 8.0f / e.sr; // 8 Hz DC blocker
	e.wph1 = 0.0f;
	e.wph2 = 0.37f;
	e.wob = 0.0f;
	e.nvoices = nvoices < MAX_VOICES ? nvoices : MAX_VOICES;
	e.g = awva::instrument_at_rest;
	for (int n = 0; n < BLOCK; n++) {
		e.out[n] = 0.0f;
		e.mix[n] = 0.0f;
	}
	for (int v = 0; v < MAX_VOICES; v++) {
		e.vc[v] = awva::note_at_rest;
		VoiceState& s = e.vs[v];
		s = VoiceState();
		reset_voice(s);
		s.note_prev = 69.0f;
		s.arm = 0;
		s.rearm = 1;
		s.held_prev = 0;
		s.vpk = 0.0f;
		s.ppk = 0.0f;
		s.ty = 0.0f;
		s.ps = 0.0f;
		s.lrng = 0x165667B1u * (uint32_t)(v + 7) + 4242u;
		s.lva = s.lhd = s.lbt = s.ldc = 1.0f;
	}
	set_preset(e, DEFAULT_PRESET);
}

// pickup values for alignment a and drive scale
struct Pick {
	real D, A, B, P0, NG, W;
};
[[nodiscard]] static inline Pick pickup_vals(const Params& P, real a, real dig_gain, real reg, real rs_reg) {
	Pick k;
	k.W = clampr(P.wurli, 0.0f, 1.0f);
	k.A = a;
	k.B = 0.9f * (a - 0.45f); // Wurlitzer bias from the same alignment
	const real D0 = clampr(P.drive, 0.05f, 8.0f) * reg;
	k.D = D0 * dig_gain;
	const real rh = 1.0f / (1.0f + a * a);
	const real slr = 2.0f * a * rh * rh; // phi'(-a), > 0.25 for a in [0.3, 1.6]
	k.P0 = rh + k.W * (wcurve(k.B) - rh);
	const real sl = slr + k.W * (wslope(k.B) - slr);
	// small-signal gain: gain * x * reg^(1/4) (lower notes a little louder, as on the real thing)
	k.NG = clampr(P.gain, 0.0f, 10.0f) * rs_reg / (D0 * rmax(sl, 0.1f));
	return k;
}

// the modes and the pickup over one block; returns the sum of the output
// H: plus the brightening harmonics of the fundamental mode z0 = r0 + i q0 (s.hk): its 2nd,
// |z0| sin 2th = 2 r0 q0 / |z0|, and its 3rd, |z0| sin 3th = q0 (3 - 4 q0^2 / |z0|^2), so their level
// follows the note's at any loudness
template <int MODE, bool H = false> // MODE 0: magnetic only, 1: electrostatic only, 2: both (morph)
[[nodiscard]] static inline real render(VoiceState& s, const Pick& p0, const Pick& p1, real* __restrict__ out) {
	real r0 = s.re[0], q0 = s.im[0], r1 = s.re[1], q1 = s.im[1];
	real r2 = s.re[2], q2 = s.im[2], r3 = s.re[3], q3 = s.im[3];
	const real c0 = s.cc[0], c1 = s.cc[1], c2 = s.cc[2], c3 = s.cc[3];
	const real s0 = s.ss[0], s1 = s.ss[1], s2 = s.ss[2], s3 = s.ss[3];
	const real ib = 1.0f / BLOCK;
	real D = p0.D, A = p0.A, B = p0.B, P0 = p0.P0, NG = p0.NG, W = p0.W;
	const real dD = (p1.D - D) * ib, dA = (p1.A - A) * ib, dB = (p1.B - B) * ib;
	const real dP0 = (p1.P0 - P0) * ib, dNG = (p1.NG - NG) * ib, dW = (p1.W - W) * ib;
	const real h2 = H ? s.hk[0] : 0.0f, h3 = H ? s.hk[1] : 0.0f, h33 = H ? s.hk[2] : 0.0f;
	real sum = 0.0f;
	for (int n = 0; n < BLOCK; n++) {
		const real t0 = c0 * r0 - s0 * q0, t1 = c1 * r1 - s1 * q1;
		const real t2 = c2 * r2 - s2 * q2, t3 = c3 * r3 - s3 * q3;
		q0 = s0 * r0 + c0 * q0;
		q1 = s1 * r1 + c1 * q1;
		q2 = s2 * r2 + c2 * q2;
		q3 = s3 * r3 + c3 * q3;
		r0 = t0;
		r1 = t1;
		r2 = t2;
		r3 = t3;
		D += dD;
		P0 += dP0;
		NG += dNG;
		const real x = (q0 + q1) + (q2 + q3);
		const real xd = D * x;
		real phi;
		if (MODE == 0) {
			A += dA;
			const real u = xd - A;
			phi = 1.0f / (1.0f + u * u);
		} else if (MODE == 1) {
			B += dB;
			phi = wcurve(xd + B);
		} else {
			A += dA;
			B += dB;
			W += dW;
			const real u = xd - A;
			const real rh = 1.0f / (1.0f + u * u);
			phi = rh + W * (wcurve(xd + B) - rh);
		}
		real y = (phi - P0) * NG;
		if (H) y += r0 * q0 * h2 + q0 * (h3 - h33 * (q0 * q0));
		out[n] = y;
		sum += y;
	}
	s.re[0] = r0;
	s.im[0] = q0;
	s.re[1] = r1;
	s.im[1] = q1;
	s.re[2] = r2;
	s.im[2] = q2;
	s.re[3] = r3;
	s.im[3] = q3;
	return sum;
}

static inline real render_any(VoiceState& s, const Pick& p0, const Pick& p1, real* out, bool h = false) {
	if (h) {
		if (p0.W <= 0.0f && p1.W <= 0.0f) return render<0, true>(s, p0, p1, out);
		if (p0.W >= 1.0f && p1.W >= 1.0f) return render<1, true>(s, p0, p1, out);
		return render<2, true>(s, p0, p1, out);
	}
	if (p0.W <= 0.0f && p1.W <= 0.0f) return render<0>(s, p0, p1, out);
	if (p0.W >= 1.0f && p1.W >= 1.0f) return render<1>(s, p0, p1, out);
	return render<2>(s, p0, p1, out);
}

[[nodiscard]] static inline Pick last_pick(const VoiceState& s) {
	Pick k = {s.pD, s.pA, s.pB, s.pP0, s.pNG, s.pW};
	return k;
}

// a voice's block into the mix with its expression gains: tremolo t (and darkening: a blend m
// towards lp, a one-pole low-pass with coefficient c), each ramped from the last block's value to
// this one's (s.tg, s.bg)
template <bool DARK>
static inline void mix_expr(VoiceState& s, const real* __restrict__ out, real* __restrict__ mix, real t1, real m1, real c) {
	const real ib = 1.0f / BLOCK;
	real t = s.tg, m = s.bg, lp = s.blp;
	const real dt = (t1 - t) * ib, dm = (m1 - m) * ib;
	for (int n = 0; n < BLOCK; n++) {
		t += dt;
		real y = out[n];
		if (DARK) {
			m += dm;
			lp += c * (y - lp);
			y += m * (lp - y);
		}
		mix[n] += t * y;
	}
	s.tg = t1;
	s.bg = m1;
	if (DARK) s.blp = fabsf(lp) > 1e-20f ? lp : 0.0f;
}

static inline void process_voice(Engine& e, int v) {
	VoiceState& s = e.vs[v];
	const Params& P = e.p;
	const awva::NoteControls c = e.vc[v];
	real* __restrict__ out = e.out;
	real* __restrict__ mix = e.mix;

	const real pres = clampr(c.pressure, 0.0f, 1.5f);
	const bool held = pres > 0.0f;
	const real vp = clampr(c.pressure_rate, -1.0f, 1.5f);
	const real note = clampr(c.pitch, 0.0f, 135.0f);
	const bool jump = fabsf(note - s.note_prev) >= 1.0f; // reassigned to a new key
	s.note_prev = note;

	// --- key events and strike arming ------------------------------------------------------------
	const bool keydown = held && (!s.held_prev || jump);
	s.held_prev = held;
	bool fire = false;
	if (keydown) {
		s.arm = ARM_BLOCKS;
		s.vpk = vp;
		s.rearm = 0;
		s.ppk = pres;
	} else if (held) {
		// a clear lift (below 60 % of the held pressure, or a fast lift) re-arms the hammer, so
		// digging in never re-strikes but a quick lift-and-press repeats the note
		s.ppk = rmax(s.ppk, pres);
		if (vp < -0.12f || pres < 0.6f * s.ppk) s.rearm = 1;
		if (s.arm > 0) {
			const bool peak_passed = s.vpk > 0.05f && vp < 0.75f * s.vpk;
			s.vpk = rmax(s.vpk, vp);
			if (--s.arm <= 0 || peak_passed) {
				fire = true;
				s.arm = 0;
			}
		} else if (s.rearm && vp > STRIKE_THR) {
			s.arm = ARM_BLOCKS;
			s.vpk = vp;
			s.rearm = 0;
			s.ppk = pres;
		}
	} else {
		if (s.arm > 0) {
			fire = true;
			s.arm = 0;
		} // a tap shorter than the arming window
		s.rearm = 1;
	}

	// --- new key on a sounding voice: fade the old note out over FADE_BLOCKS (2 ms) with its old
	// pitch, then start fresh; a strike arriving meanwhile waits for the end of the fade ----------
	if (jump && s.active && s.fade == 0) s.fade = FADE_BLOCKS;
	if (s.fade > 0) {
		const Pick pk = last_pick(s);
		render_any(s, pk, pk, out, s.xact && s.hk[0] != 0.0f);
		const int j = FADE_BLOCKS - s.fade;
		const real r = 1.0f / (FADE_BLOCKS * BLOCK);
		if (s.xact && (s.tg != 1.0f || s.bg != 0.0f)) { // the old note keeps its expression as it was
			for (int n = 0; n < BLOCK; n++) {
				const real g = 1.0f - (real)(j * BLOCK + n + 1) * r;
				out[n] *= g * g * (3.0f - 2.0f * g);
			}
			if (s.bg != 0.0f) mix_expr<true>(s, out, mix, s.tg, s.bg, s.bc);
			else mix_expr<false>(s, out, mix, s.tg, 0.0f, 0.0f);
		} else {
			for (int n = 0; n < BLOCK; n++) {
				const real g = 1.0f - (real)(j * BLOCK + n + 1) * r;
				mix[n] += out[n] * (g * g * (3.0f - 2.0f * g));
			}
		}
		if (--s.fade == 0) reset_voice(s);
		if (fire) s.arm = 1; // fire after the fade
		return;
	}
	if (jump) reset_voice(s);

	// --- block-rate control values ---------------------------------------------------------------
	const real by = clampr(c.timbre, -1.0f, 1.0f);
	if (fire && !s.active) {
		s.ty = by;
		s.ps = pres;
		s.mph = 0.0f;
	}
	s.ty += 0.08f * (by - s.ty);
	s.ps += 0.05f * (pres - s.ps);
	const real dn = note - 60.0f;
	// expression while holding: its amount, 0 at a light hold (EXPR_P0) .. 1 at full pressure; the
	// note's own vibrato (sine) and tremolo (a dip from full level, 1 - cos) both go with its square
	const bool xon = e.xon || s.xact;
	real xp = 0.0f, xp2 = 0.0f, pvib = 0.0f, ptrem = 0.0f;
	real lfo_s = 0.0f, lfo_c = 1.0f;
	if (xon) {
		xp = clampr((s.ps - EXPR_P0) * (1.0f / (1.0f - EXPR_P0)), 0.0f, 1.0f);
		xp2 = xp * xp;
		pvib = clampr(P.pvib, 0.0f, 50.0f);
		ptrem = clampr(P.ptrem, 0.0f, 1.0f);
	}
	if (pvib > 0.0f || ptrem > 0.0f) {
		s.mph += clampr(P.modhz, 0.5f, 12.0f) * e.block_dt;
		if (s.mph >= 1.0f) s.mph -= 1.0f;
		lfo_s = sin_turn(s.mph);
		lfo_c = sin_turn(s.mph < 0.75f ? s.mph + 0.25f : s.mph - 0.75f);
	}
	// life (micro-randomness): every strike draws its own small offsets (start pitch +-3 cents x
	// life, settling in ~0.1 s; velocity +-5%, hardness +-10%, bell and tick +-15%, decay +-8%,
	// alignment +-0.03); one-pole noise flicker of unit spread: pitch (~10 ms and ~300 ms, ~1 cent rms
	// at life 1), alignment (~80 ms, +-0.01). Off (life 0): the voice as without it.
	const real life = clampr(P.life, 0.0f, 1.0f);
	const bool life_on = life > 0.0f;
	real l_cents = 0.0f, l_al = 0.0f, l_va = 1.0f, l_hd = 1.0f, l_bt = 1.0f, l_dc = 1.0f;
	if (life_on) {
		uint32_t r = s.lrng;
		auto rnd = [&r]() {
			r = r * 1664525u + 1013904223u;
			return (real)(int32_t)r * 4.656613e-10f;
		};
		if (fire) {
			s.lpo = 3.0f * rnd();
			s.lva = 1.0f + 0.05f * rnd();
			s.lhd = 1.0f + 0.1f * rnd();
			s.lbt = 1.0f + 0.15f * rnd();
			s.ldc = 1.0f + 0.08f * rnd();
			s.lal = 0.03f * rnd();
		}
		const real dt = e.block_dt;
		s.lpo *= 1.0f - dt * 10.0f;
		const auto flick = [&](real& x, real tc) {
			const real k = dt / tc < 1.0f ? dt / tc : 1.0f;
			x = clampr(x + k * (1.732f * __builtin_sqrtf(2.0f / k) * rnd() - x), -3.0f, 3.0f);
		};
		flick(s.lnf, 0.01f);
		flick(s.lns, 0.3f);
		flick(s.lna, 0.08f);
		s.lrng = r;
		l_cents = life * (s.lpo + 0.8f * s.lnf + 0.6f * s.lns);
		l_al = life * (s.lal + 0.01f * s.lna);
		l_va = 1.0f + life * (s.lva - 1.0f);
		l_hd = 1.0f + life * (s.lhd - 1.0f);
		l_bt = 1.0f + life * (s.lbt - 1.0f);
		l_dc = 1.0f + life * (s.ldc - 1.0f);
	}
	real nt = life_on ? note + e.wob + 0.01f * l_cents : note + e.wob;
	if (pvib > 0.0f) nt += 0.01f * pvib * xp2 * lfo_s;
	const real f0 = 440.0f * exp2_poly((nt - 69.0f) * (1.0f / 12.0f));
	// tonebar pair: the fundamental and its partner are split around the note, weighted by their
	// levels, so the perceived pitch (the level-weighted mean) is the note itself
	const real beat = e.sm_beat, boct = e.sm_boct;
	const real ratio[NM] = {exp2_poly(-beat * boct), exp2_poly(boct), e.sm_bratio, e.sm_tratio};
	real fade[NM];
	for (int k = 0; k < NM; k++)
		fade[k] = clampr((F_HI1 - f0 * ratio[k]) * (1.0f / (F_HI1 - F_HI0)), 0.0f, 1.0f);

	// --- strike: velocity impulse into the modes ---------------------------------------------------
	if (fire) {
		if (!s.active) reset_voice(s);
		const real vel = clampr(life_on ? (s.vpk - 0.02f) * P.vsens * l_va : (s.vpk - 0.02f) * P.vsens, VEL_MIN, 1.0f);
		const real dyn = clampr(P.dyn, 0.0f, 1.0f);
		const real va = vel * ((1.0f - dyn) + dyn * vel);
		const real hard = clampr(life_on ? P.hard * l_hd : P.hard, 0.1f, 5.0f);
		const real u1 = HAMMER_C * (1.5f - vel) / hard;                       // f0 * contact time
		const real regb = clampr(exp2_poly(dn * (1.0f / 24.0f)), 0.5f, 1.8f); // more bell up high
		real amp[NM];
		amp[0] = va;
		amp[1] = va * beat;
		amp[2] = va * clampr(life_on ? P.bell * l_bt : P.bell, 0.0f, 3.0f) * regb * hammer_rel(ratio[2], u1);
		amp[3] = va * clampr(life_on ? P.tick * l_bt : P.tick, 0.0f, 3.0f) * hammer_rel(ratio[3], u1);
		// a hammer hitting a ringing tine stops part of its motion first
		const real keep = 1.0f - 0.55f * vel;
		for (int k = 0; k < NM; k++) {
			s.re[k] = s.re[k] * keep + amp[k] * fade[k];
			s.im[k] *= keep;
		}
		s.e01 = s.re[0] * s.re[0] + s.im[0] * s.im[0] + s.re[1] * s.re[1] + s.im[1] * s.im[1];
		s.pk = 1.0f;
		s.active = 1;
	}
	if (!s.active) return;

	// --- decays and rotations -------------------------------------------------------------------
	const real lift = clampr((e.g.sustain - 0.2f) * (1.0f / 0.6f), 0.0f, 1.0f);
	// damper: fully on when released, starts touching below DAMP_PRES (a slow lift damps gradually)
	const real dtarget = (1.0f - lift) * (1.0f - lift) * clampr(1.0f - pres * (1.0f / DAMP_PRES), 0.0f, 1.0f);
	s.damp += 0.1f * (dtarget - s.damp);
	if (!(s.damp > 1e-6f)) s.damp = 0.0f;
	const real kdec = exp2_poly(-dn * (1.0f / 12.0f) * clampr(P.dkey, 0.0f, 2.0f));
	const real t0 = clampr(life_on ? P.decay * l_dc : P.decay, 0.05f, 60.0f) * kdec;
	const real tb = clampr(P.bdecay, 0.02f, 10.0f) * exp2_poly(-dn * (0.8f / 12.0f));
	// prompt stage: decays with PROMPT_TAU (shorter for higher notes)
	const real ptau = PROMPT_TAU * clampr(exp2_poly(-dn * (1.0f / 24.0f)), 0.3f, 3.0f);
	s.pk *= 1.0f - e.block_dt / ptau;
	if (!(s.pk > 1e-6f)) s.pk = 0.0f;
	const real sd = DAMP_SIG * clampr(P.damper, 0.0f, 5.0f) * clampr(exp2_poly(dn * (1.0f / 30.0f)), 0.35f, 2.5f) * s.damp;
	real sig[NM];
	sig[0] = 6.9077553f / t0 + clampr(P.prompt, 0.0f, 1.0f) * PROMPT_SIG * s.pk + sd;
	sig[1] = sig[0]; // same decay: the pair's level ratio (and so the perceived pitch) stays put
	sig[2] = 6.9077553f / tb + 1.5f * sd;
	sig[3] = 6.9077553f / (0.15f * tb) + 2.0f * sd;
	// swell: pressure slows the tine's own decay (the fundamental pair's, not the prompt stage
	// after the strike, nor the bell or tick); past 30 % of it the pair swells back up, gently,
	// towards SWELL_LVL of the strike's energy
	const real swell = xon ? clampr(P.swell, 0.0f, 1.0f) : 0.0f;
	real a_lo = 0.0f;
	if (swell > 0.0f) {
		const real hold = swell * xp;
		real s0 = sig[0] - SWELL_HOLD * hold * (6.9077553f / t0);
		const real gx = clampr((hold - 0.3f) * (1.0f / 0.7f), 0.0f, 1.0f);
		if (gx > 0.0f && s.e01 > 1e-12f) {
			const real m01 = s.re[0] * s.re[0] + s.im[0] * s.im[0] + s.re[1] * s.re[1] + s.im[1] * s.im[1];
			const real room = 1.0f - m01 / (SWELL_LVL * s.e01);
			if (room > 0.0f) s0 -= SWELL_SIG * gx * room;
		}
		sig[0] = sig[1] = s0;
		a_lo = -SWELL_SIG * e.inv_sr;
	}
	for (int k = 0; k < NM; k++) {
		if (!(fade[k] > 0.0f)) { // above the band: mode off
			s.re[k] = s.im[k] = 0.0f;
			s.cc[k] = s.ss[k] = 0.0f;
			s.a[k] = 0.0f;
			continue;
		}
		const real wk = f0 * ratio[k] * e.w_hz;
		real cw, sw;
		if (wk > 1.5707963f) {
			const real x = 3.1415927f - wk;
			cw = -cos_poly(x);
			sw = sin_poly(x);
		} else {
			cw = cos_poly(wk);
			sw = sin_poly(wk);
		}
		const real gn = 1.5f - 0.5f * (cw * cw + sw * sw);
		cw *= gn;
		sw *= gn;
		const real at = clampr(sig[k] * e.inv_sr, a_lo, 0.05f);
		const real a = fire || s.fresh ? at : s.a[k] + 0.3f * (at - s.a[k]);
		s.a[k] = a;
		const real r = 1.0f + a * (-1.0f + a * (0.5f - a * (1.0f / 6.0f))); // exp(-a)
		s.cc[k] = r * cw;
		s.ss[k] = r * sw;
	}

	// --- pickup ---------------------------------------------------------------------------------
	const real a = clampr(life_on ? P.align + clampr(P.tilt, 0.0f, 1.0f) * s.ty + l_al : P.align + clampr(P.tilt, 0.0f, 1.0f) * s.ty, 0.3f, 1.6f);
	const real dg = 1.0f + DIG_MAX * clampr(P.dig, 0.0f, 1.0f) * clampr((s.ps - 0.45f) * (1.0f / 0.55f), 0.0f, 1.0f);
	const real reg = clampr(exp2_poly(-(note - 64.0f) * (1.0f / 30.0f)), 0.4f, 1.5f);
	const real rs_reg = rsqrt_fast(rsqrt_fast(reg)); // reg^(1/4)
	const Pick p1 = pickup_vals(P, a, dg, reg, rs_reg);
	const Pick p0 = s.fresh ? p1 : last_pick(s);
	s.fresh = 0;
	// brightness, timbre above 0: the fundamental mode's 2nd and 3rd harmonics, scaled to the
	// pickup's small-signal gain (gain reg^(1/4) dig), so at any level of the note
	const real bright = xon ? clampr(P.bright, 0.0f, 1.0f) : 0.0f;
	const real bup = bright * rmax(s.ty, 0.0f);
	if (xon) s.hk[0] = s.hk[1] = s.hk[2] = 0.0f; // (else they are 0: s.xact)
	if (bup > 0.0f) {
		const real m00 = s.re[0] * s.re[0] + s.im[0] * s.im[0];
		if (m00 > 1e-20f) {
			const real iz = rsqrt_fast(m00);
			const real gh = bup * clampr(P.gain, 0.0f, 10.0f) * rs_reg * dg;
			s.hk[0] = 2.0f * BRIGHT_H2 * gh * iz;
			s.hk[1] = 3.0f * BRIGHT_H3 * gh;
			s.hk[2] = 4.0f * BRIGHT_H3 * gh * iz * iz;
		}
	}
	const real sum = render_any(s, p0, p1, out, xon && s.hk[0] != 0.0f);
	s.pD = p1.D;
	s.pA = p1.A;
	s.pB = p1.B;
	s.pP0 = p1.P0;
	s.pNG = p1.NG;
	s.pW = p1.W;

	// --- guard, energy cap, gating ----------------------------------------------------------------
	real energy = 0.0f;
	for (int k = 0; k < NM; k++) {
		const real m2 = s.re[k] * s.re[k] + s.im[k] * s.im[k];
		if (m2 < 1e-24f) {
			s.re[k] = 0.0f;
			s.im[k] = 0.0f;
		} // before denormals
		energy += m2;
	}
	if (!(energy < ENERGY_BAD) || !(fabsf(sum) < 1e5f)) { // NaN, Inf or runaway: drop and reset
		reset_voice(s);
		return;
	}
	if (energy > ENERGY_CAP) {
		const real gsc = 3.4641016f * rsqrt_fast(energy); // sqrt(ENERGY_CAP / energy)
		for (int k = 0; k < NM; k++) {
			s.re[k] *= gsc;
			s.im[k] *= gsc;
		}
	}
	// tremolo, and darkening (timbre below 0: a blend towards a low-pass at 2.5 times the note,
	// 200 Hz .. 5 kHz), ramped over the block; at their 0 the plain sum
	const real m1 = bright * rmax(-s.ty, 0.0f);
	const bool dark_on = xon && (m1 > 0.0f || s.bg != 0.0f);
	const bool trem_on = xon && (ptrem > 0.0f || s.tg != 1.0f);
	if (dark_on || trem_on) {
		const real t1 = 1.0f - ptrem * xp2 * (0.5f - 0.5f * lfo_c);
		if (dark_on) {
			const real w = 6.2831853f * clampr(2.5f * f0, 200.0f, 5000.0f) * e.inv_sr;
			s.bc = w / (1.0f + w);
			mix_expr<true>(s, out, mix, t1, m1, s.bc);
		} else {
			mix_expr<false>(s, out, mix, t1, 0.0f, 0.0f);
		}
	} else {
		for (int n = 0; n < BLOCK; n++) mix[n] += out[n];
	}
	if (xon) s.xact = s.tg != 1.0f || s.bg != 0.0f || s.hk[0] != 0.0f;
	if (energy < GATE_ENERGY && s.arm == 0) reset_voice(s);
}

[[nodiscard]] static inline int active_voices(const Engine& e) {
	int n = 0;
	for (int v = 0; v < e.nvoices; v++) n += e.vs[v].active;
	return n;
}

static inline void process(Engine& e, real* __restrict__ output) {
#ifdef EP_TEST_SWITCH
	// host test: step to the next preset every EP_TEST_SWITCH blocks, while voices are sounding
	{
		static int nb = 0;
		if (++nb % EP_TEST_SWITCH == 0) set_preset(e, (e.preset + 1) % NUM_PRESETS);
	}
#endif
	// tape wobble: wow ~0.55 Hz + flutter ~6.3 Hz (semitones), shared by all voices like a tape
	const real wd = clampr(e.p.wobble, 0.0f, 100.0f) * 0.01f;
	e.wph1 += 0.55f * e.block_dt;
	if (e.wph1 >= 1.0f) e.wph1 -= 1.0f;
	e.wph2 += 6.3f * e.block_dt;
	if (e.wph2 >= 1.0f) e.wph2 -= 1.0f;
	const real wt = wd * (0.8f * sin_turn(e.wph1) + 0.2f * sin_turn(e.wph2));
	e.wob += 0.2f * (wt - e.wob); // smooth, so depth changes never jump the pitch
	if (!(fabsf(e.wob) < 2.0f)) e.wob = 0.0f;
	// ~30 ms glide of the frequency-ratio parameters; it arrives (awva::glide_value, over the
	// ranges ratio_targets clamps them to)
	{
		real tb, to, tbr, ttr;
		ratio_targets(e.p, tb, to, tbr, ttr);
		e.sm_beat = awva::glide_value(e.sm_beat, tb, 0.02f, 1.0f);
		e.sm_boct = awva::glide_value(e.sm_boct, to, 0.02f, 50.0f / 1200.0f);
		e.sm_bratio = awva::glide_value(e.sm_bratio, tbr, 0.02f, 30.0f - 1.5f);
		e.sm_tratio = awva::glide_value(e.sm_tratio, ttr, 0.02f, 40.0f - 2.0f);
	}

	e.xon = e.p.swell > 0.0f || e.p.pvib > 0.0f || e.p.ptrem > 0.0f || e.p.bright > 0.0f;
	for (int n = 0; n < BLOCK; n++) e.mix[n] = 0.0f;
	for (int v = 0; v < e.nvoices; v++) process_voice(e, v);

	// master: body EQ -> amp grit -> tone low-pass -> DC blocker -> safety ceiling
	const real body = clampr(e.p.body, -0.95f, 3.0f);
	const awva::SvfCoef bc = e.body_c, tc = e.tone_c;
	const real kb = body * bc.k; // k * v1 is the unity-peak band-pass
	const real L = e.grit_L, iL = e.grit_iL, gb = e.grit_b, gsb = e.grit_sb;
	real b1 = e.b1, b2 = e.b2, t1 = e.t1, t2 = e.t2, dc = e.dc;
	const real dcc = e.dc_c;
	for (int n = 0; n < BLOCK; n++) {
		real x = e.mix[n], v1, v2, w1, w2;
		SVF_TICK(x, b1, b2, bc, v1, v2);
		x += kb * v1;
		x = L * (sat(x * iL + gb) - gsb);
		SVF_TICK(x, t1, t2, tc, w1, w2);
		dc += dcc * (w2 - dc);
		output[n] = 4.0f * sat((w2 - dc) * (1.0f / 4.0f));
	}
	const real st = fabsf(b1) + fabsf(b2) + fabsf(t1) + fabsf(t2) + fabsf(dc);
	if (!(st < 1e4f)) { // never expected: reset the master filters and mute this block
		b1 = b2 = t1 = t2 = dc = 0.0f;
		for (int n = 0; n < BLOCK; n++) output[n] = 0.0f;
	}
	e.b1 = b1;
	e.b2 = b2;
	e.t1 = t1;
	e.t2 = t2;
	e.dc = dc;
}


// the live parameters (awva::EngineParams below), in their order
static constexpr awva::ParamDesc param_desc[NUM_PARAMS] = {
    {"hard", "hammer", 0.3f, 3.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, hard)},
    {"vsens", "hammer", 0.5f, 4.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, vsens)},
    {"dyn", "hammer", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, dyn)},
    {"decay", "tine", 0.2f, 30.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, decay)},
    {"dkey", "tine", 0.0f, 1.5f, awva::ParamKind::continuous, AWVA_TEXT(ep, dkey)},
    {"prompt", "tine", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, prompt)},
    {"bell", "tine", 0.0f, 2.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bell)},
    {"bratio", "tine", 2.0f, 16.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bratio)},
    {"bdecay", "tine", 0.05f, 5.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bdecay)},
    {"tick", "tine", 0.0f, 1.5f, awva::ParamKind::continuous, AWVA_TEXT(ep, tick)},
    {"tratio", "tine", 6.0f, 30.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, tratio)},
    {"beat", "tonebar", 0.0f, 0.5f, awva::ParamKind::continuous, AWVA_TEXT(ep, beat)},
    {"bcents", "tonebar", 0.0f, 25.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bcents)},
    {"align", "pickup", 0.3f, 1.6f, awva::ParamKind::continuous, AWVA_TEXT(ep, align)},
    {"tilt", "pickup", 0.0f, 0.6f, awva::ParamKind::continuous, AWVA_TEXT(ep, tilt)},
    {"drive", "pickup", 0.2f, 4.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, drive)},
    {"dig", "pickup", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, dig)},
    {"wurli", "pickup", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, wurli)},
    {"damper", "damper", 0.0f, 3.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, damper)},
    {"gain", "amp", 0.0f, 8.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, gain)},
    {"grit", "amp", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, grit)},
    {"tone", "amp", 800.0f, 16000.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, tone)},
    {"bodyhz", "amp", 60.0f, 4000.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bodyhz)},
    {"body", "amp", -0.9f, 2.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, body)},
    {"wobble", "mod", 0.0f, 40.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, wobble)},
    {"life", "mod", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, life)},
    {"swell", "expression", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, swell)},
    {"pvib", "expression", 0.0f, 50.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, pvib)},
    {"ptrem", "expression", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, ptrem)},
    {"modhz", "expression", 0.5f, 12.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, modhz)},
    {"bright", "expression", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(ep, bright)},
};
static constexpr real Params::*const param_members[NUM_PARAMS] = {
    &Params::hard,
    &Params::vsens,
    &Params::dyn,
    &Params::decay,
    &Params::dkey,
    &Params::prompt,
    &Params::bell,
    &Params::bratio,
    &Params::bdecay,
    &Params::tick,
    &Params::tratio,
    &Params::beat,
    &Params::bcents,
    &Params::align,
    &Params::tilt,
    &Params::drive,
    &Params::dig,
    &Params::wurli,
    &Params::damper,
    &Params::gain,
    &Params::grit,
    &Params::tone,
    &Params::bodyhz,
    &Params::body,
    &Params::wobble,
    &Params::life,
    &Params::swell,
    &Params::pvib,
    &Params::ptrem,
    &Params::modhz,
    &Params::bright,
};
} // namespace ep

// ---------------------------------------------------------------------------------------------
// Live parameters

namespace awva {
template <> struct EngineParams<ep::Engine> {
	static constexpr int count = ep::NUM_PARAMS;
	static constexpr const ParamDesc* desc(int i) { return (i >= 0 && i < ep::NUM_PARAMS) ? &ep::param_desc[i] : nullptr; }
	static float* ptr(ep::Engine& e, int i) { return (i >= 0 && i < ep::NUM_PARAMS) ? &(e.p.*ep::param_members[i]) : nullptr; }
	static void changed(ep::Engine& e, int) { ep::derive(e); }
};
} // namespace awva


// ---------------------------------------------------------------------------------------------
// The factory presets: presets/ep/NN-<name>.preset.json, the files themselves (presets/ep.inc,
// tools/presets_inc.cmake), each read at compile time; a file that isn't every parameter in range
// doesn't compile (awva/preset.h factory).

namespace ep {
#include "presets/ep.inc"
static_assert(NUM_FACTORY_PRESETS == NUM_PRESETS, "presets/ep/: a file per preset");

[[nodiscard]] static constexpr const awva::preset::Factory<NUM_PARAMS>& factory_preset(int i) {
	return awva::preset::factories<awva::EngineParams<Engine>, factory_json, NUM_PRESETS>[(i >= 0 && i < NUM_PRESETS) ? i : 0];
}

[[nodiscard]] static constexpr const char* preset_name(int i) { return factory_preset(i).name.c_str(); }

[[nodiscard]] static inline Params preset_params(int i) {
	const awva::preset::Factory<NUM_PARAMS>& f = factory_preset(i);
	Params p;
	for (int k = 0; k < NUM_PARAMS; k++) p.*(param_members[k]) = f.values[k];
	return p;
}
} // namespace ep

#endif // VOICE_EP_H_
