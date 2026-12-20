// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The engine contract (doc/engines.md) checked on one engine: this file is compiled once per
// engine and linked to that engine's library, awva_engine_<name> (AWVA_ENGINE_ENTRY names its
// entry), so every engine gets every check without a line of its own (sdk/CMakeLists.txt).
//   info              the declaration is complete and consistent
//   profile           it fits the host profile (AWVA_HOST_PROFILE: awva_sdk/host_profile.h)
//   init              silent and idle with no input; the first note sounds
//   release           silent (< 1e-4) and idle within its declared tail after the last release
//   reset             back to silence, the preset and the live parameter values kept; afterwards
//                     it plays exactly as a fresh engine with that preset and those values
//   determinism       the same input gives the same output, bit for bit
//   independence      two instances don't share state (no globals)
//   fuzz              random playing and parameter writes, every preset: finite and bounded
//   parameters        the table is sane; writes are clamped, rounded, NaN ignored
//   heroes            every hero parameter is one of the engine's, every preset override a preset
//   text              every parameter has a label, a hover text and an icon (param_text/<engine>.json);
//                     a range the hover text states is the parameter's
//   presets           names, numbering; switching while notes sound stays finite and bounded
//   voice stealing    note jumps on held voices, instant re-strikes, every voice at once
//   inputs            an input it doesn't declare makes no difference to its output
//   cpu               a smoke check: the worst case (every voice, full pressure) runs much faster
//                     than real time on the PC
//   FTZ guard         with the host's denormal guard (nsc/no_denormals.h): finite, silent after
//                     the release, and 24-bit PCM the same as without it
// The other checks of the suite are in contract_<check>.cpp, its shared parts in contract.h, and
// all of them in docs/conformance.md.
#include <algorithm>
#include <bit>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <functional>
#include <memory>
#include <set>
#include <string>
#include <vector>

#include "awva_sdk/host_profile.h"
#include "awva_sdk/presets.h"
#include "contract.h"

// the host whose limits the suite checks (awva_sdk/host_profile.h): a host project defines its own
#ifndef AWVA_HOST_PROFILE
#define AWVA_HOST_PROFILE awva::sdk::example_profile
#endif
#include "nsc/no_denormals.h"

using namespace contract; // NOLINT(google-build-using-namespace): the suite's own helpers

// (Keys glides at 1/30 a block at 48 kHz, as it always did)
static_assert(static_cast<float>(awva::BLOCK / (0.02 * SR)) == 1.0f / 30);


TEST_CASE("info: the declaration is complete") {
	const dsp::EngineInfo& in = info();
	CAPTURE(in.name);
	REQUIRE(in.name != nullptr);
	CHECK(std::strlen(in.name) > 0);
	REQUIRE(in.summary != nullptr);
	CHECK(std::strlen(in.summary) > 10);
	CHECK(entry().header != nullptr);
	CHECK((in.channels == 1 || in.channels == 2));
	REQUIRE(in.short_name != nullptr);
	CHECK(std::strlen(in.short_name) >= 1);
	CHECK(std::strlen(in.short_name) <= 6);
	CHECK(in.led != 0); // every engine has a colour
	CHECK(in.led <= 0xffffffu);
	CHECK(in.max_voices >= 1);
	CHECK(in.cost.instr_per_voice_frame > 0.0f);
	CHECK(in.tail_seconds > 0.0f);
	CHECK(in.tail_seconds <= 30.0f);
	CHECK((in.inputs & dsp::in_pressure) != 0);
	CHECK(in.regions.hot > 0);
	CHECK(in.regions.align >= alignof(int));
	CHECK((in.regions.align & (in.regions.align - 1)) == 0); // (a power of two)
	CHECK(in.num_presets >= 0);
	CHECK(in.num_params >= 0);
	sdk::Engine e(entry());
	e.init(SR, nvoices());
	CHECK(e.voices() == nvoices());
	CHECK((in.num_presets > 0 ? e.preset() >= 0 && e.preset() < in.num_presets : e.preset() == -1));
	MESSAGE(std::string(in.name) << ": " << in.num_presets << " presets, " << in.num_params << " parameters, hot " << in.regions.hot
	                             << " B, stream " << in.regions.stream << " B, bulk " << in.regions.bulk << " B");
}

TEST_CASE("profile: the engine fits the host profile (its regions, its share of the processor)") {
	const awva::sdk::HostProfile& h = AWVA_HOST_PROFILE;
	const awva::sdk::Fit f = awva::sdk::fit(info(), h);
	MESSAGE(std::string(info().name) << " on " << h.name << ": " << 100.0 * f.cpu << " % of the processor, hot " << info().regions.hot << " of " << h.hot_max
	                                 << " B, stream " << info().regions.stream << " of " << h.stream_max << " B, bulk " << info().regions.bulk << " of " << h.bulk_max << " B");
	CHECK(f.hot);
	CHECK(f.stream);
	CHECK(f.bulk);
	CHECK(f.cpu < 1.0);
}

