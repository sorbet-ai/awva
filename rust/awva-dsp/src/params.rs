// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Live parameters (dsp/include/awva/params.h): what a parameter is, and the one rule for writing
//! a value that every host uses.
use core::ffi::CStr;

/// What a parameter's values mean; the number is the kind's stable code (nsc_param_kind).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
	/// any value in [min, max]
	Continuous = 0,
	/// integers (writes are rounded)
	Steps = 1,
	/// on/off: min or max
	Toggle = 2,
}

/// The text of a parameter for people: its label, hover text and icon (param_text/<engine>.json,
/// written into the engine's crate as param_text.rs by tools/param_text.cmake).
#[derive(Clone, Copy, Debug)]
pub struct ParamText {
	pub label: &'static CStr,
	pub hover: &'static CStr,
	pub icon: &'static CStr,
}

/// A live parameter (params.h ParamDesc) and its default: its value after init().
#[derive(Clone, Copy, Debug)]
pub struct ParamDesc {
	/// short id, e.g. "cutoff"
	pub name: &'static CStr,
	/// UI group, e.g. "filter"
	pub group: &'static CStr,
	pub min: f32,
	pub max: f32,
	pub kind: ParamKind,
	/// the value after init()
	pub def: f32,
	pub text: ParamText,
}

/// A value as a write leaves it (params.h write_param, preset.h write_rule): clamped to
/// [min, max] and rounded unless the parameter is continuous. The one rule for every write: a
/// host's, a preset file's and a factory preset's (at compile time).
#[inline]
pub const fn write_rule(d: &ParamDesc, value: f32) -> f32 {
	let v = if value < d.min {
		d.min
	} else if value > d.max {
		d.max
	} else {
		value
	};
	if matches!(d.kind, ParamKind::Continuous) { v } else { (v + if v >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32 }
}

/// A write as every host applies it (params.h write_param): NaN is ignored, else write_rule.
/// False: nothing written.
#[inline]
pub fn write_param(d: &ParamDesc, p: &mut f32, value: f32) -> bool {
	if value.is_nan() {
		return false;
	}
	*p = write_rule(d, value);
	true
}

/// params.h kGlideStep: a glide moves at least this share of the range a block
pub const GLIDE_STEP: f32 = 1e-3;

/// One block of a value's glide from a towards t (params.h glide_value): the fraction k of the
/// way, at least GLIDE_STEP of the range, onto t once that reaches it. (A glide given at 48 kHz,
/// at another rate: k by step48, the range times r48, so its least step is the same speed.)
#[inline]
pub fn glide_value(a: f32, t: f32, k: f32, range: f32) -> f32 {
	if t.is_nan() {
		return a;
	}
	let diff = t - a;
	if diff.is_nan() {
		return t;
	}
	let floor = GLIDE_STEP * range;
	if diff <= floor && diff >= -floor {
		return t;
	}
	let step = k * diff;
	if step < floor && step > -floor {
		return a + if diff > 0.0 { floor } else { -floor };
	}
	a + step
}
