// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_conformance: the component ABI's conformance checks (nsc.h; docs/conformance.md) on any
//! component library, awva's own or another's, a PC's or an embedded host's (max_events 0).
//!
//! Usage: awva_conformance <engine> [--check TAG]... [--known=TAG,...] [--expect=HASH]
//!        awva_conformance --list
//!   <engine>          a component library's path (or an engine linked in, by name)
//!   --check TAG       the check to run (repeatable; default: every one)
//!   --known=TAG,...   checks known to fail on this component: reported as warnings, not failures,
//!                     until the component is fixed
//!   --expect=HASH     the standard performance's render hash (the check "hash" prints it)
//!   --list            the checks' tags, one a line (what each guarantees: --help)
//! Exit 0: every check run passed; 1: one failed; 2: bad arguments or no component.
use std::process::ExitCode;

use awva_sdk::conformance::{CHECKS, Check, Options, check, run};
use awva_sdk::engines::engine;

fn usage() -> ! {
	eprintln!("usage: awva_conformance <component library> [--check TAG]... [--known=TAG,...] [--expect=HASH] | --list | --help");
	std::process::exit(2)
}

fn main() -> ExitCode {
	let (mut library, mut chosen, mut opt) = (None, Vec::<&Check>::new(), Options::default());
	let mut it = std::env::args().skip(1);
	while let Some(a) = it.next() {
		if let Some(v) = a.strip_prefix("--known=") {
			opt.known = v.split(',').filter(|t| !t.is_empty()).map(String::from).collect();
		} else if let Some(v) = a.strip_prefix("--expect=") {
			opt.expect = Some(v.to_string());
		} else if a == "--check" {
			let tag = it.next().unwrap_or_else(|| usage());
			chosen.push(check(&tag).unwrap_or_else(|| {
				eprintln!("awva_conformance: no check \"{tag}\" (--list)");
				std::process::exit(2)
			}));
		} else if a == "--list" {
			CHECKS.iter().for_each(|c| println!("{}", c.tag));
			return ExitCode::SUCCESS;
		} else if a == "--help" || a == "-h" {
			CHECKS.iter().for_each(|c| println!("{:<17} {}", c.tag, c.guarantees));
			return ExitCode::SUCCESS;
		} else if a.starts_with('-') || library.is_some() {
			usage();
		} else {
			library = Some(a);
		}
	}
	let library = library.unwrap_or_else(|| usage());
	let e = engine(&library).unwrap_or_else(|m| {
		eprintln!("awva_conformance: {m}");
		std::process::exit(2)
	});
	if chosen.is_empty() {
		chosen = CHECKS.iter().collect();
	}
	let mut failed = 0;
	for k in chosen {
		let o = run(e.c, k, &opt);
		println!("{} {}: {}", e.c.id(), k.tag, if o.passed() { "passed" } else { "FAILED" });
		for (what, lines) in [("failed", &o.failures), ("warning", &o.warnings), ("", &o.notes)] {
			for l in lines {
				println!("  {}{l}", if what.is_empty() { String::new() } else { format!("{what}: ") });
			}
		}
		failed += !o.passed() as usize;
	}
	if failed > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