TEST_CASE("init: silent and idle with no input, a note sounds") {
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine e = fresh(p);
		Keys k(e.voices());
		const Stats idle = play(e, k, blocks(1.0));
		CHECK(idle.nonfinite == 0);
		CHECK(idle.peak < 2.5e-6f);
		CHECK(e.active_voices() == 0);
		k.press(0, 60, 0.7f);
		const Stats note = play(e, k, blocks(1.0));
		CHECK(note.nonfinite == 0);
		CHECK(note.peak > 2.5e-4f);
		CHECK(note.peak < peak_playing());
	}
}

TEST_CASE("release: silent and idle within the declared tail") {
	const float tail = info().tail_seconds;
	float worst = 0.0f;
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine e = fresh(p);
		Keys k(e.voices());
		const Stats s = play(e, k, blocks(1.5 + tail + 0.5), nullptr, [&](int b) { phrase(k, b); });
		CHECK(s.nonfinite == 0);
		const float silent_after = static_cast<float>(s.last_loud + 1) * dsp::BLOCK / SR - 1.5f;
		worst = std::max(worst, silent_after);
		CHECK(silent_after <= tail);
		CHECK(e.active_voices() == 0);
	}
	MESSAGE(std::string(info().name) << ": silent " << worst << " s after the last release (declared " << tail << " s)");
}

TEST_CASE("reset: back to silence, preset and parameters kept, then as fresh") {
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine e = fresh(p);
		// live edits: every parameter to a point between its value and its maximum
		std::vector<float> want;
		for (int i = 0; i < e.num_params(); i++) {
			const dsp::ParamDesc* d = e.param_desc(i);
			e.set_param(i, *e.param(i) + 0.37f * (d->max - *e.param(i)));
			want.push_back(*e.param(i));
		}
		Keys k(e.voices());
		play(e, k, blocks(0.5), nullptr, [&](int b) { phrase(k, b); });
		e.reset();
		CHECK(e.preset() == (p >= 0 ? p : -1));
		for (int i = 0; i < e.num_params(); i++) {
			CAPTURE(e.param_desc(i)->name);
			CHECK(*e.param(i) == want[static_cast<size_t>(i)]);
		}
		Keys rest(e.voices());
		const Stats quiet = play(e, rest, blocks(0.2));
		CHECK(quiet.peak < 2.5e-6f);
		CHECK(e.active_voices() == 0);
		// and from here exactly as a fresh engine with that preset and those values loaded at once
		// (no glide: nothing sounded since the reset; made after this one is done: the independence
		// of instances is a check of its own)
		Keys k1(e.voices());
		std::vector<float> a, b;
		play(e, k1, blocks(2.0), &a, [&](int n) { phrase(k1, n); });
		sdk::Engine f = fresh(p);
		f.load_params(want.data(), p);
		Keys k2(f.voices());
		play(f, k2, blocks(0.2));
		play(f, k2, blocks(2.0), &b, [&](int n) { phrase(k2, n); });
		CHECK(same_bits(a, b));
	}
}

TEST_CASE("determinism: the same input, the same output bit for bit") {
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		// (one after the other: two at once is the independence check)
		const auto once = [p]() {
			sdk::Engine e = fresh(p);
			return fuzz_render(e, 11u + static_cast<uint32_t>(p), blocks(2.0));
		};
		const std::vector<float> first = once();
		CHECK(same_bits(first, once()));
	}
}

TEST_CASE("independence: two instances share nothing") {
	const int p = presets().back();
	CAPTURE(std::string(info().name));
	// alone, one after the other
	std::vector<float> alone_a, alone_b;
	{
		sdk::Engine a = fresh(p);
		Keys ka(a.voices());
		play(a, ka, blocks(2.0), &alone_a, [&](int b) { phrase(ka, b); });
	}
	{
		sdk::Engine b = fresh(p);
		Keys kb(b.voices());
		play(b, kb, blocks(2.0), &alone_b, [&](int n) { phrase(kb, n, 5.0f); });
	}
	// interleaved, block by block
	sdk::Engine c = fresh(p), d = fresh(p);
	Keys kc(c.voices()), kd(d.voices());
	std::vector<float> both_c, both_d;
	for (int n = 0; n < blocks(2.0); n++) {
		play(c, kc, 1, &both_c, [&](int) { phrase(kc, n); });
		play(d, kd, 1, &both_d, [&](int) { phrase(kd, n, 5.0f); });
	}
	CHECK(same_bits(alone_a, both_c));
	CHECK(same_bits(alone_b, both_d));
}

