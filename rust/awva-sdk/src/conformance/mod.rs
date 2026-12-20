// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component ABI's conformance checks (nsc.h; docs/conformance.md) on any component, awva's or
//! another's: what every host may rely on. Each check has a tag (its ctest name's last part, what
//! --check and --known take) and says what it guarantees (CHECKS).
//!   subject.rs   the component under test: an instance in guarded regions, its raw calls
//!   play.rs      the performances, and the checks' host that renders them the component's way
//!   checks.rs    the checks
//! A component without a MIDI side (max_events 0: an embedded host's, a board module's) is played
//! through a host's voices (process_voices); the checks of the MIDI side itself (call sizes, late
//! events, note ids, preset files) don't apply to it, and `embedded` checks what it does instead.
use std::fmt::Display;

use awva_host::Component;

mod checks;
mod play;
mod subject;

/// A check: its tag, what it guarantees, and its run
pub struct Check {
	pub tag: &'static str,
	pub guarantees: &'static str,
	run: fn(&mut Run) -> Checked,
}

/// every check, in the order they run
pub static CHECKS: &[Check] = &[
	Check {
		tag: "descriptor",
		guarantees: "the descriptor is complete and consistent: ids, names, ranges, kinds, defaults inside their ranges, presets, heroes that name parameters, param_index",
		run: checks::descriptor,
	},
	Check {
		tag: "rates",
		guarantees: "init() takes every rate in min_rate .. max_rate and 1 .. max_voices voices and refuses (-1) the others; at each rate a chord is finite, bounded, sounds, and is silent and idle within the tail",
		run: checks::rates,
	},
	Check { tag: "init", guarantees: "silent and idle with no input; a note sounds, in every preset", run: checks::init },
	Check {
		tag: "reset",
		guarantees: "reset() goes back to silence with the parameters and the preset kept; then it plays as a fresh instance with them, bit for bit",
		run: checks::reset,
	},
	Check {
		tag: "parameters",
		guarantees: "the declared defaults are the values after init(), bit for bit; writes clamp (infinities too), round by kind, ignore NaN, refuse an index out of range; every preset's values are inside the ranges",
		run: checks::parameters,
	},
	Check {
		tag: "presets",
		guarantees: "each preset is set and reads back; switching while notes sound stays finite and bounded",
		run: checks::presets,
	},
	Check {
		tag: "determinism",
		guarantees: "the same events give the same samples; two instances played block by block share nothing",
		run: checks::determinism,
	},
	Check {
		tag: "blocks",
		guarantees: "a host's block size makes no difference: blocks of 1, 7, 33, 256 frames and of random sizes, with late events at their negative frames, render the samples of events given on time, bit for bit (44.1 and 48 kHz); a negative frame in the first block is frame 0",
		run: checks::blocks,
	},
	Check {
		tag: "frames",
		guarantees: "process() at any frame count: calls of 1, 33, 256, 480 frames and of random sizes, each with the events in it at their frames, render the 32-frame calls' samples bit for bit (44.1 and 48 kHz, MIDI taken every block and at 500 Hz)",
		run: checks::frames,
	},
	Check {
		tag: "note_ids",
		guarantees: "every Note On's id comes back from ended() exactly once: through voice stealing, re-struck keys and more notes than max_note_ids",
		run: checks::note_ids,
	},
	Check {
		tag: "note_ids.presets",
		guarantees: "every id comes back exactly once while the presets change under the notes",
		run: checks::note_ids_presets,
	},
	Check {
		tag: "note_ids.reset",
		guarantees: "every id comes back exactly once when reset() comes while notes sound",
		run: checks::note_ids_reset,
	},
	Check {
		tag: "note_ids.queue",
		guarantees: "every id comes back exactly once when max_events Note Ons wait for a control step and more come before it",
		run: checks::note_ids_queue,
	},
	Check {
		tag: "ended",
		guarantees: "a note's id comes back when the note has ended, not before: never while its key is held; within the tail of its release; at once when another Note On takes its key or more notes than are held or tracked come",
		run: checks::ended,
	},
	Check {
		tag: "output",
		guarantees: "(with the parameter \"output\") its default is 1; at 1 the samples are untouched, at 0.5 and 2 exactly half and double",
		run: checks::output,
	},
	Check {
		tag: "silence",
		guarantees: "after the tail no subnormal sample (it costs a host time for nothing heard) and nothing above -120 dBFS; whether it is exactly 0, reported",
		run: checks::silence,
	},
	Check {
		tag: "memory",
		guarantees: "random playing, parameter writes (extremes, NaN) and presets at the lowest, 48 kHz and highest rate: finite, bounded, and no byte written outside the three regions",
		run: checks::memory,
	},
	Check {
		tag: "voices",
		guarantees: "process_voices(): silent at rest, a pressed voice sounds, the same controls give the same samples",
		run: checks::voices,
	},
	Check {
		tag: "load_values",
		guarantees: "load_values() takes num_params - 1 values and refuses another count, nothing changed; each preset's values load as they read back, and bit for bit as its preset file does (values and sound)",
		run: checks::load_values,
	},
	Check {
		tag: "preset_files",
		guarantees: "save_preset() writes each preset whole or not at all (0 when it doesn't fit); load_preset() of it is exact (values, the same file again, the same sound); another engine's preset and text that isn't one are refused with nothing changed",
		run: checks::preset_files,
	},
	Check {
		tag: "embedded",
		guarantees: "(a component without a MIDI side, max_events 0) it says so (no note ids, no notes), process() is silence at any frame count, ended() gives nothing, no mono, presets as text refused",
		run: checks::embedded,
	},
	Check {
		tag: "hash",
		guarantees: "the standard performance's render hash (FNV-1a 64 of the float bits, as awva_render's), printed; with --expect, checked",
		run: checks::hash,
	},
];

