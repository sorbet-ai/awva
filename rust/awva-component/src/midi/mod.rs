// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component's MIDI side on the PC: UMP in (awva/ump.h), the voice allocator
//! (awva/voice_allocator.h), mono (awva/mono.h), the control steps (awva/step_pow.h), the note
//! mapper (awva_sdk/note_mapper.h) and MIDI with time in integer frames (awva_sdk/timed_midi.h).
//! A port of the C++, bit for bit: the same samples from the same events.
pub mod allocator;
pub mod mapper;
pub mod mono;
pub mod step_pow;
pub mod timed;
pub mod ump;
