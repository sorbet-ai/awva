// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The live parameters, as a host sees and writes them:
//!   parameters           the table is sane; writes are clamped, rounded, NaN ignored; every
//!                        preset's values inside the ranges
//!   parameters.extremes  a parameter taken to its extremes and back to its default reads back
//!                        exactly and sounds as untouched
//!   heroes               every hero parameter is one of the engine's
//!   text                 every parameter has a label, a hover text and an icon (param_text/<engine>.json);
//!                        a range the hover text states is the parameter's
use std::collections::HashSet;

use awva_component::abi::{NSC_MAX_HEROES, NSC_PARAM_CONTINUOUS, NSC_PARAM_STEPS, NSC_PARAM_TOGGLE, NscParam};
use awva_host::{cstr, text};

use crate::contract::play::{Keys, SR, blocks, hold, phrase, play};
use crate::contract::{Report, Subject, check};
use crate::json::g;

pub fn parameters(s: &Subject, r: &mut Report) {
	let params = s.params();
	let mut e = s.fresh(s.presets()[0]);
	let mut names = HashSet::new();
	for (i, d) in params.iter().enumerate() {
		let n = text(d.name);
		check!(r, !n.is_empty(), "parameter {i}: a name");
		check!(r, cstr(d.group).is_some(), "{n}: a group");
		check!(r, names.insert(n), "{n}: a name of its own");
		check!(r, d.min.is_finite() && d.max.is_finite() && d.min <= d.max, "{n}: a range, not {} .. {}", d.min, d.max);
		check!(r, (NSC_PARAM_CONTINUOUS..=NSC_PARAM_TOGGLE).contains(&d.kind), "{n}: a kind, not {}", d.kind);
		if d.kind != NSC_PARAM_CONTINUOUS {
			check!(r, d.min == d.min.round() && d.max == d.max.round(), "{n}: whole steps, not {} .. {}", d.min, d.max);
		}
		let v0 = e.param(i);
		check!(r, !e.set_param(i, f32::NAN), "{n}: NaN not taken");
		check!(r, e.param(i) == v0, "{n}: NaN changes nothing ({} after it)", e.param(i));
		check!(r, e.set_param(i, d.max + 1000.0), "{n}: above the range taken");
		check!(r, e.param(i) == d.max, "{n}: above the range clamped to {}, not {}", d.max, e.param(i));
		check!(r, e.set_param(i, d.min - 1000.0), "{n}: below the range taken");
		check!(r, e.param(i) == d.min, "{n}: below the range clamped to {}, not {}", d.min, e.param(i));
		if d.kind != NSC_PARAM_CONTINUOUS && d.max - d.min >= 1.0 {
			check!(r, e.set_param(i, d.min + 0.6), "{n}: a step taken");
			check!(r, e.param(i) == d.min + 1.0, "{n}: {} rounded to {}, not {}", d.min + 0.6, d.min + 1.0, e.param(i));
		}
		e.set_param(i, v0);
	}
	// every preset's values are inside the ranges
	for p in s.presets() {
		let f = s.fresh(p);
		for (i, d) in params.iter().enumerate() {
			let v = f.param(i);
			check!(r, v >= d.min && v <= d.max, "preset {}: {} {v} outside {} .. {}", s.label(p), text(d.name), d.min, d.max);
		}
	}
}

/// The rate of a free-running oscillator is not held to the sound check (its readback is): the
/// oscillator's phase is the integral of its rate, so an excursion leaves it shifted for good, as a
/// vibraphone motor that ran faster for a moment stays ahead. That is the instrument's memory, not
/// a stuck state (with the phase copied back the phrase is the untouched one, bit for bit). Rates
/// whose oscillator the phrase doesn't hear (a vibrato at depth 0) pass either way and need no entry.
fn free_running_rate(engine: &str, param: &str) -> bool {
	engine == "modal" && param == "tremrate" // the motor tremolo (its phase: trem_phase)
}

/// A parameter taken to its extremes and written back to its default must read back exactly and
/// sound as if it was never touched (a default outside its declared range is clamped by the write
/// rule and can't come back; a glide that stops short or a coefficient that latches is heard). The
/// excursion happens in silence, the engine processing (its parameter glides run), then both
/// instances play the same phrase. The first and the last preset (the range check covers them all).
pub fn extremes(s: &Subject, r: &mut Report) {
	const QUIET: i32 = 600; // blocks of silence before the phrase (0.4 s: glides settle)
	for p in s.ends() {
		let at = s.label(p);
		let mut reference = Vec::new();
		{
			let mut a = s.fresh(p);
			let mut k = Keys::new(a.voices(), SR);
			hold(&mut a, &mut k, QUIET, None);
			play(&mut a, &mut k, blocks(1.0, SR), Some(&mut reference), |b, k, _| phrase(k, b, 0.0));
		}
		let eref = reference.iter().fold(0.0f64, |e, &x| e + x as f64 * x as f64);
		if !check!(r, eref > 0.0, "preset {at}: the phrase sounds") {
			continue;
		}
		for (i, d) in s.params().iter().enumerate() {
			let n = text(d.name);
			let mut b = s.fresh(p);
			let mut k = Keys::new(b.voices(), SR);
			let v0 = b.param(i);
			b.set_param(i, d.max);
			hold(&mut b, &mut k, 40, None);
			b.set_param(i, d.min);
			hold(&mut b, &mut k, 40, None);
			b.set_param(i, v0);
			check!(r, b.param(i) == v0, "preset {at}: {n} reads back {v0}, not {}", b.param(i));
			if free_running_rate(s.name(), n) {
				continue;
			}
			hold(&mut b, &mut k, QUIET - 80, None);
			let mut out = Vec::new();
			play(&mut b, &mut k, blocks(1.0, SR), Some(&mut out), |m, k, _| phrase(k, m, 0.0));
			// (the C++ suite's sum: one factor in double, the other the float difference)
			let ediff = out.iter().zip(&reference).fold(0.0f64, |e, (&o, &x)| e + (o as f64 - x as f64) * (o - x) as f64);
			let db = 10.0 * (ediff / eref + 1e-30).log10();
			check!(r, db < -60.0, "preset {at}: {n} to its extremes and back sounds {} dB from untouched", g(db, 6));
		}
	}
}

