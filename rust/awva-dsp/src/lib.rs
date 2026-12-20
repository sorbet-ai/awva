// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What every engine shares (the Rust side of dsp/include/awva): a voice's and the instrument's
//! controls (controls.h), live parameters and their write rule (params.h), the state-variable
//! filter (svf.h), a bore's note glide (note_glide.h), one-pole smoothing given at 48 kHz at any
//! rate (smooth), and the numeric helpers that keep the board's arithmetic in hardware (dspmath.h,
//! plus the square root and the fused multiply-add, which `core` has no stable form of). No heap,
//! no globals, no libm.
#![no_std]

pub mod controls;
pub mod math;
pub mod note_glide;
pub mod params;
pub mod rate;
pub mod smooth;
pub mod svf;

pub use controls::*;
pub use note_glide::NoteGlide;
pub use params::*;
pub use rate::*;
pub use smooth::*;
pub use svf::*;
