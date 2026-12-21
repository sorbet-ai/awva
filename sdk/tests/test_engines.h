// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// Engines of the tests' own, in the voice_<name>.h shape with their traits: the C++ engine framework
// (adapter.h, params.h's text, the shim an embedded host builds its engine with)
// checked without a real engine, which are Rust now (rust/engines). They make a little sound (a
// voice's tone in tune: the contract suite plays them, sdk/CMakeLists.txt), and their regions are
// what the framework's checks need:
//   test_both   a stream and a bulk region, init writes every byte of both (init_writes_memory)
//   test_wide   the same, a smaller stream region and a larger bulk one
//   test_plain  no region; its parameters' text through AWVA_TEXT, both its heroes
#ifndef AWVA_SDK_TESTS_TEST_ENGINES_H_
#define AWVA_SDK_TESTS_TEST_ENGINES_H_

#include <cmath>
#include <cstdint>

#include "awva/adapter.h"
#include "awva/controls.h"
#include "awva/params.h"

// the parameters' text (as tools/param_text.cmake writes an engine's .inc)
#define AWVA_TEXT_test_plain_gain "Gain", "The test engine's level. Range 0 to 2.", "level"
#define AWVA_TEXT_test_plain_tone "Tone", "The test engine's brightness. Range 0 to 1.", "tone"

namespace awva_test_engines {

// a voice per note: a phase, its level following pressure; the regions' samples mixed in
template <int STREAM, int BULK> struct Engine {
	using real = float;
	static constexpr int MAX_VOICES = 10;
	struct StreamMemory {
		float s[STREAM > 0 ? STREAM : 1];
	};
	struct BulkMemory {
		float b[BULK > 0 ? BULK : 1];
	};
	awva::InstrumentControls g;
	awva::NoteControls vc[MAX_VOICES];
	int nvoices;
	StreamMemory* stream;
	BulkMemory* bulk;
	float sr;
	float gain, tone; // the live parameters
	float phase[MAX_VOICES], level[MAX_VOICES];

	static void init(Engine& e, int sample_rate, int voices) {
		e.sr = static_cast<float>(sample_rate);
		e.nvoices = voices < MAX_VOICES ? voices : MAX_VOICES;
		e.g = awva::instrument_at_rest;
		if constexpr (STREAM > 0 || BULK > 0) { // (test_plain's are parameters: the shim's init puts them at their declared defaults)
			e.gain = 1.0f;
			e.tone = 0.5f;
		}
		for (int v = 0; v < MAX_VOICES; v++) {
			e.vc[v] = awva::note_at_rest;
			e.phase[v] = 0.0f;
			e.level[v] = 0.0f;
		}
		// every byte of the regions: what init leaves over any data (init_writes_memory)
		if constexpr (STREAM > 0)
			for (int i = 0; i < STREAM; i++) e.stream->s[i] = 0.001f * static_cast<float>(i % 7);
		if constexpr (BULK > 0)
			for (int i = 0; i < BULK; i++) e.bulk->b[i] = 0.002f * static_cast<float>(i % 5);
	}
	static void process(Engine& e, float* out) {
		for (int n = 0; n < awva::BLOCK; n++) out[n] = 0.0f;
		for (int v = 0; v < e.nvoices; v++) {
			const float target = e.vc[v].pressure > 0.0f ? e.vc[v].pressure : 0.0f;
			const float inc = 440.0f * std::exp2((e.vc[v].pitch - 69.0f) / 12.0f) / e.sr; // (12-TET, A4 = 440 Hz)
			for (int n = 0; n < awva::BLOCK; n++) {
				e.level[v] += 0.01f * (target - e.level[v]);
				e.phase[v] += inc;
				e.phase[v] -= std::floor(e.phase[v]); // (any increment: a note far above the rate's too)
				float x = e.phase[v] - 0.5f;
				if constexpr (STREAM > 0) x += e.stream->s[n % STREAM];
				if constexpr (BULK > 0) x += e.bulk->b[n % BULK];
				out[n] += e.gain * e.level[v] * (x * (1.0f - e.tone) + e.tone * x * x);
			}
			if (target == 0.0f && e.level[v] < 1e-6f) e.level[v] = 0.0f;
		}
	}
	[[nodiscard]] static int active_voices(const Engine& e) {
		int k = 0;
		for (int v = 0; v < e.nvoices; v++) k += e.level[v] > 0.0f || e.vc[v].pressure > 0.0f;
		return k;
	}
};

using Both = Engine<1024, 2048>;
using Wide = Engine<512, 4096>;
using Plain = Engine<0, 0>;

inline constexpr awva::ParamDesc plain_params[] = {
    {"gain", "level", 0.0f, 2.0f, awva::ParamKind::continuous, 1.0f, AWVA_TEXT(test_plain, gain)},
    {"tone", "tone", 0.0f, 1.0f, awva::ParamKind::continuous, 0.5f, AWVA_TEXT(test_plain, tone)},
};

// the traits of each (engine.h, adapter.h)
template <class N, class S, class B, bool WRITES> struct Traits {
	using Engine = N;
	static void init(Engine& e, int sample_rate, int voices) { N::init(e, sample_rate, voices); }
	static void process(Engine& e, float* out) { N::process(e, out); }
	[[nodiscard]] static int active_voices(const Engine& e) { return N::active_voices(e); }
	using StreamMemory = S;
	using BulkMemory = B;
	static constexpr bool init_writes_memory = WRITES;
	static constexpr const char* summary = "an engine of the tests' own";
	static constexpr uint32_t inputs = awva::in_pressure;
	static constexpr int max_voices = N::MAX_VOICES;
	static constexpr float tail_seconds = 1.0f;
	static constexpr awva::Cost cost = {10.0f};
	static constexpr uint32_t led = 0x101010;
};
struct test_both : Traits<Both, Both::StreamMemory, Both::BulkMemory, true> {
	static constexpr const char* name = "test_both";
	static constexpr const char* short_name = "both";
};
struct test_wide : Traits<Wide, Wide::StreamMemory, Wide::BulkMemory, true> {
	static constexpr const char* name = "test_wide";
	static constexpr const char* short_name = "wide";
};
struct test_plain : Traits<Plain, awva::NoMemory, awva::NoMemory, false> {
	static constexpr const char* name = "test_plain";
	static constexpr const char* short_name = "plain";
	static constexpr awva::Heroes heroes = {{"gain", "tone"}};
};

} // namespace awva_test_engines

namespace awva {
// the live parameters: none but the plain engine's two (gain, tone)
template <int S, int B> struct EngineParams<awva_test_engines::Engine<S, B>> {
	static constexpr bool plain = S == 0 && B == 0;
	static constexpr int count = plain ? 2 : 0;
	static constexpr const ParamDesc* desc(int i) { return plain && i >= 0 && i < count ? &awva_test_engines::plain_params[i] : nullptr; }
	static float* ptr(awva_test_engines::Engine<S, B>& e, int i) { return plain ? (i == 0 ? &e.gain : i == 1 ? &e.tone :
		                                                                                                       nullptr) :
		                                                                          nullptr; }
	static void changed(awva_test_engines::Engine<S, B>&, int) {}
};
namespace engines {
using test_both = Adapter<awva_test_engines::test_both>;
using test_wide = Adapter<awva_test_engines::test_wide>;
using test_plain = Adapter<awva_test_engines::test_plain>;
} // namespace engines
} // namespace awva

#endif // AWVA_SDK_TESTS_TEST_ENGINES_H_
