// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
/**
 * growl_voice.h: the growl of the brass engine. The player sings or hums
 * while blowing: a second, irregular oscillator (the larynx) in the air supply, upstream of the
 * reed or the lips, whose nonlinearity then roughens the note's own partials.
 *
 * The glottis is a valve in series between the lungs and the mouth (one pressure state, the
 * mouth cavity). The key pressure is the lung pressure; the engine's mouth pressure (its drive) is
 * the lung pressure times the multiplier m(t) this module writes per sample, m <= 1: the voice
 * only takes pressure away, and the cavity smooths what it takes (a few ms).
 *   cavity    dr/dt = (U_g - U_r) / C, r = p_mouth / p_lung (C: a 3 ms drain through the reed)
 *   glottis   U_g = A_g sqrt(1 - r), A_g = A0 (1 - d a (1 - g)), the reed U_r = AR sqrt(r)
 *   m         r / r0 (r0: the open glottis's r, so m = 1 with no voice)
 *   g(t)      the glottal opening: a Rosenberg pulse (open quotient 0.62, the closing over 27 %
 *             of the cycle), a per pulse (shimmer), every 2nd or 3rd pulse less open in an
 *             episode (the supraglottic folds: period 2 or 3), glottal aspiration noise (white,
 *             500 Hz to 5 kHz, gated by the opening) on the opening
 *   pitch     f_v = the note x the interval (unison, a fifth or a fourth below), octave-folded
 *             into 106-212 Hz, plus a detune drawn per note (|delta| growl_detune x 0.5 .. 1.6,
 *             either sign) drifting (Ornstein-Uhlenbeck, sigma 4 Hz, 0.3 s; never within 6 Hz); a
 *             legato change glides it over 50 ms and draws the detune again
 *   jitter    the period as AR(1) noise (phi 0.5), 1 % (calm) to 4 % (full chaos) local jitter
 *   depth     d = growl x S((p - growl_from) / 0.35) (S a smoothstep; 0.05 hysteresis down) x
 *             sqrt(p / (growl_from + 0.35)) x a per-note factor (+-3 dB) x a slow random intensity
 *             (log-normal, Ornstein-Uhlenbeck, 130 ms, growl_wander dB rms) x rare dropouts (0.3
 *             a second, 60-150 ms at 0.3, 20 ms edges) x an onset burst (1 + B e^(-t / 60 ms), B =
 *             growl_attack x the strike) x the engine's scale; at most 0.9
 *   chaos     with the pressure and growl_rough: jitter 1 -> 4 %, shimmer 0.5 -> 3 dB, the share
 *             of time in period-2/3 episodes 0.1 -> 0.5 (exponential dwell, 250 ms mean; about
 *             15 % of the episode time period 3), aspiration -30 -> -10 dB; the burst raises it
 *   shake     an engine's motion input can add to S (the brass engine passes none)
 *   onset     a new note's voice starts 0-60 ms after the breath (drawn per note); on a release
 *             it fades in ~30 ms
 *   per note  the detune, the depth factor, the intensity, the onset delay and the episodes
 *             are drawn afresh
 * The engine calls growl_block() once a block for each sounding voice when its growl parameter
 * is above 0 (or the voice is still fading): with growl 0 the engine runs as without this file.
 * No libm; two square roots per sample.
 */
#ifndef AWVA_GROWL_VOICE_H_
#define AWVA_GROWL_VOICE_H_

#include <stdint.h>

#include "dspmath.h"

