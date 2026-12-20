// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An engine as an nsc_component (component/include/nsc/nsc.h, ABI 8): the Rust side of
//! component/include/nsc/shim.h. `nsc_component!` makes the component's tables for an engine type
//! (constant data, nothing runs at startup); the host owns the memory and calls the functions.
//! Without the feature "pc" it is an embedded host's component (no MIDI side, no preset files, as
//! the C++ shim's); with it, a PC's, with the MIDI side (midi/: the decoder, the voice allocator,
//! mono, MIDI in integer frames) and the preset files (preset.rs, awva/preset.h's format).
#![no_std]

pub mod abi;
pub mod conformance;
pub mod engine;
pub mod factory;
mod number;
#[rustfmt::skip]
mod param_text;
pub mod published;
pub mod shim;

#[cfg(feature = "pc")]
pub mod denormals;
#[cfg(feature = "pc")]
pub mod midi;
#[cfg(feature = "pc")]
pub mod preset;

pub use awva_dsp as dsp;