TEST_CASE("fuzz: random playing and parameter writes stay finite and bounded") {
	const dsp::Conformance& c = info().conformance;
	if (c.fuzz_peak != dsp::Conformance{}.fuzz_peak) { // a declared bound: measured, with its reason
		CHECK_MESSAGE(c.fuzz_peak_why != nullptr, name() << " declares fuzz_peak " << c.fuzz_peak << " without a why");
		MESSAGE(name() << ": fuzz_peak " << c.fuzz_peak << " (" << std::string(c.fuzz_peak_why ? c.fuzz_peak_why : "no reason given") << ")");
	}
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine e = fresh(p);
		Stats s;
		fuzz_render(e, 1u + static_cast<uint32_t>(p + 1), blocks(4.0), &s);
		CHECK(s.nonfinite == 0);
		CHECK(s.peak <= peak_fuzz());
	}
}

TEST_CASE("parameters: a sane table, writes clamp, round and ignore NaN") {
	sdk::Engine e = fresh(presets().front());
	const int n = e.num_params();
	CHECK(e.param_desc(n) == nullptr);
	CHECK(e.param_desc(-1) == nullptr);
	std::set<std::string> names;
	for (int i = 0; i < n; i++) {
		const dsp::ParamDesc* d = e.param_desc(i);
		CAPTURE(std::string(info().name));
		CAPTURE(i);
		REQUIRE(d != nullptr);
		REQUIRE(d->name != nullptr);
		CAPTURE(d->name);
		CHECK(std::strlen(d->name) > 0);
		CHECK(d->group != nullptr);
		CHECK(names.insert(d->name).second); // unique
		CHECK(std::isfinite(d->min));
		CHECK(std::isfinite(d->max));
		CHECK(d->min <= d->max);
		CHECK(static_cast<int>(d->kind) <= 2);
		if (d->kind != dsp::ParamKind::continuous) {
			CHECK(d->min == std::round(d->min));
			CHECK(d->max == std::round(d->max));
		}
		REQUIRE(e.param(i) != nullptr);
		const float v0 = *e.param(i);
		CHECK(!e.set_param(i, NAN));
		CHECK(*e.param(i) == v0);
		CHECK(e.set_param(i, d->max + 1000.0f));
		CHECK(*e.param(i) == d->max);
		CHECK(e.set_param(i, d->min - 1000.0f));
		CHECK(*e.param(i) == d->min);
		if (d->kind != dsp::ParamKind::continuous && d->max - d->min >= 1.0f) {
			CHECK(e.set_param(i, d->min + 0.6f));
			CHECK(*e.param(i) == d->min + 1.0f);
		}
		e.set_param(i, v0);
	}
	// every preset's values are inside the ranges
	for (int p : presets()) {
		sdk::Engine f = fresh(p);
		for (int i = 0; i < n; i++) {
			const dsp::ParamDesc* d = f.param_desc(i);
			CAPTURE(p);
			CAPTURE(d->name);
			CHECK(*f.param(i) >= d->min);
			CHECK(*f.param(i) <= d->max);
		}
	}
}

// A parameter taken to its extremes and written back to its default must read back exactly and
// sound as if it was never touched (a default outside its declared range is clamped by the write
// rule and can't come back; a glide that stops short or a coefficient that latches is heard).
// The excursion happens in silence, the engine processing (its parameter glides run), then both
// instances play the same phrase. First and last preset (the range check above covers them all).
//
// The rate of a free-running oscillator is not held to the sound check (its readback is): the
// oscillator's phase is the integral of its rate, so an excursion leaves it shifted for good, as a
// vibraphone motor that ran faster for a moment stays ahead. That is the instrument's memory, not
// a stuck state: tests/test_modal_tremrate.cpp shows it is the only difference (with the phase
// copied back the phrase is the untouched one, bit for bit). Rates whose oscillator the phrase
// doesn't hear (a vibrato at depth 0) pass either way and need no entry.
[[nodiscard]] bool free_running_rate(const char* param) {
	const std::string e = info().name, p = param;
	return e == "modal" && p == "tremrate"; // the motor tremolo (its phase: trem_phase)
}

