// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The C++ component shim (component/include/nsc/shim.h), the one an embedded host builds its own
// engine with (the firmware's strisy), on the tests' own engine (test_engines.h): the reads (the
// calls that take a const state) see what the audio thread's calls published, from any thread, and
// save_preset() writes one moment's sound while the audio thread changes it.
#include <atomic>
#include <cstring>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "test_engines.h"

#include "doctest/doctest.h"
#include "nsc/shim.h"

namespace nsc {
namespace declared_defaults {
inline constexpr float test_plain[] = {1.0f, 0.5f}; // (gain, tone after init: test_engines.h)
}
template <> inline constexpr const float* defaults_v<awva::engines::test_plain> = declared_defaults::test_plain;
template <> inline constexpr int defaults_count_v<awva::engines::test_plain> = 2;
} // namespace nsc

namespace {

using Shim = nsc::Shim<awva::engines::test_plain>;
const nsc_component& C = *Shim::get();

// an instance in its regions (test_plain has none but the hot one); on the heap: a stack frame
// isn't always 64-byte aligned (ASan's fake stack)
struct Instance {
	alignas(64) unsigned char hot[sizeof(Shim::State)] = {};
	alignas(64) unsigned char none[64] = {};
	explicit Instance(int voices = 4) {
		const nsc_config cfg = {48000, 0, voices};
		REQUIRE(C.init(hot, none, none, &cfg) == 0);
	}
	std::string save(const char* title = "t") const {
		std::string out(8192, '\0');
		out.resize(C.save_preset(hot, title, out.data(), static_cast<uint32_t>(out.size())));
		return out;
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

TEST_CASE("C++ shim: a preset file's heroes, its own parameters only, come back in save_preset") {
	const auto pin = std::make_unique<Instance>();
	Instance& in = *pin;
	const std::string file = R"({"format": "awva-preset/1", "engine": {"id": "test_plain"}, "heroes": ["tone", "none such", "gain"],
	    "params": {"gain": 0.75, "tone": 0.25}})";
	nsc_preset_report r{};
	REQUIRE_MESSAGE(C.load_preset(in.hot, file.data(), static_cast<uint32_t>(file.size()), &r) == 1, (r.error ? r.error : ""));
	CHECK(C.param(in.hot, 0) == 0.75f);
	const std::string saved = in.save();
	CHECK(saved.find(R"("heroes": ["tone", "gain"])") != std::string::npos);
	const float values[2] = {0.5f, 0.5f};
	REQUIRE(C.load_values(in.hot, values, 2) == 1); // (the host keeps a preset's heroes: none here)
	CHECK(in.save().find("heroes") == std::string::npos);
}

TEST_CASE("C++ shim: save_preset from another thread is one moment's sound, never half of a change") {
	const auto pin = std::make_unique<Instance>();
	Instance& in = *pin;
	const float a[2] = {0.25f, 0.125f}, b[2] = {1.75f, 0.875f};
	REQUIRE(C.load_values(in.hot, a, 2) == 1);
	const std::string sa = in.save();
	REQUIRE(C.load_values(in.hot, b, 2) == 1);
	const std::string sb = in.save();
	REQUIRE(sa != sb);
	std::atomic<bool> stop{false};
	std::thread audio([&] { // the audio thread: the two sounds in turn
		for (int k = 0; !stop.load(std::memory_order_relaxed); k++) {
			(void)C.load_values(in.hot, k % 2 ? b : a, 2);
			std::this_thread::yield();
		}
	});
	int mixed = 0;
	for (int k = 0; k < 5000; k++) {
		const std::string s = in.save();
		mixed += s != sa && s != sb;
	}
	stop.store(true);
	audio.join();
	CHECK(mixed == 0);
}
