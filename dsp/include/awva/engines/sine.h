// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The sine engine (voice_sine.h) as a awva::VoiceEngine: awva::engines::sine.
#ifndef AWVA_ENGINES_SINE_H_
#define AWVA_ENGINES_SINE_H_

#include "../voice_sine.h"
#include "../adapter.h"

namespace awva {
namespace traits {
struct sine {
	AWVA_ENGINE_FUNCTIONS(sine)
	using StreamMemory = NoMemory;
	using BulkMemory = NoMemory;
	static constexpr const char* name = "sine";
	static constexpr const char* title = "Sine";
	// a short name (1 to 6 characters, for narrow displays) and a colour (0xrrggbb, not 0): required
	static constexpr const char* short_name = "sine";
	static constexpr MonoFamily mono = MonoFamily::glide; // (mono.h: it slides)
	static constexpr uint32_t led = 0x202030;
	static constexpr const char* summary = "the minimal example engine: one sine per voice, level from pressure; timbre and pressure add harmonics, pressure a vibrato";
	static constexpr uint32_t inputs = in_pressure | in_timbre;
	static constexpr int max_voices = ::sine::MAX_VOICES;
	static constexpr float tail_seconds = 1.0f;
	static constexpr Cost cost = {16.25f}; // 5200 a block / 320; measured 15.6 (4978, the expression on; 1988 without it)
	// the hero parameters (the contract suite checks the names)
	static constexpr Heroes heroes = {{"harm", "pbright", "pvib", "vibhz"}};
};
} // namespace traits

namespace engines {
using sine = Adapter<traits::sine>;
} // namespace engines
} // namespace awva

#endif
