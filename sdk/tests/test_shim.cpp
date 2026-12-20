// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The C++ component shim (component/include/nsc/shim.h), the one an embedded host builds its own
// engine with (the firmware's strisy), on the tests' own engine (test_engines.h): the reads (the
// calls that take a const state) see what the audio thread's calls published, and it is an
// embedded host's component (no MIDI side, no preset files; load_values).
#include <cstring>
#include <memory>

#include "test_engines.h"

#include "doctest/doctest.h"
#include "nsc/shim.h"
#include "test_engines_defaults.h"

namespace {

using Shim = nsc::Shim<awva::engines::test_plain>;
const nsc_component& C = *Shim::get();

// an instance in its regions (test_plain has none but the hot one); on the heap: a stack frame
// isn't always 64-byte aligned (ASan's fake stack)
struct Instance {
	alignas(64) unsigned char hot[Shim::HOT_BYTES] = {};
	alignas(64) unsigned char none[64] = {};
	explicit Instance(int voices = 4) {
		const nsc_config cfg = {48000, 0, voices};
		REQUIRE(C.init(hot, none, none, &cfg) == 0);
	}
};

} // namespace

TEST_CASE("C++ shim: the reads see what the audio thread's calls published") {
	const auto pin = std::make_unique<Instance>(4);
	Instance& in = *pin;
	CHECK(C.voices(in.hot) == 4);
	CHECK(C.preset(in.hot) == -1);
	CHECK(C.param(in.hot, 0) == 1.0f);
	CHECK(C.param(in.hot, 1) == 0.5f);
	CHECK(C.param(in.hot, 2) == 1.0f); // (output)
	CHECK(C.param(in.hot, 3) == 0.0f);
	CHECK(C.set_param(in.hot, 0, 1.5f) == 1);
	CHECK(C.param(in.hot, 0) == 1.5f);
	CHECK(C.set_param(in.hot, 1, 9.0f) == 1);
	CHECK(C.param(in.hot, 1) == 1.0f); // (clamped)
	CHECK(C.set_param(in.hot, 2, 0.25f) == 1);
	CHECK(C.param(in.hot, 2) == 0.25f);
	CHECK(C.active_voices(in.hot) == 0);
	nsc_voice v[4] = {};
	v[0].pitch = 69.0f, v[0].pressure = 1.0f, v[0].gate = 1;
	const nsc_globals g = {};
	float out[NSC_BLOCK];
	float* const outs[1] = {out};
	C.process_voices(in.hot, v, &g, outs);
	CHECK(C.active_voices(in.hot) == 1);
}

TEST_CASE("C++ shim: an embedded host's component: no MIDI side, no preset files, a preset's values by load_values") {
	const auto pin = std::make_unique<Instance>();
	Instance& in = *pin;
	const nsc_desc& d = *C.desc;
	CHECK((d.max_events == 0 && d.max_note_ids == 0 && d.max_notes == 0));
	CHECK(C.mode(in.hot, NSC_MODE_MONO, 1) == 0);
	CHECK(C.mode(in.hot, NSC_MODE_KEEP_DENORMALS, 1) == 1);
	float out[NSC_BLOCK];
	std::memset(out, 0x7f, sizeof out);
	float* const outs[1] = {out};
	const nsc_event on = {0, 7, {0x40903c00u, 0xc0000000u, 0, 0}};
	C.process(in.hot, NSC_BLOCK, &on, 1, outs);
	for (float x : out) CHECK(x == 0.0f); // (silence)
	int32_t ids[4];
	CHECK(C.ended(in.hot, ids, 4) == 0);
	const char* file = R"({"format": "awva-preset/1", "engine": {"id": "test_plain"}, "params": {"gain": 0.75}})";
	nsc_preset_report r{};
	CHECK(C.load_preset(in.hot, file, static_cast<uint32_t>(std::strlen(file)), &r) == 0);
	CHECK(r.error != nullptr);
	char text[64];
	CHECK(C.save_preset(in.hot, "t", text, sizeof text) == 0);
	const float values[2] = {0.75f, 9.0f};
	REQUIRE(C.load_values(in.hot, values, 2) == 1);
	CHECK(C.param(in.hot, 0) == 0.75f);
	CHECK(C.param(in.hot, 1) == 1.0f);            // (clamped)
	CHECK(C.load_values(in.hot, values, 1) == 0); // (every value of the engine's, or none)
}

TEST_CASE("C++ shim: init again over an instance publishes init's sound in the same words (nothing constructed under a reader)") {
	const auto pin = std::make_unique<Instance>();
	Instance& in = *pin;
	REQUIRE(C.set_param(in.hot, 0, 1.5f) == 1);
	REQUIRE(C.set_param(in.hot, 2, 0.25f) == 1);
	const nsc_config cfg = {44100, 0, 3};
	REQUIRE(C.init(in.hot, in.none, in.none, &cfg) == 0);
	CHECK(C.param(in.hot, 0) == 1.0f); // (init's sound published, as on a fresh region)
	CHECK(C.param(in.hot, 2) == 1.0f);
	CHECK(C.voices(in.hot) == 3);
	CHECK(C.preset(in.hot) == -1);
}

TEST_CASE("C++ shim: no events and no ids as null pointers, as the Rust shim takes them") {
	const auto pin = std::make_unique<Instance>();
	Instance& in = *pin;
	float out[NSC_BLOCK];
	float* const outs[1] = {out};
	C.process(in.hot, NSC_BLOCK, nullptr, 2, outs); // (null events: none)

	CHECK(C.ended(in.hot, nullptr, 4) == 0); // (null ids: none handed out)
}