TEST_CASE("parameters: to the extremes and back to the default, the sound as untouched") {
	const std::vector<int> ps = presets();
	for (int p : {ps.front(), ps.back()}) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		constexpr int quiet = 600; // blocks of silence before the phrase (0.4 s: glides settle)
		std::vector<float> ref;
		{
			sdk::Engine a = fresh(p);
			Keys k(a.voices());
			play(a, k, quiet);
			play(a, k, blocks(1.0), &ref, [&](int b) { phrase(k, b); });
		}
		double eref = 0.0;
		for (float x : ref) eref += static_cast<double>(x) * x;
		REQUIRE(eref > 0.0);
		sdk::Engine probe = fresh(p);
		for (int i = 0; i < probe.num_params(); i++) {
			const dsp::ParamDesc* d = probe.param_desc(i);
			CAPTURE(std::string(d->name));
			sdk::Engine b = fresh(p);
			Keys k(b.voices());
			const float v0 = *b.param(i);
			b.set_param(i, d->max);
			play(b, k, 40);
			b.set_param(i, d->min);
			play(b, k, 40);
			b.set_param(i, v0);
			CHECK(*b.param(i) == v0);
			if (free_running_rate(d->name)) continue;
			play(b, k, quiet - 80);
			std::vector<float> out;
			play(b, k, blocks(1.0), &out, [&](int n) { phrase(k, n); });
			REQUIRE(out.size() == ref.size());
			double ediff = 0.0;
			for (size_t j = 0; j < out.size(); j++) ediff += (static_cast<double>(out[j]) - ref[j]) * (out[j] - ref[j]);
			const double db = 10.0 * std::log10(ediff / eref + 1e-30);
			CAPTURE(db);
			CHECK(db < -60.0);
		}
	}
}

namespace {

// --- sound presets as files (awva/preset.h, presets/<engine>/*.preset.json) ------------------------

// the factory preset file of preset i (presets/<engine>/<NN>-<name>.preset.json), "" if none
std::string preset_file(int i) {
	char nn[8];
	std::snprintf(nn, sizeof nn, "%02d-", i);
	const std::filesystem::path d = std::filesystem::path(AWVA_PRESETS_DIR) / info().name;
	if (!std::filesystem::is_directory(d)) return "";
	for (const auto& f : std::filesystem::directory_iterator(d)) {
		const std::string n = f.path().filename().string();
		if (n.rfind(nn, 0) == 0 && n.size() > 12 && n.substr(n.size() - 12) == ".preset.json") {
			std::ifstream in(f.path(), std::ios::binary);
			std::stringstream ss;
			ss << in.rdbuf();
			return ss.str();
		}
	}
	return "";
}

// the phrase from a quiet start (the parameters' glides settled)
std::vector<float> render_phrase(sdk::Engine& e) {
	Keys k(e.voices());
	std::vector<float> out;
	play(e, k, 100, &out);
	play(e, k, blocks(1.0), &out, [&](int b) { phrase(k, b); });
	return out;
}

bool same_floats(const std::vector<float>& a, const std::vector<float>& b) {
	return a.size() == b.size() && std::memcmp(a.data(), b.data(), a.size() * sizeof(float)) == 0;
}

} // namespace

// The factory presets are data: each engine's presets/<engine>/<NN>-<name>.preset.json is its
// preset NN by name. Loaded by name onto an engine (sdk::load_preset_json: preset.h resolve, the
// engine's load_params) it is exact, every parameter reads back as set_preset(NN) leaves it, and
// the engine plays bit for bit as with set_preset(NN). A preset that set state no parameter holds
// would fail here (that state belongs in a parameter: wind's instrument, modal's model).
TEST_CASE("presets: each factory preset is its file, by name, bit for bit") {
	if (info().num_presets <= 0 || info().num_params <= 0) return;
	for (int i = 0; i < info().num_presets; i++) {
		CAPTURE(std::string(info().name));
		CAPTURE(i);
		const std::string json = preset_file(i);
		REQUIRE_MESSAGE(!json.empty(), "no presets/" << info().name << "/" << i << "-*.preset.json (awva_presets export presets)");
		sdk::Engine a = fresh(i);
		sdk::Engine b = fresh(presets().front());
		const sdk::PresetReport r = sdk::load_preset_json(b, json);
		REQUIRE(r.loaded);
		CHECK(r.exact);
		CHECK(r.clamped.empty());
		CHECK(r.skipped.empty());
		CHECK(r.missing.empty());
		for (int p = 0; p < a.num_params(); p++) {
			CAPTURE(std::string(a.param_desc(p)->name));
			CHECK(std::bit_cast<uint32_t>(*a.param(p)) == std::bit_cast<uint32_t>(*b.param(p)));
		}
		CHECK(same_floats(render_phrase(a), render_phrase(b)));
		// the title is the preset's name; the heroes are the engine's for it (engines/<name>.h)
		auto p = std::make_unique<awva::preset::Preset>();
		REQUIRE(sdk::from_json(json, *p));
		CHECK(p->title == a.preset_name(i));
		int nh = 0;
		for (const char* h : a.heroes().name) {
			if (!h) continue;
			REQUIRE(nh < p->num_heroes);
			CHECK(p->heroes[nh++] == h);
		}
		CHECK(nh == p->num_heroes);
	}
}