/// the names of a hero list: up to NSC_MAX_HEROES, no gaps, distinct, each a parameter of the engine
fn heroes_of(s: &Subject, r: &mut Report, whose: &str, list: &[*const std::ffi::c_char; NSC_MAX_HEROES]) {
	let mut seen = HashSet::new();
	let mut ended = false;
	for &h in list {
		let Some(n) = cstr(h).map(|c| c.to_string_lossy()) else {
			ended = true;
			continue;
		};
		check!(r, !ended, "{whose}: {n} after a gap");
		check!(r, seen.insert(n.clone()), "{whose}: {n} twice");
		check!(r, s.params().iter().any(|d| text(d.name) == n), "{whose}: {n} is a parameter");
	}
	if !s.params().is_empty() {
		check!(r, !seen.is_empty(), "{whose}: heroes");
	}
}

pub fn heroes(s: &Subject, r: &mut Report) {
	heroes_of(s, r, "the engine's heroes", &s.desc().heroes);
	for (i, p) in s.c.presets().iter().enumerate() {
		if !p.heroes[0].is_null() {
			// (none: the engine's)
			heroes_of(s, r, &format!("preset {}'s heroes", s.label(i as i32)), &p.heroes);
		}
	}
}

/// the range a hover text ends with ("... Range 0 to 4 Hz.", "Range steps 0 to 5.", "Range off or
/// on.") as the parameter has it; true when it states none
fn range_stated_is(d: &NscParam) -> bool {
	let h = text(d.hover);
	let Some(at) = h.rfind(" Range ") else { return true };
	let mut rest = &h[at + 7..];
	if rest.starts_with("off or on") {
		return d.kind == NSC_PARAM_TOGGLE && d.min == 0.0 && d.max == 1.0;
	}
	if let Some(steps) = rest.strip_prefix("steps ") {
		if d.kind != NSC_PARAM_STEPS {
			return false;
		}
		rest = steps;
	}
	let Some((lo, rest)) = leading_number(rest) else { return false };
	let Some(rest) = rest.strip_prefix(" to ") else { return false };
	leading_number(rest).is_some_and(|(hi, _)| lo == d.min && hi == d.max)
}

/// the number s starts with (as strtof reads a decimal one) and the rest
fn leading_number(s: &str) -> Option<(f32, &str)> {
	let b = s.as_bytes();
	let digits = |mut i: usize| {
		while i < b.len() && b[i].is_ascii_digit() {
			i += 1;
		}
		i
	};
	let mut i = if matches!(b.first(), Some(b'+' | b'-')) { 1 } else { 0 };
	let int_end = digits(i);
	let mut end = int_end;
	if b.get(end) == Some(&b'.') {
		end = digits(end + 1);
	}
	if end == i || (end == i + 1 && b[i] == b'.') {
		return None; // (no digits)
	}
	i = end;
	if matches!(b.get(i), Some(b'e' | b'E')) {
		let j = if matches!(b.get(i + 1), Some(b'+' | b'-')) { i + 2 } else { i + 1 };
		let k = digits(j);
		if k > j {
			i = k;
		}
	}
	s[..i].parse().ok().map(|v| (v, &s[i..]))
}

pub fn param_text(s: &Subject, r: &mut Report) {
	let params = s.params();
	if !params.is_empty() && params.iter().all(|d| d.label.is_null() && d.hover.is_null() && d.icon.is_null()) {
		r.skip("its parameters have no text (a component built without it: AWVA_PARAM_TEXT 0, no-param-text)");
		return;
	}
	for d in params {
		let n = text(d.name);
		let (label, hover, icon) = (text(d.label), text(d.hover), text(d.icon));
		check!(r, !label.is_empty(), "{n}: a label");
		check!(r, !hover.is_empty(), "{n}: a hover text");
		// a concept, or concept+modifier: lower case, digits and '-' (assets/icons, docs/icons.md)
		check!(r, !icon.is_empty(), "{n}: an icon");
		check!(r, icon.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'+'), "{n}: the icon {icon}");
		check!(r, icon.matches('+').count() <= 1 && !icon.starts_with('+') && !icon.ends_with('+'), "{n}: the icon {icon}");
		check!(r, range_stated_is(d), "{n}: the range its hover text states is {} .. {}: \"{hover}\"", d.min, d.max);
	}
}

#[cfg(test)]
mod tests {
	use super::leading_number;

	#[test]
	fn a_number_as_strtof_reads_it() {
		assert_eq!(leading_number("0 to 4 Hz."), Some((0.0, " to 4 Hz.")));
		assert_eq!(leading_number("80."), Some((80.0, "")));
		assert_eq!(leading_number("-20.5 dB"), Some((-20.5, " dB")));
		assert_eq!(leading_number("1e3 x"), Some((1000.0, " x")));
		assert_eq!(leading_number("2 env"), Some((2.0, " env")));
		assert_eq!(leading_number(".5"), Some((0.5, "")));
		assert_eq!(leading_number("x"), None);
		assert_eq!(leading_number("."), None);
	}
}
