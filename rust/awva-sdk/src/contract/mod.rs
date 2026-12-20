// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engine contract suite (docs/conformance.md): every check on one engine, as a component
//! played through awva-host. The engine under test is its component as a board runs it (a linked
//! engine's embedded profile; a library as it is): its voices' controls into process_voices, in the
//! host's floating-point mode (subnormals kept) unless a check is about the host's guard. A check
//! that needs the engine's MIDI side plays its PC component (a linked engine's full profile; a
//! library's own when it has one, else the check is skipped). What the checks allow an engine is its
//! conformance table (engine.h Conformance).
//!   play.rs         the instance under test, the keys, the phrases, random playing
//!   measure.rs      a tone's detune, a note's frequency, clicks, a sample as 24-bit PCM
//!   profile.rs      a host's limits (the profile check)
//!   preset_file.rs  preset files as a host reads and writes them (load_values)
//!   checks/         the checks, by subject
use std::fmt::Display;
use std::path::PathBuf;

use awva_component::abi::{NscDesc, NscParam};
use awva_component::conformance::{CConformance, CTuning};
use awva_host::{Component, text};

use crate::engines::Engine;

mod checks;
pub mod measure;
pub mod play;
pub mod preset_file;
pub mod profile;

use play::{SR, Under};
use profile::HostProfile;

/// every voice at full pressure, 10 voices (Subject::peak_playing)
const PEAK_PLAYING: f32 = 8.0;

/// The engine under test, and what the run allows it
pub struct Subject {
	/// its component as a board runs it
	pub c: Component,
	/// its MIDI side: the same engine's PC component (None: it has none)
	pub midi: Option<Component>,
	/// what the checks allow it
	pub conformance: &'static CConformance,
	/// the voices the checks play (the run's, at most the engine's)
	pub voices: i32,
	/// its known failures: a check's tag ("tuning") or a check's on one preset ("tuning:flute")
	pub known: Vec<String>,
	/// its factory presets as files (presets/<engine>/<NN>-<name>.preset.json)
	pub presets_dir: Option<PathBuf>,
	pub profile: HostProfile,
}

impl Subject {
	/// e under test at that many voices (at most its own), with its known failures
	pub fn new(e: &Engine, voices: i32, known: Vec<String>, presets_dir: Option<PathBuf>, profile: HostProfile) -> Subject {
		let (c, midi) = match e.linked {
			Some(l) => (Component::new(l.embedded).expect("a linked engine's embedded component is this ABI's"), Some(e.c)),
			None => (e.c, (e.c.desc().max_events > 0).then_some(e.c)),
		};
		let conformance = e.conformance.unwrap_or(&CConformance::DEFAULT);
		Subject { c, midi, conformance, voices: voices.min(c.desc().max_voices), known, presets_dir, profile }
	}
	pub fn name(&self) -> &'static str {
		self.c.id()
	}
	pub fn desc(&self) -> &'static NscDesc {
		self.c.desc()
	}
	/// the engine's parameters: the component's but the last, "output" (nsc.h)
	pub fn params(&self) -> &'static [NscParam] {
		let p = self.c.params();
		match p.last() {
			Some(o) if text(o.name) == "output" => &p[..p.len() - 1],
			_ => p,
		}
	}
	/// every preset, or -1 for an engine without presets
	pub fn presets(&self) -> Vec<i32> {
		let n = self.c.presets().len() as i32;
		if n == 0 { vec![-1] } else { (0..n).collect() }
	}
	/// the first and the last preset (one, when they are the same)
	pub fn ends(&self) -> Vec<i32> {
		let p = self.presets();
		let (a, b) = (p[0], p[p.len() - 1]);
		if a == b { vec![a] } else { vec![a, b] }
	}
	pub fn preset_name(&self, p: i32) -> Option<&'static str> {
		usize::try_from(p).ok().and_then(|i| self.c.presets().get(i)).map(|x| text(x.name))
	}
	/// "3 pad", or "(none)"
	pub fn label(&self, p: i32) -> String {
		self.preset_name(p).map_or_else(|| "(none)".into(), |n| format!("{p} {n}"))
	}
	/// the tuning preset p is checked to
	pub fn tuning(&self, p: i32) -> &CTuning {
		let name = self.preset_name(p).map(|n| std::ffi::CString::new(n).expect("a preset's name"));
		self.conformance.tuning_of(name.as_deref())
	}
	/// the bound on every voice at full pressure: PEAK_PLAYING for 10 voices, more voices in
	/// proportion (the voices sum: 16 at once may reach 16/10 of 10's)
	pub fn peak_playing(&self) -> f32 {
		PEAK_PLAYING * (self.voices as f32 / 10.0).max(1.0)
	}
	/// extreme but legal parameters may be loud: only blow-ups fail (the declared bound)
	pub fn peak_fuzz(&self) -> f32 {
		self.conformance.fuzz_peak
	}
	/// a fresh instance at 48 kHz in preset p (-1: none), subnormals kept
	pub fn fresh(&self, p: i32) -> Under {
		self.fresh_at(p, SR, false)
	}
	/// a fresh instance at a rate, subnormals kept or flushed (the host's guard)
	pub fn fresh_at(&self, p: i32, rate: i32, flushed: bool) -> Under {
		let mut e = Under::new(self.c, rate, self.voices, flushed);
		if p >= 0 {
			e.set_preset(p);
		}
		e
	}
	fn known(&self, tag: &str, p: i32) -> bool {
		let on_preset = self.preset_name(p).map(|n| format!("{tag}:{n}"));
		self.known.iter().any(|k| k == tag || Some(k) == on_preset.as_ref())
	}
}