/// the check of a tag
pub fn check(tag: &str) -> Option<&'static Check> {
	CHECKS.iter().find(|c| c.tag == tag)
}

/// How the checks are run on a component
#[derive(Default)]
pub struct Options {
	/// checks known to fail on this component (their tags): reported as warnings, not failures,
	/// until it is fixed
	pub known: Vec<String>,
	/// the standard performance's render hash, hex (the hash check)
	pub expect: Option<String>,
}

/// What a check found
#[derive(Default, Debug)]
pub struct Outcome {
	pub failures: Vec<String>,
	/// known failures, and known ones that pass here
	pub warnings: Vec<String>,
	/// what it reports besides
	pub notes: Vec<String>,
}

impl Outcome {
	pub fn passed(&self) -> bool {
		self.failures.is_empty()
	}
}

/// a requirement failed: the check stops there
pub struct Stop;
type Checked = Result<(), Stop>;

/// A check under way: the component, and what it has found
pub struct Run<'a> {
	pub c: Component,
	tag: &'static str,
	opt: &'a Options,
	found: Outcome,
}

impl Run<'_> {
	/// a condition of the check: false is a failure, said by `what`
	pub fn check(&mut self, ok: bool, what: impl Display) -> bool {
		if !ok {
			self.found.failures.push(what.to_string());
		}
		ok
	}
	/// a condition the rest of the check needs: false stops it
	pub fn require(&mut self, ok: bool, what: impl Display) -> Checked {
		if self.check(ok, what) { Ok(()) } else { Err(Stop) }
	}
	/// a condition the check's known failure (--known) covers: then a warning, not a failure
	pub fn conform(&mut self, ok: bool, what: impl Display) {
		if !self.opt.known.iter().any(|k| k == self.tag) {
			self.check(ok, what);
		} else if ok {
			self.found.warnings.push(format!("known failure [{}] passes here: {what}", self.tag));
		} else {
			self.found.warnings.push(format!("known failure [{}] (--known): {what}", self.tag));
		}
	}
	pub fn note(&mut self, what: impl Display) {
		self.found.notes.push(what.to_string());
	}
	pub fn expect(&self) -> Option<&str> {
		self.opt.expect.as_deref()
	}
}

