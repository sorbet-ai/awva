// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// nsc::Shim<E>: an awva::VoiceEngine in C++ (an embedded host's own engine: the firmware's strisy)
// as an embedded host's nsc_component (nsc.h), unchanged. The state (the hot region) holds the
// engine object and what any thread may read of it (nsc/published.h); the stream and bulk regions
// are the engine's. The host plays it with its own controls through process_voices() (the engine's
// own process(): the same samples as the engine compiled in, bit for bit) and loads a preset's
// values with load_values(). It has no MIDI side and no preset files: process() renders silence,
// ended() has nothing, mode(NSC_MODE_MONO) is not taken, load_preset() and save_preset() answer 0,
// and the descriptor's max_events, max_note_ids and max_notes are 0 (a PC's component with a MIDI
// side is an engine in Rust: rust/awva-component).
#ifndef NSC_SHIM_H_
#define NSC_SHIM_H_

#include <bit>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <limits>
#include <new>

#include "nsc/nsc.h"
#include "nsc/no_denormals.h"
#include "nsc/published.h"
#include "awva/engine.h"
#include "awva/preset.h"
#include "awva/param_text/component.inc" // "output"'s text (AWVA_TEXT)

#ifndef NSC_VERSION
#define NSC_VERSION "unknown"
#endif
// AWVA_DEFAULTS_MEASURING 1: the library the declared defaults are measured from (awva_defaults,
// awva_component_defaults in component/CMakeLists.txt), built before they exist: its descriptor's
// defaults are NaN. Any other build has them compiled in.
#ifndef AWVA_DEFAULTS_MEASURING
#define AWVA_DEFAULTS_MEASURING 0
#endif