// What an engine saves, it loads: the values of a played-with engine, saved as a preset, written
// as JSON, read and loaded onto a fresh engine, are bit for bit the same and so is the sound.
TEST_CASE("presets: saved, written, read and loaded again, the same values and sound") {
	if (info().num_params <= 0) return;
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine a = fresh(p);
		Rng rng{0x5eedu + static_cast<uint32_t>(p + 7)};
		for (int i = 0; i < a.num_params(); i++) {
			const dsp::ParamDesc* d = a.param_desc(i);
			if (rng.next() < 0.5f) a.set_param(i, rng.range(d->min, d->max));
		}
		const std::string json = sdk::to_json(sdk::save_preset(a, "test", "a saved preset"));
		REQUIRE(!json.empty());
		sdk::Engine b = fresh(presets().front());
		const sdk::PresetReport r = sdk::load_preset_json(b, json);
		REQUIRE(r.loaded);
		CHECK(r.exact);
		for (int i = 0; i < a.num_params(); i++) {
			CAPTURE(std::string(a.param_desc(i)->name));
			CHECK(std::bit_cast<uint32_t>(*a.param(i)) == std::bit_cast<uint32_t>(*b.param(i)));
		}
		// both from the same values as presets: the same sound
		sdk::Engine c = fresh(presets().front());
		REQUIRE(sdk::load_preset_json(c, json).loaded);
		CHECK(same_floats(render_phrase(b), render_phrase(c)));
	}
}

// the names of a hero list: up to MAX_HEROES, no gaps, distinct, each a parameter of the engine
void check_heroes(const sdk::Engine& e, const dsp::Heroes& h) {
	std::set<std::string> seen;
	bool ended = false;
	for (const char* n : h.name) {
		if (!n) {
			ended = true;
			continue;
		}
		CAPTURE(std::string(n));
		CHECK(!ended); // (no gaps)
		CHECK(seen.insert(n).second);
		bool found = false;
		for (int i = 0; i < e.num_params(); i++) found |= std::strcmp(e.param_desc(i)->name, n) == 0;
		CHECK(found);
	}
	if (e.num_params() > 0) CHECK(!seen.empty());
}

TEST_CASE("heroes: every hero is a live parameter of the engine, overrides name presets") {
	CAPTURE(std::string(info().name));
	sdk::Engine e = fresh(-1);
	check_heroes(e, info().heroes);
	for (int i = 0; i < info().num_preset_heroes; i++) {
		const dsp::PresetHeroes& ph = info().preset_heroes[i];
		REQUIRE(ph.preset != nullptr);
		CAPTURE(std::string(ph.preset));
		bool found = false;
		for (int p = 0; p < info().num_presets; p++) found |= std::strcmp(e.preset_name(p), ph.preset) == 0;
		CHECK(found);
		check_heroes(e, ph.heroes);
	}
	// what a host reads: the current preset's list
	for (int p : presets()) {
		sdk::Engine f = fresh(p);
		CHECK(&f.heroes() == &dsp::heroes_of(info(), p >= 0 ? f.preset_name(p) : nullptr));
	}
}

#if AWVA_PARAM_TEXT
// the range a hover text ends with ("... Range 0 to 4 Hz.", "Range steps 0 to 5.", "Range off or on.")
// as the parameter has it; true when it has none
[[nodiscard]] static bool range_stated_is(const dsp::ParamDesc& d) {
	const std::string h = d.hover;
	const size_t at = h.rfind(" Range ");
	if (at == std::string::npos) return true;
	const char* s = h.c_str() + at + 7;
	if (std::strncmp(s, "off or on", 9) == 0) return d.kind == dsp::ParamKind::toggle && d.min == 0.0f && d.max == 1.0f;
	if (std::strncmp(s, "steps ", 6) == 0) {
		if (d.kind != dsp::ParamKind::steps) return false;
		s += 6;
	}
	char* end = nullptr;
	const float lo = std::strtof(s, &end);
	if (end == s || std::strncmp(end, " to ", 4) != 0) return false;
	s = end + 4;
	const float hi = std::strtof(s, &end);
	return end != s && lo == d.min && hi == d.max;
}

TEST_CASE("text: every parameter has a label, a hover text and an icon, and the range it states") {
	CAPTURE(std::string(info().name));
	sdk::Engine e = fresh(-1);
	for (int i = 0; i < e.num_params(); i++) {
		const dsp::ParamDesc* d = e.param_desc(i);
		CAPTURE(std::string(d->name));
		REQUIRE(d->label != nullptr);
		REQUIRE(d->hover != nullptr);
		REQUIRE(d->icon != nullptr);
		CHECK(std::strlen(d->label) > 0);
		CHECK(std::strlen(d->hover) > 0);
		// a concept, or concept+modifier: lower case, digits and '-' (assets/icons, docs/icons.md)
		const std::string icon = d->icon;
		CHECK(!icon.empty());
		CHECK(icon.find_first_not_of("abcdefghijklmnopqrstuvwxyz0123456789-+") == std::string::npos);
		CHECK(std::count(icon.begin(), icon.end(), '+') <= 1);
		CHECK(icon.front() != '+');
		CHECK(icon.back() != '+');
		CAPTURE(std::string(d->hover));
		CHECK(range_stated_is(*d));
	}
}
#endif