/// A check's verdict as it goes: what failed, what it says
pub struct Report<'a> {
	s: &'a Subject,
	pub failures: usize,
	pub skipped: Option<String>,
}

impl Report<'_> {
	/// ok, or a failure that says what
	pub fn check(&mut self, ok: bool, what: impl FnOnce() -> String) -> bool {
		if !ok {
			self.failures += 1;
			println!("FAILED: {}", what());
		}
		ok
	}
	/// a failure that says what
	pub fn fail(&mut self, what: impl Display) {
		self.check(false, || what.to_string());
	}
	/// check, or for a known failure (Subject::known) a warning that says so, and one that says the
	/// failure is gone when ok: then drop it from the list
	pub fn conform(&mut self, tag: &str, p: i32, ok: bool, what: impl FnOnce() -> String) {
		if !self.s.known(tag, p) {
			self.check(ok, what);
		} else if ok {
			println!("known failure [{tag}] passes here: drop it from the list (sdk/tests/known_failures.cmake)");
		} else {
			println!("WARNING: known failure [{tag}] (sdk/tests/known_failures.cmake): {}", what());
		}
	}
	pub fn note(&self, what: impl Display) {
		println!("{what}");
	}
	/// the check doesn't apply to this engine: why
	pub fn skip(&mut self, why: impl Display) {
		self.skipped = Some(why.to_string());
	}
}

/// `check!(report, condition, "what", args...)`: the condition and what it means when it fails
macro_rules! check {
	($r:expr, $ok:expr, $($m:tt)+) => {
		$r.check($ok, || format!("{} ({})", format!($($m)+), stringify!($ok)))
	};
}
pub(crate) use check;

/// One check of the suite
pub struct Check {
	pub name: &'static str,
	pub run: fn(&Subject, &mut Report),
}

/// the suite, in order (the soak is not in it: SOAK)
pub fn checks() -> &'static [Check] {
	checks::ALL
}
/// the long run, only when asked for (ctest label soak)
pub const SOAK: Check = checks::SOAK;

/// a check by name
pub fn find(name: &str) -> Option<&'static Check> {
	checks().iter().chain(std::iter::once(&SOAK)).find(|c| c.name == name)
}

/// The verdict of one check
pub enum Verdict {
	Passed,
	Failed(usize),
	Skipped(String),
}

/// one check on the engine under test, its messages on stdout
pub fn run(s: &Subject, check: &Check) -> Verdict {
	let mut r = Report { s, failures: 0, skipped: None };
	(check.run)(s, &mut r);
	match (r.failures, r.skipped) {
		(0, Some(why)) => Verdict::Skipped(why),
		(0, None) => Verdict::Passed,
		(n, _) => Verdict::Failed(n),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engines::engine;

	#[test]
	fn every_check_has_a_name_ctest_takes_once() {
		let mut names: Vec<&str> = checks().iter().map(|c| c.name).collect();
		assert!(!names.contains(&SOAK.name), "the soak runs only when named");
		names.push(SOAK.name);
		for n in &names {
			assert!(!n.is_empty() && n.bytes().all(|c| c.is_ascii_lowercase() || c == b'.' || c == b'_'), "{n}");
			assert!(find(n).is_some_and(|c| c.name == *n));
		}
		names.sort();
		names.dedup();
		assert_eq!(names.len(), checks().len() + 1, "names of their own");
	}

	#[test]
	fn a_linked_engine_is_its_embedded_component_its_midi_side_the_full_one() {
		let e = engine("va").expect("va");
		let s = Subject::new(&e, 64, vec!["tuning:pad".into()], None, HostProfile::example());
		assert!(s.c != e.c && s.midi == Some(e.c) && s.c.desc().max_events == 0);
		assert_eq!(s.voices, s.c.desc().max_voices, "at most its own");
		assert_eq!(s.params().len() + 1, s.c.params().len(), "without output");
		let pad = s.c.presets().iter().position(|p| text(p.name) == "pad").expect("pad") as i32;
		assert!(s.known("tuning", pad) && !s.known("tuning", 0) && !s.known("tuning", -1) && !s.known("slur", pad));
	}
}
