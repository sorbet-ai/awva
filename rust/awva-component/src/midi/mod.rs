// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component's MIDI side on the PC, every host's: UMP in (ump.rs), the voice allocator
//! (allocator.rs), mono (mono.rs), the control steps (step_pow.rs), the note mapper (mapper.rs) and
//! MIDI with time in integer frames (timed.rs). The decoder, the allocator, mono and the steps are
//! the ports of the C++ an embedded host builds its own MIDI in with (dsp/include/awva: ump.h,
//! voice_allocator.h, mono.h, step_pow.h), bit for bit: the same controls from the same events
//! (the firmware's MIDI in is held to awva_controls' output of this side).
pub mod allocator;
pub mod mapper;
pub mod mono;
pub mod step_pow;
pub mod timed;
pub mod ump;
