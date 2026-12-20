// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// AWVA_COMMIT: the awva commit awva-host is built from, as tools/commit.cmake reads it (the one
// place awva's commit is read: the components' version and the packages' awva stamp come from it
// too): HEAD's 40 digits, "unknown" without git. A package's images must be built on it
// (load::package). Built again after a commit or a checkout (HEAD's reflog changes).
use std::process::Command;

fn main() {
	let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("the manifest's folder")).join("..");
	let script = root.join("tools/commit.cmake");
	println!("cargo:rerun-if-changed={}", script.display());
	println!("cargo:rerun-if-env-changed=CMAKE");
	let cmake = std::env::var("CMAKE").unwrap_or_else(|_| "cmake".into());
	let out = Command::new(&cmake).arg("-P").arg(&script).output().unwrap_or_else(|e| panic!("{cmake} -P {}: {e}", script.display()));
	assert!(out.status.success(), "{}: {}", script.display(), String::from_utf8_lossy(&out.stderr));
	let text = String::from_utf8_lossy(&out.stdout).into_owned();
	let line = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).map(str::trim).filter(|v| !v.is_empty());
	if let Some(log) = line("reflog ")
		&& std::path::Path::new(log).exists()
	{
		println!("cargo:rerun-if-changed={log}");
	}
	println!("cargo:rustc-env=AWVA_COMMIT={}", line("commit ").unwrap_or("unknown"));
}
