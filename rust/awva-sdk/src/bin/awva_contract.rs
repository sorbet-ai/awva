// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_contract: the engine contract suite (docs/conformance.md) on one engine, through
//! awva-host as every host plays it: one check, or every check of the suite in turn.
//!
//! Usage: awva_contract --engine NAME|LIBRARY [--check NAME[,NAME...]] [options]
//!        awva_contract --list
//!   --engine      an engine linked in by name: its embedded component under test, its PC
//!                 component for the checks of its MIDI side; or a component library's path (an
//!                 engine of another project, built by awva_add_component), the checks of a MIDI
//!                 side skipped when it has none. What the checks allow the engine is its
//!                 conformance table: a linked engine's, or the library's export awva_conformance()
//!                 (engine.h's Conformance); a library without it is held to engine.h's defaults.
//!   --check       the checks to run (--list shows them; "soak" is the long run, never run
//!                 unless named: AWVA_SOAK_SECONDS, default 60); default every check but the soak
//!   --voices N    the voices the checks play (default 10; at most the engine's max_voices)
//!   --known TAGS  the engine's known failures, reported, not failed: a check's tag ("tuning") or a
//!                 check's on one preset ("tuning:flute"), separated by commas
//!   --presets DIR the factory presets as files, DIR/<engine>/<NN>-<name>.preset.json (presets.files
//!                 is skipped without it)
//!   --profile H,S,B,I,R,V  the host profile the profile check fits the engine to: its hot, stream
//!                 and bulk bytes, reference instructions a second, sample rate and voices
//!                 (default: a 480 MHz Cortex-M7, 10 voices at 48828 Hz, 128/256/512 KB)
//!   --list        the checks of the suite, one a line, and exit
//! Exit 0: passed (or known failures only); 1: a check failed; 77: skipped (it doesn't apply to
//! this engine, the reason on stdout: ctest's SKIP_RETURN_CODE); 2: bad arguments.
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use awva_sdk::contract::profile::HostProfile;
use awva_sdk::contract::{Check, Subject, Verdict, checks, find, run};
use awva_sdk::engines::engine;

fn fail(msg: impl AsRef<str>) -> ! {
	eprintln!("awva_contract: {}", msg.as_ref());
	std::process::exit(2)
}

fn main() -> ExitCode {
	let (mut name, mut picked, mut known, mut presets) = (None::<String>, None::<Vec<&'static Check>>, Vec::new(), None::<PathBuf>);
	let (mut voices, mut profile) = (10i32, HostProfile::example());
	let mut it = std::env::args().skip(1);
	while let Some(s) = it.next() {
		let mut next = || it.next().unwrap_or_else(|| fail(format!("{s} needs a value")));
		match s.as_str() {
			"--engine" => name = Some(next()),
			"--check" => {
				let names = next();
				picked = Some(
					names.split(',').map(|n| find(n).unwrap_or_else(|| fail(format!("no check \"{n}\" (--list shows them)")))).collect(),
				);
			}
			"--voices" => voices = next().parse().ok().filter(|&n| n >= 1).unwrap_or_else(|| fail("--voices: a whole number, 1 or more")),
			"--known" => known = next().split(',').filter(|t| !t.is_empty()).map(String::from).collect(),
			"--presets" => presets = Some(next().into()),
			"--profile" => {
				let p = next();
				profile = HostProfile::parse(&p)
					.unwrap_or_else(|| fail(format!("--profile {p}: six numbers, hot,stream,bulk,instructions_per_s,rate,voices")));
			}
			"--list" => {
				for c in checks() {
					println!("{}", c.name);
				}
				return ExitCode::SUCCESS;
			}
			_ => fail(format!("unknown argument {s} (see the usage at the top of rust/awva-sdk/src/bin/awva_contract.rs)")),
		}
	}
	let name = name.unwrap_or_else(|| fail("no --engine"));
	let e = engine(&name).unwrap_or_else(|why| fail(why));
	let s = Subject::new(&e, voices, known, presets, profile);
	println!(
		"{} ({}), {} voices; what it is allowed: {}; known failures: {}",
		s.name(),
		e.source,
		s.voices,
		if e.conformance.is_some() { "its conformance table" } else { "engine.h's defaults (the library has no awva_conformance())" },
		if s.known.is_empty() { "none".into() } else { s.known.join(", ") }
	);
	let picked = picked.unwrap_or_else(|| checks().iter().collect());
	let (mut failed, mut skipped) = (0, 0);
	for c in &picked {
		let t0 = Instant::now();
		println!("--- {}", c.name);
		let verdict = run(&s, c);
		let took = t0.elapsed().as_secs_f64();
		match verdict {
			Verdict::Passed => println!("{}: passed ({took:.2} s)", c.name),
			Verdict::Failed(n) => {
				failed += 1;
				println!("{}: FAILED, {n} failures ({took:.2} s)", c.name);
			}
			Verdict::Skipped(why) => {
				skipped += 1;
				println!("{}: skipped: {why}", c.name);
			}
		}
	}
	if failed > 0 {
		println!("{failed} of {} checks failed", picked.len());
		ExitCode::FAILURE
	} else if skipped == picked.len() {
		ExitCode::from(77)
	} else {
		ExitCode::SUCCESS
	}
}
