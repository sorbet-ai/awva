// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// entry_of_component<c, k>(header): the EngineEntry of an engine that comes as a component (nsc.h) -
// an engine in Rust (rust/engines/<name>, linked in through awva-rs) - for the generated
// awva_engine_<name> libraries (sdk/CMakeLists.txt). k is what the conformance checks allow it
// (engine.h Conformance: the crate's awva_<name>_conformance, rust/awva-component conformance.rs,
// laid out as engine.h's), not part of the component ABI. It is the component's embedded profile (no
// MIDI side: process_voices, load_values), so the SDK's hosts drive it as they drive an engine
// compiled in: their own MIDI side, their own voices. It runs in the caller's floating-point mode
// (NSC_MODE_KEEP_DENORMALS), as an engine compiled in does. param() is read-only: the value comes
// back through a copy (every host writes with set_param).
#ifndef AWVA_SDK_COMPONENT_ENTRY_H_
#define AWVA_SDK_COMPONENT_ENTRY_H_

#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <new>
#include <vector>

#include "awva_sdk/engines.h"
#include "nsc/nsc.h"

namespace awva::sdk {

namespace detail {

// what the SDK knows of an engine, read from its component's descriptor
struct ComponentInfo {
	EngineInfo info;
	std::vector<ParamDesc> params;
	std::vector<dsp::PresetHeroes> preset_heroes;
	ComponentInfo(const nsc_component& c, const dsp::Conformance& conformance) {
		const nsc_desc& d = *c.desc;
		const int np = d.num_params - 1; // (without the component's "output")
		for (int i = 0; i < np; i++) {
			const nsc_param& p = d.params[i];
			params.push_back({p.name, p.group, p.min, p.max, static_cast<dsp::ParamKind>(p.kind), p.label, p.hover, p.icon});
		}
		dsp::Heroes heroes{};
		for (int k = 0; k < NSC_MAX_HEROES && k < dsp::MAX_HEROES; k++) heroes.name[k] = d.heroes[k];
		for (int i = 0; i < d.num_presets; i++) {
			dsp::PresetHeroes ph{d.presets[i].name, {}};
			for (int k = 0; k < NSC_MAX_HEROES && k < dsp::MAX_HEROES; k++) ph.heroes.name[k] = d.presets[i].heroes[k];
			preset_heroes.push_back(ph);
		}
		info = EngineInfo{.name = d.id,
		    .summary = d.summary,
		    .channels = d.channels,
		    .inputs = d.inputs,
		    .max_voices = d.max_voices,
		    .tail_seconds = d.tail_seconds,
		    .cost = {d.cost},
		    .regions = {d.hot_bytes, d.stream_bytes, d.bulk_bytes, 64},
		    .num_presets = d.num_presets,
		    .num_params = np,
		    .heroes = heroes,
		    .preset_heroes = preset_heroes.data(),
		    .num_preset_heroes = static_cast<int>(preset_heroes.size()),
		    .title = std::strcmp(d.name, d.id) != 0 ? d.name : nullptr,
		    .conformance = conformance,
		    .min_rate = d.min_rate,
		    .short_name = d.short_name,
		    .led = d.colour,
		    .mono = static_cast<dsp::MonoFamily>(d.mono)};
	}
};

// an instance: the component's three regions (64-byte aligned, zero-filled) and the parameters'
// values as param() last read them
struct ComponentBox {
	const nsc_component* c;
	void *hot, *stream, *bulk;
	float values[128];
	static void* region(size_t n) {
		const size_t size = (n + 63) / 64 * 64 + 64;
		void* p = ::operator new(size, std::align_val_t{64});
		std::memset(p, 0, size);
		return p;
	}
	explicit ComponentBox(const nsc_component* comp) :
	    c(comp), hot(region(comp->desc->hot_bytes)), stream(region(comp->desc->stream_bytes)), bulk(region(comp->desc->bulk_bytes)), values() {}
	~ComponentBox() {
		for (void* p : {hot, stream, bulk}) ::operator delete(p, std::align_val_t{64});
	}
	ComponentBox(const ComponentBox&) = delete;
	ComponentBox& operator=(const ComponentBox&) = delete;
};

} // namespace detail

// engine.h's layouts on a 64-bit PC, as rust/awva-component conformance.rs writes them (and asserts)
constexpr bool pc64 = sizeof(void*) == 8;
static_assert(!pc64 || (sizeof(dsp::Tuning) == 24 && sizeof(dsp::PresetTuning) == 32), "engine.h Tuning as conformance.rs lays it out");
static_assert(!pc64 || (sizeof(dsp::RateTolerance) == 24 && offsetof(dsp::RateTolerance, why) == 16), "engine.h RateTolerance as conformance.rs");
static_assert(!pc64 || (sizeof(dsp::Conformance) == 72 && offsetof(dsp::Conformance, rate_cents) == 24), "engine.h Conformance as conformance.rs");
static_assert(!pc64 || offsetof(dsp::Conformance, num_rate_tolerances) == 64, "engine.h Conformance as conformance.rs lays it out");

// the registry entry of component C (a constant table that lives as long as the program: an
// engine in Rust's embedded profile, awva_<name>_embedded) and its conformance K
template <const nsc_component& C, const dsp::Conformance& K> [[nodiscard]] const EngineEntry& entry_of_component(const char* header) {
	static_assert(sizeof(nsc_voice) == sizeof(NoteControls) && sizeof(nsc_globals) == sizeof(InstrumentControls), "nsc_voice is NoteControls");
	using Box = detail::ComponentBox;
	static const detail::ComponentInfo info(C, K);
	static const int np = static_cast<int>(info.params.size());
	static const EngineEntry entry = {
	    &info.info,
	    header,
	    []() -> void* { return new Box(&C); },
	    [](void* p) { delete static_cast<Box*>(p); },
	    [](void* p, int sr, int nv) {
		    Box* b = static_cast<Box*>(p);
		    const nsc_config cfg = {sr, 0, nv};
		    if (C.init(b->hot, b->stream, b->bulk, &cfg) != 0) std::abort(); // (a rate the SDK's hosts never give)
		    (void)C.mode(b->hot, NSC_MODE_KEEP_DENORMALS, 1);                // (the caller's floating-point mode)
	    },
	    [](void* p) { C.reset(static_cast<Box*>(p)->hot); },
	    [](void* p, const NoteControls* vc, const InstrumentControls& g, float* const* out) {
		    C.process_voices(static_cast<Box*>(p)->hot, reinterpret_cast<const nsc_voice*>(vc), reinterpret_cast<const nsc_globals*>(&g), out);
	    },
	    [](const void* p) { return C.active_voices(static_cast<const Box*>(p)->hot); },
	    [](const void* p) { return C.voices(static_cast<const Box*>(p)->hot); },
	    [](int i) -> const char* { return i >= 0 && i < C.desc->num_presets ? C.desc->presets[i].name : nullptr; },
	    [](void* p, int i) { C.set_preset(static_cast<Box*>(p)->hot, i); },
	    [](const void* p) { return C.preset(static_cast<const Box*>(p)->hot); },
	    [](int i) -> const ParamDesc* { return i >= 0 && i < np ? &info.params[static_cast<size_t>(i)] : nullptr; },
	    [](void* p, int i) -> float* {
		    Box* b = static_cast<Box*>(p);
		    if (i < 0 || i >= np) return nullptr;
		    b->values[i] = C.param(b->hot, i);
		    return &b->values[i];
	    },
	    [](void* p, int i, float v) { return i >= 0 && i < np && C.set_param(static_cast<Box*>(p)->hot, i, v) == 1; },
	    [](void* p, const float* v, int) { (void)C.load_values(static_cast<Box*>(p)->hot, v, np); },
	};
	return entry;
}

} // namespace awva::sdk

#endif // AWVA_SDK_COMPONENT_ENTRY_H_
