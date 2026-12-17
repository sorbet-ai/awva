// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
/**
 * Minimal example voice engine: one sine per voice, amplitude following pressure.
 * Traits: engines/sine.h. It shows the API every voice_<name>.h provides (engine.h, adapter.h)
 * and a couple of patterns that matter on the Cortex-M7:
 * - no sinf/expf/divisions per sample: block-rate coefficients, per-sample multiply-adds
 * - no libm at all (sinf, cosf, expf, powf, tanf...): newlib on this toolchain does parts of them
 *   in software double precision, which is slow (and an embedded build may refuse it). Use
 *   polynomial approximations (dspmath.h has fastpow2 and tan0; cos/sin below).
 * - per-voice state in locals during the sample loop, plain-data Engine (it lives in the hot region)
 *
 * Held expression (live parameters, group "expression"; defaults harm 0.7, pbright 0.4, pvib 20,
 * vibhz 5.5; harm, pbright and pvib at 0: the plain sine above):
 * - harm     timbre adds harmonics: from the note's phasor (cos, sin of the phase) its 2nd to 5th
 *            harmonics by the angle-addition recursion, levels r^(n-1)/n (r = 1: a soft sawtooth),
 *            r from timbre: none at -1, harm/2 at the centre, harm at +1
 * - pbright  pressure adds to r: from a light hold (0.35) to full pressure, up to pbright
 * - pvib     the note's own vibrato from pressure: depth (cents at full pressure) with its square,
 *            at vibhz
 * The harmonics fade out below the Nyquist frequency (no aliasing), and the level is scaled by
 * 1 / (1 + r / 2) so a richer wave isn't much louder.
 */
#ifndef VOICE_SINE_H_
#define VOICE_SINE_H_

#include <math.h>
#include "controls.h"
#include "dspmath.h"
#include "params.h"
#include "param_text/sine.inc" // the parameters' text (AWVA_TEXT)

