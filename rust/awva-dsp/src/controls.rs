// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The inputs of a voice engine (dsp/include/awva/controls.h): the engines' block, one note's
//! controls and the instrument's. Their layouts are the component ABI's nsc_voice and nsc_globals
//! (component/include/nsc/nsc.h), checked below.

/// samples per block: the engines' (NSC_BLOCK)
pub const BLOCK: usize = 32;

/// The engines compute at their own scale (about +-4 at full pressure); their output is that times
/// OUTPUT_SCALE, nominal +-1 (engine.h). A power of two: the scaling is exact.
pub const OUTPUT_SCALE: f32 = 0.25;

/// One note's expression at block rate, in MIDI 2.0's terms (controls.h NoteControls; nsc_voice).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteControls {
	/// semitones, MIDI numbering (69 = A4), fractional: the note with its bends
	pub pitch: f32,
	/// 0 (released) .. 1: MIDI 2.0's full-scale Poly Pressure; engines take up to 1.5
	pub pressure: f32,
	/// how fast the pressure moves: > 0 pressing (the strike), < 0 lifting
	pub pressure_rate: f32,
	/// -1 .. 1: MIDI 2.0's Registered Per-Note Controller 74, MPE's CC74
	pub timbre: f32,
	/// the Note On's velocity, 0 .. 1 (kept until the next)
	pub velocity: f32,
	/// the Note Off's velocity, 0 .. 1 (kept until the next)
	pub release: f32,
	/// 1 from the Note On to the Note Off, else 0
	pub gate: u8,
	/// the notes started on this voice, counted (wrapping): a new value is a new note. The one
	/// sign of a new note: the pitch may jump without one (a bend, a slide), and a new note may
	/// start at the old pitch or while the old one still sounds (a voice taken over)
	pub starts: u32,
}

/// a note at rest: A4, no pressure
pub const NOTE_AT_REST: NoteControls =
	NoteControls { pitch: 69.0, pressure: 0.0, pressure_rate: 0.0, timbre: 0.0, velocity: 0.0, release: 0.0, gate: 0, starts: 0 };

/// the instrument's motion as physical quantities
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
	/// the magnitude of the acceleration in g (1 at rest)
	pub accel_g: f32,
	/// the angular rate about each axis, -1 .. 1 = the sensor's full scale
	pub spin: [f32; 3],
}

/// The whole instrument at block rate (controls.h InstrumentControls; nsc_globals).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstrumentControls {
	/// CC64, 0 .. 1
	pub sustain: f32,
	pub motion: Motion,
}

/// the instrument at rest: no sustain, 1 g, no spin
pub const INSTRUMENT_AT_REST: InstrumentControls = InstrumentControls { sustain: 0.0, motion: Motion { accel_g: 1.0, spin: [0.0; 3] } };

/// How an engine's one voice goes from note to note in a host's mono mode (mono.h; nsc_mono_family)
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonoFamily {
	Glide = 0,
	Finger = 1,
	Struck = 2,
}

/// The inputs an engine reads (engine.h Input; nsc_desc.inputs)
pub mod input {
	pub const PRESSURE: u32 = 1 << 0;
	pub const PRESSURE_RATE: u32 = 1 << 1;
	pub const TIMBRE: u32 = 1 << 2;
	pub const VELOCITY: u32 = 1 << 3;
	pub const RELEASE: u32 = 1 << 4;
	pub const SUSTAIN: u32 = 1 << 5;
	pub const ACCEL: u32 = 1 << 6;
	pub const SPIN: u32 = 1 << 7;
}

// the ABI's layouts (nsc.h NSC_LAYOUT_ASSERT)
const _: () = {
	assert!(core::mem::size_of::<NoteControls>() == 32);
	assert!(core::mem::offset_of!(NoteControls, pressure) == 4);
	assert!(core::mem::offset_of!(NoteControls, release) == 20);
	assert!(core::mem::offset_of!(NoteControls, gate) == 24);
	assert!(core::mem::offset_of!(NoteControls, starts) == 28);
	assert!(core::mem::size_of::<InstrumentControls>() == 20);
	assert!(core::mem::offset_of!(InstrumentControls, motion) == 4);
};