TEST_CASE("presets: names and numbering, switching while notes sound") {
	const int np = info().num_presets;
	sdk::Engine e = fresh(-1);
	std::set<std::string> names;
	for (int i = 0; i < np; i++) {
		CAPTURE(i);
		REQUIRE(e.preset_name(i) != nullptr);
		CHECK(std::strlen(e.preset_name(i)) > 0);
		CHECK(names.insert(e.preset_name(i)).second);
		e.set_preset(i);
		CHECK(e.preset() == i);
	}
	CHECK(e.preset_name(np) == nullptr);
	CHECK(e.preset_name(-1) == nullptr);
	if (np == 0) return;
	// a chord held while the presets go round, twice, every 0.1 s
	Keys k(e.voices());
	int next = 0;
	const Stats s = play(e, k, blocks(0.2 * np + 1.0), nullptr, [&](int b) {
		phrase(k, b % blocks(1.4));
		if (b % blocks(0.1) == 0) e.set_preset(next++ % np);
	});
	CAPTURE(std::string(info().name));
	CHECK(s.nonfinite == 0);
	CHECK(s.peak <= peak_fuzz());
}

TEST_CASE("voice stealing: note jumps, instant re-strikes, every voice at once") {
	const float tail = info().tail_seconds;
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		sdk::Engine e = fresh(p);
		const int nv = e.voices();
		Keys k(nv);
		const Stats s = play(e, k, blocks(4.0 + tail + 0.5), nullptr, [&](int b) {
			const double t = static_cast<double>(b) * dsp::BLOCK / SR;
			if (t < 1.0) { // a held voice jumps every 0.1 s across the range, never released
				if (b % blocks(0.1) == 0) k.press(0, static_cast<float>(20 + (b / blocks(0.1) * 37) % 91), 0.7f);
			} else if (t < 2.0) { // every voice: 30 ms notes, re-struck one block after the release at a new pitch
				k.release(0);
				const int phase = b % blocks(0.03);
				for (int v = 0; v < nv; v++) {
					NoteControls& c = k.vc[static_cast<size_t>(v)];
					if (phase == 0) {
						c.pressure = 0.0f; // released at once
						c.pressure_rate = -0.8f;
						k.target[static_cast<size_t>(v)] = 0.0f;
					} else if (phase == 1) {
						c.pitch = static_cast<float>(30 + (v * 7 + b) % 70);
						c.pressure = 0.9f; // struck at once
						c.pressure_rate = 1.0f;
						k.target[static_cast<size_t>(v)] = 0.9f;
					}
				}
			} else if (t < 4.0) { // every voice at full pressure, a cluster, then all released
				if (b == blocks(2.0))
					for (int v = 0; v < nv; v++) k.press(v, static_cast<float>(40 + 5 * v), 1.2f);
				if (b == blocks(3.5)) k.release_all();
			}
		});
		CHECK(s.nonfinite == 0);
		CHECK(s.peak <= peak_playing());
		const float silent_after = static_cast<float>(s.last_loud + 1) * dsp::BLOCK / SR - 3.5f;
		CHECK(silent_after <= tail + 0.1f);
		CHECK(e.active_voices() == 0);
	}
}

// The inputs' probes: each modulates one input of the phrase (the contract's inputs checks)
struct Probe {
	uint32_t bit;
	const char* name;
	std::function<void(Keys&, int)> modulate;
};
const std::vector<Probe>& input_probes() {
	static const auto t_of = [](int b) { return static_cast<double>(b) * dsp::BLOCK / SR; };
	static const std::vector<Probe> probes = {
	    {dsp::in_pressure_rate, "pressure rate", [](Keys& k, int) { for (NoteControls& c : k.vc) c.pressure_rate = 0.0f; }},
	    {dsp::in_timbre, "timbre", [](Keys& k, int b) { for (NoteControls& c : k.vc) c.timbre = static_cast<float>(0.9 * std::sin(2 * M_PI * 2 * t_of(b))); }},
	    {dsp::in_velocity, "velocity", [](Keys& k, int b) { for (NoteControls& c : k.vc) c.velocity = static_cast<float>(0.5 + 0.5 * std::sin(2 * M_PI * 3 * t_of(b))); }},
	    {dsp::in_release, "release", [](Keys& k, int b) { for (NoteControls& c : k.vc) c.release = static_cast<float>(0.5 + 0.5 * std::sin(2 * M_PI * 4 * t_of(b))); }},
	    {dsp::in_accel, "acceleration", [](Keys& k, int b) { const double s = std::sin(2 * M_PI * 3 * t_of(b)); k.g.motion.accel_g = static_cast<float>(1 + 2.5 * s * s); }},
	    {dsp::in_spin, "spin", [](Keys& k, int b) {
		     k.g.motion.spin[0] = static_cast<float>(0.8 * std::sin(2 * M_PI * 0.9 * t_of(b)));
		     k.g.motion.spin[1] = static_cast<float>(0.8 * std::sin(2 * M_PI * 1.3 * t_of(b) + 1));
		     k.g.motion.spin[2] = static_cast<float>(0.8 * std::sin(2 * M_PI * 1.7 * t_of(b) + 2));
	     }},
	    {dsp::in_sustain, "sustain", [](Keys& k, int) { k.g.sustain = 1.0f; }},
	};
	return probes;
}

