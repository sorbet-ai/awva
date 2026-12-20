// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The small shared units of dsp/: dspmath.h, svf.h, params.h.
#include <cmath>

#include "doctest/doctest.h"
#include "awva/dspmath.h"
#include "awva/params.h"
#include "awva/svf.h"

TEST_CASE("dspmath: fastpow2 (p >= 0, as the engines use it) and tan0 approximate exp2 and tan") {
	for (int k = 0; k <= 87; k++) {
		const float p = 0.137f * static_cast<float>(k);
		CAPTURE(p);
		CHECK(std::fabs(awva::fastpow2(p) / std::exp2(p) - 1.0f) < 1e-4f);
	}
	for (int k = 1; k < 30; k++) {
		const float a = 0.01f * static_cast<float>(k);
		CHECK(std::fabs(awva::tan0(a) / std::tan(a) - 1.0f) < 1e-3f); // (K_f0: up to ~4 kHz at 48 kHz)
	}
	CHECK(awva::rmax(1.0f, 2.0f) == 2.0f);
	CHECK(awva::rmin(1.0f, 2.0f) == 1.0f);
}

TEST_CASE("svf: unity gain at DC, -3 dB at the cutoff for Q = 0.707, Pade tan") {
	const float sr = 48000.0f, fc = 1000.0f;
	const awva::SvfCoef c = awva::svf_from_g(std::tan(3.14159265f * fc / sr), 0.70710678f);
	// DC: the lowpass settles at the input
	awva::SvfState s{0, 0};
	float v1 = 0, v2 = 0;
	for (int n = 0; n < 20000; n++) SVF_TICK(1.0f, s.ic1, s.ic2, c, v1, v2);
	CHECK(v2 == doctest::Approx(1.0f).epsilon(1e-4));
	// a sine at the cutoff: lowpass amplitude 1/sqrt(2)
	s = {0, 0};
	float peak = 0;
	for (int n = 0; n < 48000; n++) {
		SVF_TICK(std::sin(2 * 3.14159265f * fc * n / sr), s.ic1, s.ic2, c, v1, v2);
		if (n > 24000) peak = std::fmax(peak, std::fabs(v2));
	}
	CHECK(peak == doctest::Approx(0.70710678f).epsilon(2e-3));
	// the Pade coefficients are the tan coefficients (lowpass and bandpass terms)
	for (int k = 0; k < 11; k++) {
		const float f = 50.0f * std::pow(1.7f, static_cast<float>(k));
		const float x = 3.14159265f * f / sr;
		const awva::SvfCoef a = awva::svf_pade(x, 2.0f), b = awva::svf_from_g(std::tan(x), 2.0f);
		CAPTURE(f);
		CHECK(a.a == doctest::Approx(b.a).epsilon(1e-5));
		CHECK(a.ga == doctest::Approx(b.ga).epsilon(1e-5));
		CHECK(a.g2a == doctest::Approx(b.g2a).epsilon(1e-4));
	}
}

TEST_CASE("params: write_param clamps, rounds unless continuous, ignores NaN") {
	const awva::ParamDesc cont{"c", "g", -1.0f, 1.0f, awva::ParamKind::continuous, AWVA_NO_TEXT};
	const awva::ParamDesc steps{"s", "g", 0.0f, 8.0f, awva::ParamKind::steps, AWVA_NO_TEXT};
	float v = 0.5f;
	CHECK(!awva::write_param(&cont, &v, NAN));
	CHECK(v == 0.5f);
	CHECK(!awva::write_param(nullptr, &v, 0.1f));
	CHECK(!awva::write_param(&cont, nullptr, 0.1f));
	CHECK(awva::write_param(&cont, &v, 0.25f));
	CHECK(v == 0.25f);
	CHECK(awva::write_param(&cont, &v, 7.0f));
	CHECK(v == 1.0f);
	CHECK(awva::write_param(&cont, &v, -INFINITY));
	CHECK(v == -1.0f);
	CHECK(awva::write_param(&steps, &v, 2.4f));
	CHECK(v == 2.0f);
	CHECK(awva::write_param(&steps, &v, 2.6f));
	CHECK(v == 3.0f);
	CHECK(awva::write_param(&steps, &v, 100.0f));
	CHECK(v == 8.0f);
}
