// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// One source for the app's look and the plugins' editor's, so the two never drift:
//   the design tokens (app/design/tokens.json)  -> app/desktop/src/design/tokens.rs (awva-desktop's design) and
//                                                  plugins/tests/design_tokens.h (the test hosts')
//   the parameters' icons (assets/icons/*.svg)  -> app/icons/src/shapes.rs (awva-icons: the SVGs
//                                                  flattened by its svg.rs)
//
//   cargo run -p awva-gen          (writes the three files)
//   cargo test -p awva-gen         (checks they are current)
use std::path::{Path, PathBuf};

mod tokens;

/// the repository's root (app/awva-gen/../..)
pub fn root() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// every generated file: its path (from the root) and what it must hold
pub fn outputs() -> Vec<(&'static str, String)> {
	let t = tokens::read(&root().join("app/design/tokens.json"));
	let i = awva_icons::svg::read(&root().join("assets/icons"));
	vec![
		("app/desktop/src/design/tokens.rs", tokens::rust(&t)),
		("plugins/tests/design_tokens.h", tokens::cpp(&t)),
		("app/icons/src/shapes.rs", awva_icons::svg::rust(&i)),
	]
}

fn main() {
	for (path, text) in outputs() {
		std::fs::write(root().join(path), text).unwrap_or_else(|e| panic!("{path}: {e}"));
		println!("wrote {path}");
	}
}

#[cfg(test)]
mod tests {
	#[test]
	fn the_generated_files_are_current() {
		for (path, text) in super::outputs() {
			let have = std::fs::read_to_string(super::root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}")).replace("\r\n", "\n");
			assert!(have == text, "{path} is stale: run `cargo run -p awva-gen`");
		}
	}
}