namespace awva::growl {

struct Params {
	float growl;    // the voice's depth (0 = none)
	float from;     // the pressure where it sets in
	float interval; // 0 unison, 1 a fifth below, 2 a fourth below (octave-folded)
	float detune;   // the mean detune, Hz
	float rough;    // how fast the chaos rises with the pressure (0 = a calm voice)
	float wander;   // the slow intensity process, dB rms
	float attack;   // the onset burst at a full strike
};

struct Voice {
	uint32_t rng;
	int held_prev, latch, on;
	float sp;            // the pressure law S, smoothed
	float dly;           // the onset delay left (s)
	float burst, bamp;   // the onset burst's envelope and amplitude B
	float base;          // the per-note depth factor
	float x;             // the intensity process (unit spread)
	float drop, drop_s;  // the dropout factor, the time left in a dropout (s)
	float fv;            // the voice's pitch, Hz (0: not yet)
	float delta, dsign;  // the detune (Hz) and its sign
	float ph;            // the glottal phase (turns)
	float ej, tj, amp;   // jitter (AR(1) state, this cycle's increment factor), this pulse's shimmer
	uint32_t pulse;      // pulses since the note
	int epi;             // the episode: 0 none, 2 or 3 (every 2nd or 3rd pulse)
	float es;            // its depth
	float nl, nh;        // the aspiration noise's band-pass states
	float r;             // the mouth / lung pressure ratio
	float d_last;        // the depth at the end of the last block
	float chan;          // the engine's flow noise factor (1: none extra; up to 3 at full growl)
};

static constexpr float A0 = 4.0f, AR = 1.0f;               // the open glottis and the reed (re the reed)
static constexpr float R0 = A0 * A0 / (A0 * A0 + AR * AR); // r with the glottis open
static constexpr float INV_R0 = (A0 * A0 + AR * AR) / (A0 * A0);
static constexpr float TP = 0.35f, TN = 0.27f; // the opening and the closing (of the cycle)

[[nodiscard]] static inline float clampf(float x, float lo, float hi) { return rmin(rmax(x, lo), hi); }

// 2^p for any p (error ~1e-4)
[[nodiscard]] static inline float exp2f_(float p) {
	p = clampf(p, -60.0f, 60.0f);
	const int wi = (int)(p + 64.0f) - 64; // floor
	const float z = p - (float)wi;
	union {
		uint32_t i;
		float f;
	} v = {static_cast<uint32_t>((1 << 23) * (p + 121.2740575f + 27.7280233f / (4.84252568f - z) - 1.49012907f * z))};
	return v.f;
}

// AWVA_SQRT_CHECK(x), if a test defines it, sees every argument (sdk/tests/test_sqrt_check.cpp)
[[nodiscard]] static inline float sqrtf_(float x) {
#ifdef AWVA_SQRT_CHECK
	AWVA_SQRT_CHECK(x);
#endif
	return __builtin_sqrtf(x);
}

// uniform in [-1, 1)
[[nodiscard]] static inline float uni(uint32_t& r) {
	r = r * 1664525u + 1013904223u;
	return (float)(int32_t)r * (1.0f / 2147483648.0f);
}
// about normal, unit spread (three uniforms)
[[nodiscard]] static inline float gauss(uint32_t& r) { return uni(r) + uni(r) + uni(r); }

// cos x for x in [0, pi]: sin(pi/2 - x)
[[nodiscard]] static inline float cos_pi(float x) {
	const float y = 1.5707963f - x, y2 = y * y;
	return y * (1.0f + y2 * (-0.16666667f + y2 * (0.0083333310f + y2 * (-0.00019840874f + y2 * 2.7525562e-6f))));
}

static inline void init(Voice& g, uint32_t seed) {
	g = Voice();
	g.rng = seed * 2654435761u + 0x5BD1E995u;
	g.base = g.drop = g.tj = g.amp = 1.0f;
	g.r = R0;
	g.chan = 1.0f;
	g.dsign = 1.0f;
	g.es = 0.4f;
}

// the voice's pitch for a note (Hz): the interval, octave-folded into 106-212 Hz
[[nodiscard]] static inline float hum_of(const Params& P, float f0) {
	const int iv = (int)clampf(P.interval + 0.5f, 0.0f, 2.0f);
	float f = clampf(f0, 20.0f, 8000.0f) * (iv == 1 ? 0.6666667f : iv == 2 ? 0.75f : 1.0f);
	while (f >= 212.0f) f *= 0.5f;
	while (f < 106.0f) f *= 2.0f;
	return f;
}

static inline void draw_detune(Voice& g, const Params& P) {
	g.dsign = uni(g.rng) < 0.0f ? -1.0f : 1.0f;
	g.delta = g.dsign * clampf(P.detune, 6.0f, 50.0f) * (1.05f + 0.55f * uni(g.rng)); // x 0.5 .. 1.6
}

// a new note (legato: a slur, the breath held)
static inline void note(Voice& g, const Params& P, float f0, float strike, bool legato) {
	draw_detune(g, P);
	if (legato) return;
	g.fv = hum_of(P, f0) + g.delta;
	g.dly = 0.03f + 0.03f * uni(g.rng); // 0 .. 60 ms
	g.base = exp2f_(0.5f * uni(g.rng));  // +-3 dB
	g.x = gauss(g.rng);
	const float st = clampf(strike, 0.0f, 1.0f);
	g.bamp = clampf(P.attack, 0.0f, 3.0f) * st;
	g.burst = st > 0.05f ? 1.0f : 0.0f;
	g.drop = 1.0f;
	g.drop_s = 0.0f;
	g.pulse = 0;
	g.epi = uni(g.rng) > 0.6f ? (uni(g.rng) > 0.7f ? 3 : 2) : 0;
	g.es = 0.4f + 0.2f * uni(g.rng);
}

// One block: the multipliers on the drive into m[0 .. n-1]; false (m untouched) when the voice
// is silent. p: the breath (key) pressure, held: the note is held, jump: the note changed (a
// slur when held), strike: the attack's strength (0 .. 1), shake: adds to the pressure law (the
// engine's motion, 0 none), f0: the note (Hz), sr: the rate,
// scale: the engine's depth (the brass engine's lips: 1).
[[nodiscard]] static inline bool block(Voice& g, const Params& P, float p, bool held, bool jump, float strike, float shake, float f0, float sr, float scale, float* m, int n) {
	if (held && !g.held_prev) note(g, P, f0, strike, false);
	else if (held && jump) note(g, P, f0, strike, true);
	g.held_prev = held;
	const float growl = clampf(P.growl, 0.0f, 1.0f);
	if (!g.on && !(growl > 0.0f && held)) return false;
	const float dt = 1.0f / sr, bdt = (float)n * dt;

	// the pressure law (hysteresis on the way down), the onset delay, the release
	const float from = clampf(P.from, 0.3f, 1.5f);
	if (p > from) g.latch = 1;
	else if (p < from - 0.05f) g.latch = 0;
	const float xs = clampf((p - from + (g.latch ? 0.05f : 0.0f)) * (1.0f / 0.35f), 0.0f, 1.0f);
	float st = held ? rmin(xs * xs * (3.0f - 2.0f * xs) + rmax(shake, 0.0f), 1.2f) : 0.0f;
	if (g.dly > 0.0f) {
		g.dly -= bdt;
		st = 0.0f;
	}
	g.sp += rmin(bdt * (st > g.sp ? 1.0f / 0.015f : 1.0f / 0.03f), 1.0f) * (st - g.sp);
	if (g.sp < 1e-6f) g.sp = 0.0f;
	// the slow intensity process, the dropouts, the burst
	{
		const float a = rmin(bdt * (1.0f / 0.13f), 1.0f);
		g.x = clampf(g.x - a * g.x + sqrtf_(2.0f * a) * gauss(g.rng), -3.5f, 3.5f);
		if (g.drop_s > 0.0f) g.drop_s -= bdt;
		else if (uni(g.rng) > 1.0f - 0.6f * bdt) g.drop_s = 0.105f + 0.045f * uni(g.rng); // 0.3 a second, 60-150 ms
		g.drop += rmin(bdt * (1.0f / 0.02f), 1.0f) * ((g.drop_s > 0.0f ? 0.3f : 1.0f) - g.drop);
		g.burst *= rmax(1.0f - bdt * (1.0f / 0.06f), 0.0f);
	}
	const float wl = clampf(P.wander, 0.0f, 6.0f) * (1.0f / 6.0206f); // dB -> octaves of level
	const float pr = sqrtf_(clampf(p, 0.0f, 2.0f) * (1.0f / (from + 0.35f)));
	const float d_t = clampf(growl * g.sp * pr * g.base * exp2f_(wl * g.x) * g.drop * (1.0f + g.bamp * g.burst) * scale, 0.0f, 0.9f);
	// the chaos: with the pressure and growl_rough, raised by the burst
	const float c = clampf(2.0f * clampf(P.rough, 0.0f, 1.0f) * (g.sp - 0.3f) * (1.0f / 0.7f) + 0.5f * g.burst * (g.bamp > 0.0f ? 1.0f : 0.0f), 0.0f, 1.0f);
	const float jit = (0.01f + 0.03f * c) * 1.25f;        // AR(1) spread for the local jitter
	const float shim = (0.5f + 2.5f * c) * (1.0f / 6.8f); // octaves of spread (/ 1.13 / 6.02 dB)
	const float share = 0.1f + 0.4f * c;
	const float nlev = exp2f_((-30.0f + 20.0f * c) * (1.0f / 6.0206f)) * 4.0f;
	g.chan = 1.0f + 2.0f * g.sp * (growl > 0.0f ? 1.0f : 0.0f);
	// the episodes: in one, leave with 1 / 250 ms; out, enter with share / (1 - share) / 250 ms
	{
		const float k = bdt * (1.0f / 0.25f);
		if (g.epi) {
			if (uni(g.rng) * 0.5f + 0.5f < k) g.epi = 0;
		} else if (uni(g.rng) * 0.5f + 0.5f < k * share / (1.0f - share)) {
			g.epi = uni(g.rng) > 0.7f ? 3 : 2;
			g.es = 0.4f + 0.2f * uni(g.rng);
		}
	}
	// the pitch: the detune drifts (never within 6 Hz), the voice glides to its note
	{
		const float a = rmin(bdt * (1.0f / 0.3f), 1.0f);
		const float mu = g.dsign * clampf(P.detune, 6.0f, 50.0f) * 1.05f;
		g.delta += a * (mu - g.delta) + 4.0f * sqrtf_(2.0f * a) * gauss(g.rng);
		if (g.dsign * g.delta < 6.0f) g.delta = g.dsign * (12.0f - g.dsign * g.delta);
		const float ft = hum_of(P, f0) + g.delta;
		if (g.fv <= 0.0f) g.fv = ft;
		g.fv += rmin(bdt * (1.0f / 0.05f), 1.0f) * (ft - g.fv);
	}
	if (d_t <= 0.0f && g.d_last <= 0.0f && g.r >= R0) { // silent: the engine runs as without it
		g.on = 0;
		return false;
	}
	const float inc = clampf(g.fv, 30.0f, 500.0f) * dt;
	const float k5 = rmin(6.2831853f * 5000.0f * dt, 1.0f), k05 = rmin(6.2831853f * 500.0f * dt, 1.0f);
	const float hc = dt * (1.0f / 0.0021f); // the cavity: h / C
	float ph = g.ph, ej = g.ej, tj = g.tj, amp = g.amp, nl = g.nl, nh = g.nh, r = g.r, d = g.d_last;
	uint32_t pulse = g.pulse, rng = g.rng;
	const float dd = (d_t - d) / (float)n;
	const int epi = g.epi;
	const float es = g.es;
	for (int i = 0; i < n; i++) {
		d += dd;
		ph += inc * tj;
		if (ph >= 1.0f) { // a new cycle (the glottis closed): its own length and strength
			ph -= (float)(int)ph;
			pulse++;
			ej = 0.5f * ej + 0.8660254f * gauss(rng);
			tj = clampf(1.0f - jit * ej, 0.8f, 1.25f);
			amp = exp2f_(shim * gauss(rng));
		}
		float gp = ph < TP ? 0.5f - 0.5f * cos_pi(ph * (3.1415927f / TP)) : ph < TP + TN ? 0.5f + 0.5f * cos_pi((ph - TP) * (3.1415927f / TN)) : 0.0f;
		if (epi && pulse % (uint32_t)epi == 0u) gp *= 1.0f - es;
		// aspiration: band-passed white noise, gated by the opening
		nl += k5 * (uni(rng) - nl);
		nh += k05 * (nl - nh);
		const float open = rmin(gp + nlev * gp * (nl - nh), 1.0f);
		const float ag = A0 * clampf(1.0f - rmin(d * amp, 0.95f) * (1.0f - open), 0.02f, 1.0f);
		r += hc * (ag * sqrtf_(rmax(1.0f - r, 0.0f)) - AR * sqrtf_(rmax(r, 0.0f)));
		r = clampf(r, 0.01f, R0);
		m[i] = rmin(r * INV_R0, 1.0f);
	}
	g.ph = ph;
	g.ej = ej;
	g.tj = tj;
	g.amp = amp;
	g.nl = nl;
	g.nh = nh;
	g.r = r;
	g.pulse = pulse;
	g.rng = rng;
	g.d_last = d_t;
	g.on = d_t > 0.0f || r < R0 * (1.0f - 1e-6f);
	if (!g.on) g.r = R0;
	return true;
}

} // namespace awva::growl

#endif // AWVA_GROWL_VOICE_H_