namespace sine {

using real = float;
static constexpr int BLOCK = awva::BLOCK;
// the voices (arrays sized by it): 16 unless the build says another (AWVA_VOICES_SINE)
#ifndef AWVA_VOICES_SINE
#define AWVA_VOICES_SINE 16
#endif
static constexpr int MAX_VOICES = AWVA_VOICES_SINE;
static constexpr real EXPR_P0 = 0.35f; // pressure from which pbright and pvib start (a light hold: none)
static constexpr int NH = 4;           // harmonics 2 .. 5

struct VoiceState {
	real c, s; // rotating phasor: output is s
	real amp;  // smoothed amplitude
	// expression: smoothed timbre and pressure, vibrato phase (turns), the harmonics' levels and the
	// level scale at the end of the last block
	real ty, ps, vph;
	real h[NH], norm;
};

struct Engine {
	awva::InstrumentControls g;
	awva::NoteControls vc[MAX_VOICES];
	int nvoices;
	real sr;
	real amp_coef; // one-pole smoothing per sample
	// live parameters (expression)
	real harm, pbright, pvib, vibhz;
	VoiceState vs[MAX_VOICES];
};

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
[[nodiscard]] static inline real clampr(real x, real lo, real hi) { return x < lo ? lo : (x > hi ? hi : x); }

static inline void reset_expr(VoiceState& st) {
	st.ty = st.ps = st.vph = 0.0f;
	for (int k = 0; k < NH; k++) st.h[k] = 0.0f;
	st.norm = 1.0f;
}

static inline void init(Engine& e, int sample_rate, int nvoices) {
	e.sr = (real)sample_rate;
	e.amp_coef = 1.0f / (1.0f + 0.005f * e.sr); // one-pole, about 5 ms
	e.nvoices = nvoices < MAX_VOICES ? nvoices : MAX_VOICES;
	e.g = awva::instrument_at_rest;
	// the expression's defaults (each at 0: the plain sine)
	e.harm = 0.7f;
	e.pbright = 0.4f;
	e.pvib = 20.0f;
	e.vibhz = 5.5f;
	for (int v = 0; v < e.nvoices; v++) {
		e.vc[v] = awva::note_at_rest;
		e.vs[v].c = 1.0f;
		e.vs[v].s = 0.0f;
		e.vs[v].amp = 0.0f;
		reset_expr(e.vs[v]);
	}
}

static inline void process(Engine& e, real* output) {
	for (int n = 0; n < BLOCK; n++) output[n] = 0.0f;
	const real harm = clampr(e.harm, 0.0f, 1.0f), pbright = clampr(e.pbright, 0.0f, 1.0f);
	const real pvib = clampr(e.pvib, 0.0f, 50.0f);
	const bool expr = harm > 0.0f || pbright > 0.0f || pvib > 0.0f;
	for (int v = 0; v < e.nvoices; v++) {
		const awva::NoteControls c = e.vc[v];
		VoiceState& st = e.vs[v];
		real target = c.pressure > 0.0f ? c.pressure : 0.0f;
		if (target == 0.0f && st.amp < 1e-6f) { // silent voice: skip
			if (expr) reset_expr(st);
			continue;
		}
		if (!expr) {
			// block-rate rotation coefficients for the note's frequency
			real w = 2.0f * 3.14159265f * 8.1757989f * awva::fastpow2(c.pitch * (1.0f / 12.0f)) / e.sr;
			w = w < 1.5707963f ? w : 1.5707963f; // up to SR/4
			real cw = cos_poly(w), sw = sin_poly(w);
			real cc = st.c, ss = st.s, amp = st.amp;
			const real k = e.amp_coef;
			for (int n = 0; n < BLOCK; n++) {
				real nc = cc * cw - ss * sw;
				ss = cc * sw + ss * cw;
				cc = nc;
				amp += k * (target - amp);
				output[n] += ss * amp;
			}
			// renormalize the phasor once per block against rounding drift
			real g = 1.5f - 0.5f * (cc * cc + ss * ss);
			st.c = cc * g;
			st.s = ss * g;
			st.amp = amp;
			continue;
		}

		// --- expression (block rate): smoothed timbre and pressure, the vibrato, the harmonics
		const bool fresh = st.amp < 1e-6f; // a new note: no glide from the last one's values
		const real by = clampr(c.timbre, -1.0f, 1.0f);
		st.ty = fresh ? by : st.ty + 0.15f * (by - st.ty);
		st.ps = fresh ? target : st.ps + 0.15f * (target - st.ps);
		const real xp = clampr((st.ps - EXPR_P0) * (1.0f / (1.0f - EXPR_P0)), 0.0f, 1.0f);
		const real block_dt = (real)BLOCK / e.sr;
		st.vph += clampr(e.vibhz, 1.0f, 12.0f) * block_dt;
		if (st.vph >= 1.0f) st.vph -= 1.0f;
		const real cents = pvib * xp * xp * sin_turn(st.vph);
		real w = 2.0f * 3.14159265f * 8.1757989f * awva::fastpow2((c.pitch + 0.01f * cents) * (1.0f / 12.0f)) / e.sr;
		w = w < 1.5707963f ? w : 1.5707963f; // up to SR/4
		const real cw = cos_poly(w), sw = sin_poly(w);
		// richness r: timbre (none at -1, harm at +1), plus pressure
		const real r = clampr(harm * 0.5f * (st.ty + 1.0f) + pbright * xp, 0.0f, 1.0f);
		real h1[NH];
		real rn = r;
		for (int k = 0; k < NH; k++) {
			const real n = (real)(k + 2);
			// fade the harmonic out between 0.7 and 0.9 of the Nyquist frequency
			const real band = clampr((0.9f * 3.14159265f - n * w) * (1.0f / (0.2f * 3.14159265f)), 0.0f, 1.0f);
			h1[k] = rn / n * band;
			rn *= r;
		}
		const real norm1 = 1.0f / (1.0f + 0.5f * r);
		if (fresh) {
			for (int k = 0; k < NH; k++) st.h[k] = h1[k];
			st.norm = norm1;
		}
		const real ib = 1.0f / BLOCK;
		real h2 = st.h[0], h3 = st.h[1], h4 = st.h[2], h5 = st.h[3], nm = st.norm;
		const real d2 = (h1[0] - h2) * ib, d3 = (h1[1] - h3) * ib, d4 = (h1[2] - h4) * ib, d5 = (h1[3] - h5) * ib;
		const real dn = (norm1 - nm) * ib;
		real cc = st.c, ss = st.s, amp = st.amp;
		const real k = e.amp_coef;
		for (int n = 0; n < BLOCK; n++) {
			real nc = cc * cw - ss * sw;
			ss = cc * sw + ss * cw;
			cc = nc;
			amp += k * (target - amp);
			h2 += d2;
			h3 += d3;
			h4 += d4;
			h5 += d5;
			nm += dn;
			// the harmonics by angle addition: sin/cos of 2x, 3x, 4x, 5x from those of x
			const real c2 = cc * cc - ss * ss, s2 = 2.0f * ss * cc;
			const real c3 = c2 * cc - s2 * ss, s3 = s2 * cc + c2 * ss;
			const real c4 = c3 * cc - s3 * ss, s4 = s3 * cc + c3 * ss;
			const real s5 = s4 * cc + c4 * ss;
			output[n] += (ss + h2 * s2 + h3 * s3 + h4 * s4 + h5 * s5) * (nm * amp);
		}
		for (int q = 0; q < NH; q++) st.h[q] = h1[q];
		st.norm = norm1;
		real g = 1.5f - 0.5f * (cc * cc + ss * ss);
		st.c = cc * g;
		st.s = ss * g;
		st.amp = amp;
	}
}

[[nodiscard]] static inline int active_voices(const Engine& e) {
	int n = 0;
	for (int v = 0; v < e.nvoices; v++) n += e.vs[v].amp > 1e-6f || e.vc[v].pressure > 0.0f;
	return n;
}

// the live parameters (awva::EngineParams below), in their order
static constexpr int NUM_PARAMS = 4;
static constexpr awva::ParamDesc param_desc[NUM_PARAMS] = {
    {"harm", "expression", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(sine, harm)},
    {"pbright", "expression", 0.0f, 1.0f, awva::ParamKind::continuous, AWVA_TEXT(sine, pbright)},
    {"pvib", "expression", 0.0f, 50.0f, awva::ParamKind::continuous, AWVA_TEXT(sine, pvib)},
    {"vibhz", "expression", 1.0f, 12.0f, awva::ParamKind::continuous, AWVA_TEXT(sine, vibhz)},
};

} // namespace sine

namespace awva {
template <> struct EngineParams<sine::Engine> {
	static constexpr int count = sine::NUM_PARAMS;
	static constexpr const ParamDesc* desc(int i) { return (i >= 0 && i < count) ? &sine::param_desc[i] : nullptr; }
	static float* ptr(sine::Engine& e, int i) {
		float* const p[count] = {&e.harm, &e.pbright, &e.pvib, &e.vibhz};
		return (i >= 0 && i < count) ? p[i] : nullptr;
	}
	static void changed(sine::Engine&, int) {}
};
} // namespace awva

#endif // VOICE_SINE_H_
