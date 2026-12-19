// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// One source for the app's look and the plugins' editor's, so the two never drift:
//   the design tokens (app/design/tokens.json)  -> app/awva-app/src/tokens.rs,
//                                                  plugins/awva-plugin/src/editor/tokens.rs and
//                                                  plugins/tests/design_tokens.h (the test hosts')
//   the parameters' icons (assets/icons/*.svg)  -> app/awva-app/src/param_icons.rs and
//                                                  plugins/awva-plugin/src/editor/param_icons.rs
//
//   cargo run -p awva-gen          (in app/: writes the five files)
//   cargo test -p awva-gen         (checks they are current)
//
// Each icon becomes a list of shapes on its 24 x 24 grid, drawn with round caps and joins at a
// line of 1.5 grid units (the SVGs' own): a polyline (a path, its curves and arcs flattened; a
// dashed one as its dashes), a stroked circle or a filled disc. Encoded as one list of numbers:
//   0 n x0 y0 .. x(n-1) y(n-1)   a polyline of n points
//   1 cx cy r                    a circle
//   2 cx cy r                    a disc
// A parameter's icon "concept+modifier" is the concept, a disc of the background at (19, 19) r 5.5,
// then "mod-<modifier>" (docs/icons.md).
use std::path::{Path, PathBuf};

mod icons;
mod tokens;

/// the repository's root (app/awva-gen/../..)
pub fn root() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// every generated file: its path (from the root) and what it must hold
pub fn outputs() -> Vec<(&'static str, String)> {
	let t = tokens::read(&root().join("app/design/tokens.json"));
	let i = icons::read(&root().join("assets/icons"));
	vec![
		("app/awva-app/src/tokens.rs", tokens::rust(&t)),
		("plugins/awva-plugin/src/editor/tokens.rs", tokens::plugin_rust(&t)),
		("plugins/tests/design_tokens.h", tokens::cpp(&t)),
		("app/awva-app/src/param_icons.rs", icons::rust(&i)),
		("plugins/awva-plugin/src/editor/param_icons.rs", icons::rust(&i)),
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
			assert!(have == text, "{path} is stale: run `cargo run -p awva-gen` in app/");
		}
	}
}