/// one check on the component
pub fn run(c: Component, check: &Check, opt: &Options) -> Outcome {
	let mut r = Run { c, tag: check.tag, opt, found: Outcome::default() };
	let _ = (check.run)(&mut r); // (a Stop is among the failures)
	r.found
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engines::linked;

	#[test]
	fn every_tag_is_one_ctest_name_part() {
		for c in CHECKS {
			assert!(c.tag.bytes().all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'.'), "{}: [a-z_.]", c.tag);
			assert_eq!(check(c.tag).map(|k| k.tag), Some(c.tag), "{}: one check of a tag", c.tag);
		}
	}

	/// every check on a component, its failures
	fn failures(c: Component) -> Vec<String> {
		CHECKS.iter().flat_map(|k| run(c, k, &Options::default()).failures.into_iter().map(move |f| format!("{}: {f}", k.tag))).collect()
	}

	#[test]
	fn sine_conforms_full_and_embedded() {
		let sine = linked("sine").expect("sine");
		assert_eq!(failures(sine.component()), Vec::<String>::new());
		assert_eq!(failures(Component::new(sine.embedded).expect("embedded")), Vec::<String>::new());
	}

	#[test]
	fn an_embedded_component_through_a_hosts_voices_sounds_as_the_full_ones_midi_side() {
		let sine = linked("sine").expect("sine");
		let hash = |c| run(c, check("hash").expect("hash"), &Options::default()).notes;
		let (full, embedded) = (hash(sine.component()), hash(Component::new(sine.embedded).expect("embedded")));
		assert_eq!(full, embedded);
		assert!(full[0].contains("hash "), "{full:?}");
	}

	// --- the checks catch what they guard: sine's component with one call broken -------------------

	use awva_component::abi::{NscComponent, NscEvent};
	use std::ffi::c_void;

	const SINE: &NscComponent = &awva_sine::awva_sine_full;

	/// sine's component with some of its calls replaced
	fn broken(change: impl FnOnce(&mut NscComponent)) -> Component {
		// SAFETY: a table of function pointers and a descriptor pointer: a copy is a second table of them
		let mut t = unsafe { std::ptr::read(SINE) };
		change(&mut t);
		Component::new(Box::leak(Box::new(t))).expect("this ABI")
	}

	/// the checks that fail
	fn failing(c: Component, tags: &[&str]) -> Vec<&'static str> {
		tags.iter().map(|t| check(t).expect("a check")).filter(|k| !run(c, k, &Options::default()).passed()).map(|k| k.tag).collect()
	}

	unsafe extern "C" fn no_ids(_: *mut c_void, _: *mut i32, _: i32) -> i32 {
		0
	}
	unsafe extern "C" fn no_reset(_: *mut c_void) {}
	unsafe extern "C" fn any_count(s: *mut c_void, v: *const f32, _: i32) -> i32 {
		// SAFETY: the checks pass at least num_params - 1 values
		unsafe { (SINE.load_values)(s, v, (*SINE.desc).num_params - 1) }
	}
	/// process() that loses late events (negative frames) and those past the first block
	unsafe extern "C" fn first_block_only(s: *mut c_void, n: i32, ev: *const NscEvent, k: i32, out: *const *mut f32) {
		// SAFETY: k events
		let kept: Vec<NscEvent> =
			unsafe { std::slice::from_raw_parts(ev, k as usize) }.iter().filter(|e| (0..32).contains(&e.frame)).copied().collect();
		// SAFETY: the call's own arguments, fewer events
		unsafe { (SINE.process)(s, n, kept.as_ptr(), kept.len() as i32, out) }
	}
	/// init() that writes a byte past the state's region
	unsafe extern "C" fn init_past(s: *mut c_void, t: *mut c_void, b: *mut c_void, c: *const awva_component::abi::NscConfig) -> i32 {
		// SAFETY: the host's regions; the byte past the state is the checks' guard
		unsafe {
			*s.cast::<u8>().add((*SINE.desc).hot_bytes as usize) = 0;
			(SINE.init)(s, t, b, c)
		}
	}

	#[test]
	fn the_checks_fail_a_broken_component() {
		let tags = ["note_ids", "ended", "reset", "load_values", "blocks", "frames", "memory", "rates"];
		assert_eq!(failing(broken(|t| t.ended = no_ids), &tags), ["note_ids", "ended"]);
		assert_eq!(failing(broken(|t| t.reset = no_reset), &tags), ["reset"]);
		assert_eq!(failing(broken(|t| t.load_values = any_count), &tags), ["load_values"]);
		assert_eq!(failing(broken(|t| t.process = first_block_only), &tags), ["blocks", "frames"]);
		assert_eq!(failing(broken(|t| t.init = init_past), &tags), ["reset", "memory", "rates"]);
	}

	#[test]
	fn a_known_failure_warns_and_says_when_it_passes() {
		let opt = Options { known: vec!["silence".into()], expect: None };
		let mut r = Run { c: linked("sine").expect("sine").component(), tag: "silence", opt: &opt, found: Outcome::default() };
		r.conform(false, "a subnormal");
		r.conform(true, "quiet");
		assert!(r.found.passed());
		assert_eq!(r.found.warnings, ["known failure [silence] (--known): a subnormal", "known failure [silence] passes here: quiet"]);
	}
}
