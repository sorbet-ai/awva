// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// AWVA_VERSION: the version the components report (nsc_desc.version), by tools/commit.cmake's
// rule, the one place it is read (AWVA_VERSION when the build gives it, else git describe of awva,
// else "unknown"): a component built by plain cargo reports what the CMake build's report. Built
// again after a commit or a checkout (HEAD's reflog changes).
use std::process::Command;

fn main() {
	let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("the manifest's folder")).join("../..");
	let script = root.join("tools/commit.cmake");
	println!("cargo:rerun-if-changed={}", script.display());
	println!("cargo:rerun-if-env-changed=AWVA_VERSION");
	println!("cargo:rerun-if-env-changed=CMAKE");
	// (the rule's first step: a version the build gives, as awva_rust.cmake does from awva_commit)
	if let Ok(v) = std::env::var("AWVA_VERSION")
		&& !v.is_empty()
	{
		println!("cargo:rustc-env=AWVA_VERSION={v}");
		return;
	}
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
	println!("cargo:rustc-env=AWVA_VERSION={}", line("version ").expect("tools/commit.cmake: a version"));
}