namespace nsc {

// the parameters' declared defaults: their values after init() (the engine's first preset),
// measured at build time by awva_defaults from the engine's measuring library into a header that
// sets this for the engine to its constant array, and defaults_count_v to how many it holds
// (num_params; -1: no header; the count, not the pointer, is what's checked: a pointer compared at
// compile time isn't a constant expression under every compiler's sanitizers)
template <class E> inline constexpr const float* defaults_v = nullptr;
template <class E> inline constexpr int defaults_count_v = -1;

namespace dsp = awva;

static_assert(sizeof(nsc_voice) == sizeof(dsp::NoteControls) && offsetof(nsc_voice, release) == offsetof(dsp::NoteControls, release) &&
        offsetof(nsc_voice, gate) == offsetof(dsp::NoteControls, gate) && offsetof(nsc_voice, starts) == offsetof(dsp::NoteControls, starts),
    "nsc_voice is dsp::NoteControls");
static_assert(sizeof(nsc_globals) == sizeof(dsp::InstrumentControls), "nsc_globals is dsp::InstrumentControls");
static_assert(static_cast<int>(dsp::MonoFamily::glide) == NSC_MONO_GLIDE && static_cast<int>(dsp::MonoFamily::finger) == NSC_MONO_FINGER &&
        static_cast<int>(dsp::MonoFamily::struck) == NSC_MONO_STRUCK,
    "nsc_mono_family is dsp::MonoFamily");
using awva::preset::fnv1a; // (the parameters' ids, the schema hash: preset.h's)
using awva::preset::fnv1a_word;


template <dsp::VoiceEngine E> struct Shim {
	static_assert(E::info.channels >= 1 && E::info.channels <= 2, "mono or stereo");
	// the sample rates a component takes: from its engine's min_rate (EngineInfo, MIN_RATE at the
	// lowest) to MAX_RATE (outside, an engine may go silent or loud: hosts refuse them)
	static constexpr int32_t MIN_RATE = 11025, MAX_RATE = 192000;
	static constexpr int NP = E::info.num_params; // the engine's; then "output"
	// the published part: the values (the engine's, then output), the preset, the voices, the active
	// voices
	using Pub = Published<NP + 1>;
	// The hot region: Pub at its start, then Own. The calls that take a const state (any thread)
	// read Pub only; the audio thread's calls own Own and publish to Pub after each change
	// (nsc/published.h). init() constructs Own alone: Pub is zero-filled memory's or the last
	// init()'s, written like any change, never constructed under a reader.
	struct Own {
		int32_t keep_denormals; // NSC_MODE_KEEP_DENORMALS
		E engine;
		Own() :
		    keep_denormals(0), engine() {}
	};
	static constexpr size_t OWN_AT = (sizeof(Pub) + alignof(Own) - 1) / alignof(Own) * alignof(Own);
	static constexpr size_t HOT_BYTES = OWN_AT + sizeof(Own); // the hot region's size (nsc_desc.hot_bytes)
	static_assert(alignof(Pub) <= 64 && alignof(Own) <= 64, "the regions are 64-byte aligned");
	static_assert(E::info.max_voices >= 1 && E::info.max_voices <= 16, "16 voices at most");
	static_assert(E::info.min_rate >= MIN_RATE && E::info.min_rate < MAX_RATE, "min_rate: 11025 Hz or more, under MAX_RATE");
	static_assert(E::info.led != 0 && E::info.led <= 0xffffffu, "an engine declares its colour, not 0");
	static constexpr size_t length(const char* s) {
		size_t n = 0;
		while (s && s[n]) n++;
		return n;
	}
	static_assert(length(E::info.short_name) >= 1 && length(E::info.short_name) <= 6, "a short name of 1 to 6 characters");

	static Own& st(void* p) { return *std::launder(reinterpret_cast<Own*>(static_cast<unsigned char*>(p) + OWN_AT)); }
	static Pub& published(void* p) { return *std::launder(static_cast<Pub*>(p)); }
	static const Pub& published(const void* p) { return *std::launder(static_cast<const Pub*>(p)); }
	// every value and the preset as the engine has them now
	static void publish_sound(Own& s, Pub& pub) {
		for (int i = 0; i < NP; i++) pub.set_value(i, *s.engine.param(i));
		pub.set_preset(s.engine.preset());
	}

	// The descriptor and its tables are constant data, made at compile time (no static is written
	// at run time, nothing runs before main: the component is plain read-only data and code)
	static constexpr bool DECLARED = defaults_count_v<E> == NP;
	static_assert(NP == 0 || DECLARED || (AWVA_DEFAULTS_MEASURING && defaults_count_v<E> == -1),
	    "the declared defaults (awva_defaults' header: awva_component_defaults) are compiled in, one per parameter");
	struct Params {
		nsc_param p[NP + 1];
	};
	static constexpr Params make_params() {
		Params r{};
		for (int i = 0; i < NP; i++) {
			const dsp::ParamDesc* d = E::param_desc(i);
			const float def = DECLARED ? defaults_v<E>[i] : std::numeric_limits<float>::quiet_NaN(); // (NaN: a measuring library's)
			r.p[i] = {fnv1a(d->name), d->name, d->group, d->min, d->max, static_cast<int32_t>(d->kind), def, d->label, d->hover, d->icon};
		}
		r.p[NP] = {fnv1a("output"), "output", "output", 0.0f, 2.0f, NSC_PARAM_CONTINUOUS, 1.0f, AWVA_TEXT(component, output)};
		return r;
	}
	static constexpr Params params_ = make_params();
	static constexpr const nsc_param* params() { return params_.p; }

	static constexpr int NPR = E::info.num_presets > 0 ? E::info.num_presets : 1;
	struct Presets {
		nsc_preset p[NPR];
	};
	static constexpr Presets make_presets() {
		Presets r{};
		for (int i = 0; i < E::info.num_presets; i++) {
			r.p[i].name = E::preset_name(i);
			const dsp::Heroes& h = dsp::heroes_of_named(E::info, r.p[i].name);
			for (int k = 0; k < NSC_MAX_HEROES; k++) r.p[i].heroes[k] = h.name[k];
		}
		return r;
	}
	static constexpr Presets presets_ = make_presets();
	static constexpr const nsc_preset* presets() { return presets_.p; }

	static constexpr uint32_t schema() {
		uint32_t h = 2166136261u;
		for (int i = 0; i <= NP; i++) {
			const nsc_param& p = params_.p[i];
			h = fnv1a_word(h, p.id);
			h = fnv1a_word(h, std::bit_cast<uint32_t>(p.min));
			h = fnv1a_word(h, std::bit_cast<uint32_t>(p.max));
			h = fnv1a_word(h, static_cast<uint32_t>(p.kind));
		}
		return h;
	}
	// "com.sorbet-ai.awva.<id>"
	struct Uid {
		char s[96];
	};
	static constexpr Uid make_uid() {
		Uid u{};
		const char* p = "com.sorbet-ai.awva.";
		size_t n = 0;
		for (; p[n]; n++) u.s[n] = p[n];
		for (const char* s = E::info.name; *s && n + 1 < sizeof u.s; s++) u.s[n++] = *s;
		u.s[n] = 0;
		return u;
	}
	static constexpr Uid uid_ = make_uid();
	static constexpr const char* uid() { return uid_.s; }

	static constexpr nsc_desc make_desc() {
		const dsp::EngineInfo& in = E::info;
		nsc_desc d{};
		d.magic = NSC_MAGIC;
		d.abi = NSC_ABI;
		d.id = in.name;
		d.uid = uid_.s;
		d.name = in.title ? in.title : in.name;
		d.summary = in.summary;
		d.version = NSC_VERSION;
		d.schema_hash = schema();
		d.inputs = in.inputs;
		d.channels = in.channels;
		d.short_name = in.short_name;
		d.colour = in.led;
		d.max_voices = in.max_voices;
		d.cost = in.cost.instr_per_voice_frame;
		d.tail_seconds = in.tail_seconds;
		d.min_rate = in.min_rate;
		d.max_rate = MAX_RATE;
		d.hot_bytes = static_cast<uint32_t>(HOT_BYTES);
		d.stream_bytes = static_cast<uint32_t>(in.regions.stream); // (0: none; an empty region is still passed)
		d.bulk_bytes = static_cast<uint32_t>(in.regions.bulk);
		d.num_params = NP + 1;
		d.num_presets = in.num_presets;
		d.params = params_.p;
		d.presets = presets_.p;
		for (int k = 0; k < NSC_MAX_HEROES; k++) d.heroes[k] = in.heroes.name[k];
		d.max_events = 0; // (no MIDI side)
		d.max_note_ids = 0;
		d.max_notes = 0;
		d.mono = static_cast<int32_t>(in.mono);
		return d;
	}
	static constexpr nsc_desc desc_ = make_desc();
	static constexpr const nsc_desc* desc() { return &desc_; }

	static int32_t init(void* state, void* stream, void* bulk, const nsc_config* c) {
		if (!c) return -1;
		const int32_t sr = c->sample_rate, hz = c->control_hz, nv = c->voices;
		if (sr < E::info.min_rate || sr > MAX_RATE || hz < 0 || hz > sr || nv < 1 || nv > E::info.max_voices) return -1;
		Own* s = new (static_cast<unsigned char*>(state) + OWN_AT) Own();
		Pub& pub = published(state);
		s->engine.init(*static_cast<typename E::StreamMemory*>(stream), *static_cast<typename E::BulkMemory*>(bulk), sr, nv);
		publish_sound(*s, pub);
		pub.set_value(NP, 1.0f); // (output)
		pub.set_voices(nv);
		pub.set_active(s->engine.active_voices());
		return 0;
	}
	static void reset(void* state) {
		Own& s = st(state);
		s.engine.reset();
		published(state).set_active(s.engine.active_voices());
	}
	// NSC_MODE_KEEP_DENORMALS (NSC_MODE_MONO is a MIDI side's: not taken)
	static int32_t mode(void* state, int32_t which, int32_t value) {
		if (which != NSC_MODE_KEEP_DENORMALS) return 0;
		st(state).keep_denormals = value != 0 ? 1 : 0;
		return 1;
	}
	// (no MIDI side: silence)
	static void process(void*, int32_t frames, const nsc_event*, int32_t, float* const* out) {
		for (int c = 0; c < E::info.channels; c++) std::memset(out[c], 0, sizeof(float) * static_cast<size_t>(frames > 0 ? frames : 0));
	}
	static void process_voices(void* state, const nsc_voice* vc, const nsc_globals* g, float* const* out) {
		Own& s = st(state);
		const ScopedNoDenormals no_denormals(s.keep_denormals == 0);
		s.engine.process(reinterpret_cast<const dsp::NoteControls*>(vc), *reinterpret_cast<const dsp::InstrumentControls*>(g), out);
		level(published(state), out);
		published(state).set_active(s.engine.active_voices());
	}
	// the reads (a const state, any thread): the published part
	static int32_t active_voices(const void* state) { return published(state).active(); }
	// (no MIDI side: no notes)
	static int32_t ended(void*, int32_t*, int32_t) { return 0; }
	static int32_t voices(const void* state) { return published(state).voices(); }
	static int32_t preset(const void* state) { return published(state).preset(); }
	static void set_preset(void* state, int32_t i) {
		st(state).engine.set_preset(i);
		publish_sound(st(state), published(state));
	}
	// the output level: at 1 nothing is touched (the engine's samples, bit for bit)
	static void level(const Pub& pub, float* const* out) {
		const float output = pub.value(NP);
		if (output == 1.0f) return;
		for (int c = 0; c < E::info.channels; c++)
			for (int n = 0; n < NSC_BLOCK; n++) out[c][n] *= output;
	}
	// parameter i's value (the engine's, then output; 0 for no such index)
	static float param(const void* state, int32_t i) { return i >= 0 && i <= NP ? published(state).value(i) : 0.0f; }
	// the write rule (params.h, write_param, in the engine's set_param): NaN ignored, clamped, then
	// steps rounded (rounded first, a value beyond int's range, or an infinity, was undefined)
	static int32_t set_param(void* state, int32_t i, float v) {
		Own& s = st(state);
		if (i < 0 || i > NP || std::isnan(v)) return 0;
		if (i == NP) {
			published(state).set_value(NP, v < 0.0f ? 0.0f : (v > 2.0f ? 2.0f : v)); // (output)
			return 1;
		}
		if (!s.engine.set_param(i, v)) return 0;
		published(state).set_value(i, *s.engine.param(i)); // (set_param writes parameter i alone)
		return 1;
	}
	// (no preset files: the host resolves a preset by name and gives its values, load_values)
	static int32_t load_preset(void*, const char*, uint32_t, nsc_preset_report* report) {
		if (report) *report = nsc_preset_report{0, 0, 0, 0, 0, "no preset files in an embedded component (load_values)"};
		return 0;
	}
	static uint32_t save_preset(const void*, const char*, char*, uint32_t) { return 0; }
	static int32_t param_index(uint32_t id) {
		for (int i = 0; i <= NP; i++)
			if (params_.p[i].id == id) return i;
		return -1;
	}

	// every engine parameter's value at once, as a preset gives them (awva/preset.h resolve: in
	// range, rounded by kind; a value out of range is clamped here all the same): the engine's
	// load_params, what load_preset() does with a file's values; a value not given (NaN) is the
	// declared default (a measuring library, which has none yet, takes no values)
	static int32_t load_values(void* state, const float* values, int32_t count) {
		if constexpr (NP > 0 && !DECLARED) {
			(void)state, (void)values, (void)count;
			return 0;
		} else {
			Own& s = st(state);
			if (!values || count != E::info.num_params) return 0;
			float v[NP > 0 ? NP : 1];
			for (int i = 0; i < NP; i++) {
				v[i] = defaults_v<E>[i];
				if (!std::isnan(values[i])) (void)awva::write_param(E::param_desc(i), &v[i], values[i]);
			}
			s.engine.load_params(v, -1);
			publish_sound(s, published(state));
			return 1;
		}
	}

	static constexpr nsc_component component_ = {&desc_, init, reset, mode, process, process_voices, active_voices, ended, voices,
	    preset, set_preset, param, set_param, param_index, load_preset, save_preset, load_values};
	static constexpr const nsc_component* get() { return &component_; }
};

} // namespace nsc

// the DLL's one export, for engine E
#define NSC_DEFINE_ENTRY(E) \
	extern "C" NSC_EXPORT const nsc_component* nsc_entry(void) { return ::nsc::Shim<E>::get(); }

#endif // NSC_SHIM_H_
