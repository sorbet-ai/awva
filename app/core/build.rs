// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// AWVA_APP_AWVA_COMMIT: the awva commit the core is built from (this checkout's HEAD, all 40
// digits; "unknown" without git): a package's images must be built on it. Built again after a
// commit or a checkout (HEAD's reflog changes).
use std::process::Command;

fn git(root: &std::path::Path, args: &[&str]) -> Option<String> {
	let out = Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
	out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
	let root = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("the manifest's folder")).join("../..");
	let head = git(&root, &["rev-parse", "HEAD"]).filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()));
	if head.is_some()
		&& let Some(log) = git(&root, &["rev-parse", "--path-format=absolute", "--git-path", "logs/HEAD"])
		&& std::path::Path::new(&log).exists()
	{
		println!("cargo:rerun-if-changed={log}");
	}
	println!("cargo:rustc-env=AWVA_APP_AWVA_COMMIT={}", head.unwrap_or_else(|| "unknown".into()));
}