// the phrase played plain, and with one input modulated: are they the same, bit for bit?
bool input_makes_no_difference(int p, const Probe& pr) {
	std::vector<float> plain, modulated;
	{
		sdk::Engine a = fresh(p);
		Keys ka(a.voices());
		play(a, ka, blocks(2.5), &plain, [&](int n) { phrase(ka, n); });
	}
	sdk::Engine b = fresh(p);
	Keys kb(b.voices());
	play(b, kb, blocks(2.5), &modulated, [&](int n) {
		phrase(kb, n);
		pr.modulate(kb, n);
	});
	return same_bits(plain, modulated);
}

TEST_CASE("inputs: an input the engine doesn't declare makes no difference") {
	for (const Probe& pr : input_probes()) {
		if (info().inputs & pr.bit) continue;
		for (int p : presets()) {
			CAPTURE(std::string(info().name));
			CAPTURE(std::string(pr.name));
			CAPTURE(p);
			CHECK(input_makes_no_difference(p, pr));
		}
	}
}

// Declared inputs that the phrase can't show, by engine: each with its reason. Keep it short; an
// input an engine doesn't read is not declared.
struct InputExemption {
	const char* engine;
	uint32_t bit;
	const char* why;
};
constexpr InputExemption input_exemptions[] = {
    {"", 0, ""}, // (none: every engine's declared inputs count in some preset; this entry matches no engine)
};

TEST_CASE("inputs: an input the engine declares changes its sound in at least one preset") {
	for (const Probe& pr : input_probes()) {
		if (!(info().inputs & pr.bit)) continue;
		bool exempt = false;
		for (const InputExemption& x : input_exemptions)
			if (x.bit == pr.bit && std::string(x.engine) == info().name) exempt = true;
		if (exempt) continue;
		bool moves = false;
		for (int p : presets())
			if (!input_makes_no_difference(p, pr)) {
				moves = true;
				break;
			}
		CAPTURE(std::string(info().name));
		CAPTURE(std::string(pr.name));
		CHECK(moves);
	}
}
TEST_CASE("cpu: the worst case runs much faster than real time on the PC") {
	sdk::Engine e = fresh(presets().back());
	Keys k(e.voices());
	for (int v = 0; v < e.voices(); v++) k.press(v, static_cast<float>(36 + 4 * v), 1.0f);
	const auto t0 = std::chrono::steady_clock::now();
	const Stats s = play(e, k, blocks(2.0), nullptr, [&](int b) { phrase(k, b % blocks(1.4)); });
	const double host = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
	const double rt = host / 2.0;
	MESSAGE(std::string(info().name) << ": " << e.voices() << " voices at full pressure: " << 100.0 * rt << " % of real time on this PC (declared: "
	                                 << info().cost.instr_per_voice_frame << " instructions a voice and frame on the reference)");
	CHECK(s.nonfinite == 0);
#ifndef __SANITIZE_ADDRESS__
	CHECK(rt < 0.5); // (no timing under the sanitizers)
#endif
}

