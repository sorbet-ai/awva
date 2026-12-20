// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva-package: the packager (docs/packages.md).
//!   awva-package module <module.elf> <out.nscm> --objdump <objdump> --stackcheck <stackcheck.py>
//!                       [--python <python>] --limits <host limits header>
//!       an embedded module's image payload, from its ELF (linked at 0 by the host's module.ld),
//!       its stack measured by the host's checker, refused when the host would refuse it
//!   awva-package host <library> <manifest.json> <tag> <toolchain> <out.nscm> [--midi <events>,<note ids>]
//!       a PC image payload: the component's library, its header from nsc_manifest's JSON
//!   awva-package package <out.awvapkg> [--image <tag>=<x.nscm>]... [--manifest <id.json>] [--engine <id>]
//!                        [--label <text>] [--awva <commit>] [--presets <dir>] [--preset <stem>=<file>]...
//!       the package: the manifest, an image per target, the preset files; with no image a
//!       presets-only package for --engine
//!   awva-package show <x.awvapkg | x.nscm>
//! Exit 1 with the reason on stderr when something is refused, 2 for bad arguments.
use std::path::PathBuf;
use std::process::ExitCode;

use awva_package::Error;
use awva_package::pack::{self, HostArgs, ModuleArgs, PackageArgs, StackCheck};

/// why a command didn't run: its arguments (exit 2), or a refusal (exit 1)
enum Failure {
	Usage(String),
	Refused(Error),
}

impl From<String> for Failure {
	fn from(s: String) -> Failure {
		Failure::Usage(s)
	}
}

impl From<&str> for Failure {
	fn from(s: &str) -> Failure {
		Failure::Usage(s.into())
	}
}

impl From<Error> for Failure {
	fn from(e: Error) -> Failure {
		Failure::Refused(e)
	}
}

fn usage(msg: &str) -> ExitCode {
	eprintln!("awva-package: {msg} (the usage: rust/awva-package/src/main.rs)");
	ExitCode::from(2)
}

/// a command's positional arguments and its options (--name value, repeatable)
struct Args {
	pos: Vec<String>,
	opts: Vec<(String, String)>,
}

impl Args {
	fn parse(a: &[String], known: &[&str]) -> Result<Args, String> {
		let (mut pos, mut opts) = (Vec::new(), Vec::new());
		let mut i = 0;
		while i < a.len() {
			if let Some(name) = a[i].strip_prefix("--") {
				if !known.contains(&name) {
					return Err(format!("unknown option --{name}"));
				}
				let v = a.get(i + 1).ok_or_else(|| format!("--{name} needs a value"))?;
				opts.push((name.to_string(), v.clone()));
				i += 2;
			} else {
				pos.push(a[i].clone());
				i += 1;
			}
		}
		Ok(Args { pos, opts })
	}
	fn one(&self, name: &str) -> Option<String> {
		self.opts.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone())
	}
	fn all(&self, name: &str) -> Vec<String> {
		self.opts.iter().filter(|(k, _)| k == name).map(|(_, v)| v.clone()).collect()
	}
	fn path(&self, name: &str) -> Option<PathBuf> {
		self.one(name).map(PathBuf::from)
	}
}

/// "a=b" as (a, b)
fn pair(s: &str, what: &str) -> Result<(String, PathBuf), String> {
	let (k, v) = s.split_once('=').ok_or_else(|| format!("{what} wants <name>=<file>, not {s}"))?;
	Ok((k.to_string(), PathBuf::from(v)))
}

fn run(cmd: &str, rest: &[String]) -> Result<String, Failure> {
	match cmd {
		"module" => {
			let a = Args::parse(rest, &["objdump", "stackcheck", "python", "limits"])?;
			let [elf, out] = <[String; 2]>::try_from(a.pos.clone()).map_err(|_| "module <module.elf> <out.nscm>".to_string())?;
			let need = |name: &str| a.path(name).ok_or_else(|| format!("module needs --{name}"));
			let python = a.path("python").unwrap_or_else(|| "python3".into());
			let stack = StackCheck { objdump: need("objdump")?, stackcheck: need("stackcheck")?, python };
			Ok(pack::module(&ModuleArgs { elf: elf.into(), out: out.into(), stack, limits: need("limits")? })?)
		}
		"host" => {
			let a = Args::parse(rest, &["midi"])?;
			let [library, manifest, tag, toolchain, out] = <[String; 5]>::try_from(a.pos.clone())
				.map_err(|_| "host <library> <manifest.json> <tag> <toolchain> <out.nscm>".to_string())?;
			let midi = match a.one("midi") {
				Some(m) => {
					let (e, n) = m.split_once(',').ok_or("--midi <events>,<note ids>")?;
					Some((e.parse().map_err(|_| "--midi <events>,<note ids>")?, n.parse().map_err(|_| "--midi <events>,<note ids>")?))
				}
				None => None,
			};
			Ok(pack::host(&HostArgs { library: library.into(), manifest: manifest.into(), tag, toolchain, out: out.into(), midi })?)
		}
		"package" => {
			let a = Args::parse(rest, &["image", "manifest", "engine", "label", "awva", "presets", "preset"])?;
			let [out] = <[String; 1]>::try_from(a.pos.clone()).map_err(|_| "package <out.awvapkg>".to_string())?;
			Ok(pack::package(&PackageArgs {
				out: out.into(),
				images: a.all("image").iter().map(|s| pair(s, "--image")).collect::<Result<_, _>>()?,
				manifest: a.path("manifest"),
				engine: a.one("engine"),
				label: a.one("label"),
				awva: a.one("awva"),
				presets: a.path("presets"),
				preset: a.all("preset").iter().map(|s| pair(s, "--preset")).collect::<Result<_, _>>()?,
			})?)
		}
		"show" => {
			let a = Args::parse(rest, &[])?;
			let [file] = <[String; 1]>::try_from(a.pos.clone()).map_err(|_| "show <x.awvapkg | x.nscm>".to_string())?;
			Ok(pack::show(file.as_ref())?)
		}
		_ => Err(format!("no command {cmd}: module, host, package or show").into()),
	}
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let Some(cmd) = args.first() else { return usage("no command: module, host, package or show") };
	match run(cmd, &args[1..]) {
		Err(Failure::Usage(e)) => usage(&e),
		Ok(msg) => {
			println!("{msg}");
			ExitCode::SUCCESS
		}
		Err(Failure::Refused(e)) => {
			eprintln!("awva-package {cmd}: {e}");
			ExitCode::FAILURE
		}
	}
}
