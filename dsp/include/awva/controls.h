// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The inputs of a voice engine: the engines' block, one note's controls and the instrument's.
// Plain data; engine.h builds the contract on them.
#ifndef AWVA_CONTROLS_H_
#define AWVA_CONTROLS_H_

#include <stdint.h>

namespace awva {

// samples per process() call: the engines' block
inline constexpr int BLOCK = 32;

// One note's expression at block rate, in MIDI 2.0's terms: what a voice of an engine reads. The
// MIDI mapping (the component's NoteMapper, rust/awva-component/src/midi/mapper.rs) writes it from
// MIDI; a test may write it directly.
struct NoteControls {
	float pitch;         // semitones, MIDI numbering (69 = A4), fractional: the note with its bends
	float pressure;      // 0 (released) .. 1: MIDI 2.0's full-scale Poly Pressure; engines take up to 1.5
	float pressure_rate; // how fast the pressure moves, about -1 .. 1: > 0 pressing (the strike), < 0 lifting;
	                     // never above 0 while pressure is 0 (the host's: a released note doesn't strike)
	float timbre;        // -1 .. 1: MIDI 2.0's Registered Per-Note Controller 74 (brightness), MPE's CC74
	float velocity;      // the Note On's velocity, 0 .. 1 (kept until the next)
	float release;       // the Note Off's velocity, 0 .. 1 (kept until the next)
	uint8_t gate;        // 1 from the Note On to the Note Off, else 0 (pressure > 0 while it is 1)
	uint32_t starts;     // the notes started on this voice, counted (wrapping): a new value is a new
	                     // note, an engine's only sign of one (a pitch that jumps with the same count
	                     // is the note bent or slid). The host adds 1 as a note starts on the voice: a
	                     // key pressed, a Note On given the voice (one taken over from a sounding note
	                     // too), mono's new note (mono.h Mono::started)
};

// a note at rest: A4, no pressure
inline constexpr NoteControls note_at_rest = {69.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0, 0};

// The whole instrument at block rate: MIDI 2.0's sustain pedal and, from a host with a motion
// sensor (or from MIDI 2.0's Assignable Controllers 0x10 and 0x14 .. 0x16, which the decoder,
// ump.h, passes to its host's set_accel() and set_spin()), its motion as physical quantities.
struct InstrumentControls {
	float sustain; // CC64, 0 .. 1
	struct Motion {
		float accel_g; // the magnitude of the acceleration in g (1 at rest)
		float spin[3]; // the angular rate about each axis, -1 .. 1 = the sensor's full scale
	} motion;
};

// the instrument at rest: no sustain (a host without a pedal has none), 1 g, no spin
inline constexpr InstrumentControls instrument_at_rest = {0.0f, {1.0f, {0.0f, 0.0f, 0.0f}}};

// How an engine's one voice goes from note to note in a host's mono mode (mono.h): its pitch
// slides with the keys' pressures (glide: strings, synths), its fingering switches over and the
// pitch moves at the speed of the roll (finger: winds, brass), or the new key strikes (struck)
enum class MonoFamily : uint8_t { glide,
	finger,
	struck };

} // namespace awva

#endif // AWVA_CONTROLS_H_