namespace {

// The host's FTZ guard (component/include/nsc/no_denormals.h: the component runs process() with
// subnormals flushed): the same playing with and without it. Notes being played (strikes, slurs,
// pressures to 1.5, timbre, shake, pedal, staccato) for 4 s, then everything released (8 s, or the
// declared tail and a second), where decaying states reach the subnormal range.
struct GuardRender {
	std::vector<float> out;
	int playing_samples = 0;
};
GuardRender guard_render(int preset, bool guarded) {
	sdk::Engine e = fresh(preset);
	const int nv = e.voices();
	std::vector<NoteControls> vc(static_cast<size_t>(nv), dsp::note_at_rest);
	InstrumentControls g = dsp::instrument_at_rest;
	std::vector<float> target(static_cast<size_t>(nv), 0.0f), rate(static_cast<size_t>(nv), 0.0f);
	uint32_t rng = 0x9e3779b9u + static_cast<uint32_t>(preset + 1);
	const auto u = [&rng]() {
		rng = rng * 1664525u + 1013904223u;
		return static_cast<float>(rng >> 8) * (1.0f / 16777216.0f);
	};
	GuardRender r;
	const int playing = blocks(4.0), total = playing + blocks(std::max(8.0, info().tail_seconds + 1.0));
	r.playing_samples = playing * dsp::BLOCK;
	r.out.reserve(static_cast<size_t>(total) * dsp::BLOCK);
	for (int b = 0; b < total; b++) {
		const double t = static_cast<double>(b) * dsp::BLOCK / SR;
		for (int i = 0; i < nv; i++) {
			NoteControls& c = vc[static_cast<size_t>(i)];
			float& tg = target[static_cast<size_t>(i)];
			float& rt = rate[static_cast<size_t>(i)];
			if (b < playing) {
				if (u() < 0.02f || b == 0) { // a new event on this voice
					const float x = u();
					if (x < 0.15f) tg = 0.0f;
					else {
						if (c.pressure == 0.0f || x < 0.5f) c.pitch = 24.0f + 84.0f * u();
						tg = 1.5f * u();
					}
					rt = u() < 0.4f ? 10.0f : 0.002f + 0.2f * u(); // a strike in one block, or a slope
				}
				if (b > playing - blocks(0.6) && b % 8 == 0) tg = tg > 0.0f ? 0.0f : 1.0f; // staccato
				(void)u();                                                                 // (the draw a second per-note controller took: the same phrase as before)
				c.timbre = std::clamp(c.timbre + 0.2f * (u() - 0.5f), -1.0f, 1.0f);
			} else {
				tg = 0.0f;
				rt = 0.01f;
			}
			const float before = c.pressure, d = tg - c.pressure;
			c.pressure = std::max(0.0f, std::fabs(d) <= rt ? tg : c.pressure + (d > 0 ? rt : -rt));
			c.pressure_rate = std::clamp((c.pressure - before) * (static_cast<float>(SR) / dsp::BLOCK) * 0.0125f, -1.0f, 1.0f);
			gate_of(c);
		}
		if (b < playing) {
			const double s = std::sin(2.0 * 3.14159265358979 * 6.0 * t);
			g.motion.accel_g = static_cast<float>(t > 2.0 ? 1.0 + 1.5 * s * s : 1.0);
			g.sustain = static_cast<float>(0.5 + 0.5 * std::sin(0.7 * t));
		} else {
			g = dsp::instrument_at_rest;
		}
		float out[dsp::BLOCK];
		float* const o[1] = {out};
		if (guarded) {
			const nsc::ScopedNoDenormals nd;
			e.process(vc.data(), g, o);
		} else {
			e.process(vc.data(), g, o);
		}
		r.out.insert(r.out.end(), out, out + dsp::BLOCK);
	}
	return r;
}

// a sample as a 24-bit PCM file or DAC gets it (the deepest output a host gives)
int32_t pcm24(float x) {
	const double c = std::clamp(static_cast<double>(x), -1.0, 1.0 - 1.0 / 8388608.0);
	return static_cast<int32_t>(std::lrint(c * 8388608.0));
}

} // namespace

TEST_CASE("the host's FTZ guard: finite, silent after the release, the same in 24-bit PCM") {
	for (int p : presets()) {
		CAPTURE(std::string(info().name));
		CAPTURE(p);
		const GuardRender ieee = guard_render(p, false), ftz = guard_render(p, true);
		REQUIRE(ieee.out.size() == ftz.out.size());
		const size_t quiet = static_cast<size_t>(ieee.playing_samples) + static_cast<size_t>(blocks(info().tail_seconds + 0.2)) * dsp::BLOCK; // (the release takes up to 0.1 s)
		long nonfinite = 0, loud_after = 0, pcm = 0, changed = 0;
		double max_diff = 0.0;
		for (size_t i = 0; i < ftz.out.size(); i++) {
			const float a = ieee.out[i], b = ftz.out[i];
			if (!std::isfinite(b)) nonfinite++;
			if (i >= quiet && std::fabs(b) > SILENT) loud_after++;
			if (pcm24(a) != pcm24(b)) pcm++;
			if (std::bit_cast<uint32_t>(a) != std::bit_cast<uint32_t>(b)) {
				changed++;
				max_diff = std::max(max_diff, std::fabs(static_cast<double>(a) - b));
			}
		}
		if (changed > 0) MESSAGE(std::string(info().name) << " preset " << p << ": " << changed << " samples changed, the largest by " << max_diff);
		CHECK(nonfinite == 0);
		CONFORM("silence", p, loud_after == 0); // silent once the declared tail has passed
		CHECK(pcm == 0);                        // 24-bit PCM: byte for byte
	}
}
