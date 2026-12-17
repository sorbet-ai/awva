// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The brass engine never takes the square root of a negative number or a NaN, and its output stays
// finite, over the trumpet's (and a full growl's) pressure range: every argument of its square roots
// (voice_brass.h fsqrt, growl_voice.h sqrtf_) seen through AWVA_SQRT_CHECK. A root of a negative
// number is a NaN, and one build's NaN is not another's (vsqrt's, or newlib's sqrtf with math errno),
// so a built-in engine and the same engine as a module would differ. Its own program: the engine here
// is built with the check, and must not meet the same engine built without it (awva_sqrt_check,
// sdk/CMakeLists.txt; with the SDK tests' doctest main, tests/main.cpp).
#include <cmath>

static long g_bad_roots = 0; // arguments that were not >= 0 (negative, or a NaN)
static float g_first_bad = 0.0f;
static long g_roots = 0;
static inline void sqrt_check(float x) {
	g_roots++;
	if (!(x >= 0.0f)) {
		if (g_bad_roots++ == 0) g_first_bad = x;
	}
}
#define AWVA_SQRT_CHECK(x) sqrt_check(x)

#include "awva/voice_brass.h"

#include "doctest/doctest.h"

namespace {

brass::BulkMemory g_bulk;
brass::Engine g_engine;

// one voice per note in turn: struck, the pressure up to 1.5 and back, timbre across its range, then
// released (lifting fast); a second voice a fifth up on every other note. Returns the non-finite
// samples.
long sweep(int rate, int preset, float growl, float rough) {
	brass::Engine& e = g_engine;
	e.bulk = &g_bulk;
	brass::init(e, rate, 10);
	brass::set_preset(e, preset);
	if (growl >= 0.0f) {
		e.p.growl = growl;
		e.p.growl_rough = rough;
	}
	const int per_note = (int)(0.6f * (float)rate) / brass::BLOCK;
	float out[brass::BLOCK];
	long nonfinite = 0;
	int k = 0;
	for (int note = 34; note <= 94; note += 5, k++) {
		for (int b = 0; b < per_note + 40; b++) {
			const float u = (float)b / (float)per_note;
			const bool held = u < 1.0f;
			const float p = held ? 1.5f * (u < 0.5f ? 2.0f * u : 2.0f - 2.0f * u) : 0.0f;
			for (int v = 0; v < 2; v++) {
				awva::NoteControls& c = e.vc[v];
				const bool on = held && (v == 0 || (k % 2) == 1);
				c.pitch = (float)(note + 7 * v);
				c.pressure = on ? p : 0.0f;
				c.pressure_rate = on ? (b == 0 ? 1.0f - 0.25f * (float)(k % 4) : 0.0f) : (b == per_note ? -0.9f : 0.0f);
				c.timbre = -1.0f + 2.0f * (u < 1.0f ? u : 1.0f);
				c.velocity = 0.8f;
				c.gate = on ? 1 : 0;
			}
			e.g.motion.accel_g = (float)(k % 3) * 1.2f; // (shake: the flutter tongue)
			brass::process(e, out);
			for (float y : out) nonfinite += std::isfinite(y) ? 0 : 1;
		}
	}
	return nonfinite;
}

} // namespace

TEST_CASE("brass: no square root of a negative number or a NaN, the output finite, over the pressure range") {
	struct Case {
		int rate, preset;
		float growl, rough;
	};
	// the trumpet as it is (its growl), with a full growl at both roughness ends, and every preset,
	// at the board's rate and the rates around it
	const Case cases[] = {
	    {48000, 0, -1.0f, 0.0f},
	    {44100, 0, -1.0f, 0.0f},
	    {96000, 0, -1.0f, 0.0f},
	    {22050, 0, -1.0f, 0.0f},
	    {48000, 0, 1.0f, 0.0f},
	    {48000, 0, 1.0f, 1.0f},
	    {48000, 1, -1.0f, 0.0f},
	    {48000, 2, -1.0f, 0.0f},
	    {48000, 3, -1.0f, 0.0f},
	    {48000, 4, -1.0f, 0.0f},
	    {48000, 5, -1.0f, 0.0f},
	    {48000, 6, -1.0f, 0.0f},
	    {48000, 7, -1.0f, 0.0f},
	    {48000, 8, -1.0f, 0.0f},
	    {48000, 8, 1.0f, 1.0f},
	};
	for (const Case& c : cases) {
		CAPTURE(c.rate);
		CAPTURE(c.preset);
		CAPTURE(c.growl);
		CAPTURE(c.rough);
		g_bad_roots = 0;
		g_roots = 0;
		const long nonfinite = sweep(c.rate, c.preset, c.growl, c.rough);
		CAPTURE(g_first_bad);
		CHECK(g_roots > 0);
		CHECK(g_bad_roots == 0);
		CHECK(nonfinite == 0);
	}
}
