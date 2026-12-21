// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The parameters' icons (`assets/icons/*.svg`, `docs/icons.md`), drawn the same by every host: the
//! app, the plugins' editor, and any other product on awva (a git or path dependency on this crate,
//! `app/icons` in awva's repository, at the awva commit whose engines it shows).
//!
//! An engine's parameter names its icon (`nsc_param.icon`): a concept, `"<concept>"`, or a concept
//! with a modifier, `"<concept>+<modifier>"`. Its drawing is the concept's shapes, then a disc of the
//! background (the knockout) at (19, 19), radius 5.5, then the modifier's mark (`mod-<modifier>`),
//! on a 24 x 24 grid in lines of 1.5 grid units with round caps and joins.
//!
//! - [`has_param_icon`]: whether there is a drawing for a name (an engine built without its text has
//!   none: no icon is shown).
//! - [`draw_param_icon`]: draws one through a [`Draw`], at any size, in any renderer (the plugins'
//!   editor's tiny-skia canvas is one).
//! - feature `gpui`: `pen::Pen`, a pen on a GPUI window (lines with round ends and joins, arcs,
//!   discs: what the apps paint their own controls and icons with); `Pen::param_icon`, an icon drawn
//!   with it; `pen::param_icon`, an icon as a GPUI element. GPUI is the hosts' workspace's (one
//!   commit, `Cargo.toml`): a product on this crate pins the same one.
//! - feature `svg`: `svg::read` and `svg::rust`, the SVGs read and flattened to shapes: what
//!   `awva-gen` writes `src/shapes.rs` with (`cargo run -p awva-gen`; its test fails when the file
//!   is stale). No other product needs it: the shapes are in this crate.
//!
//! Another product depends on it by git at an awva commit, and gets that commit's icons:
//!
//! ```toml
//! awva-icons = { git = "https://github.com/sorbet-ai/awva", rev = "<commit>", features = ["gpui"] }
//! ```

#[rustfmt::skip]
mod shapes;
#[cfg(feature = "gpui")]
pub mod pen;
#[cfg(feature = "svg")]
pub mod svg;

/// What an icon is drawn with, at its size (every coordinate and width already scaled from the 24
/// grid): lines with round caps and joins, filled discs, in the foreground's colour; and the knockout,
/// a disc in the background's.
pub trait Draw {
	/// a polyline through its points (x, y)
	fn line(&mut self, pts: &[(f32, f32)], width: f32);
	/// a circle's line, centred on radius r
	fn circle(&mut self, cx: f32, cy: f32, r: f32, width: f32);
	fn disc(&mut self, cx: f32, cy: f32, r: f32);
	/// a disc of the background: where a modifier's mark goes over its concept
	fn knockout(&mut self, cx: f32, cy: f32, r: f32);
}

/// the knockout under a modifier's mark, on the 24 grid: (cx, cy, r)
const KNOCKOUT: (f32, f32, f32) = (19.0, 19.0, 5.5);
/// the lines' width on the 24 grid (the SVGs' own)
const LINE: f32 = 1.5;

/// an icon's shapes on the 24 grid by its file's name ("level", "mod-pedal"), as `src/shapes.rs`
/// encodes them: 0 n x0 y0 .. x(n-1) y(n-1) a polyline of n points, 1 cx cy r a circle, 2 cx cy r a
/// disc (svg.rs writes them)
fn shapes(name: &str) -> Option<&'static [f32]> {
	shapes::SHAPES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// a parameter's icon by its name: the concept's shapes and the modifier's (none for no modifier or
/// an unknown one); None for none or an unknown concept
fn param_shapes(name: &str) -> Option<(&'static [f32], Option<&'static [f32]>)> {
	let (concept, modifier) = name.split_once('+').map_or((name, None), |(c, m)| (c, Some(m)));
	Some((shapes(concept)?, modifier.and_then(|m| shapes(&format!("mod-{m}")))))
}

/// one icon's shapes at k units a grid unit
fn draw_shapes(d: &mut impl Draw, s: &[f32], k: f32) {
	let mut i = 0;
	while i < s.len() {
		if s[i] == 0.0 {
			let n = s[i + 1] as usize;
			let pts: Vec<(f32, f32)> = s[i + 2..i + 2 + 2 * n].as_chunks::<2>().0.iter().map(|p| (p[0] * k, p[1] * k)).collect();
			d.line(&pts, LINE * k);
			i += 2 + 2 * n;
		} else {
			let (cx, cy, r) = (s[i + 1] * k, s[i + 2] * k, s[i + 3] * k);
			if s[i] == 1.0 {
				d.circle(cx, cy, r, LINE * k)
			} else {
				d.disc(cx, cy, r)
			}
			i += 4;
		}
	}
}

/// whether `name` ("concept" or "concept+modifier") has a drawing: false for "" and an unknown concept
pub fn has_param_icon(name: &str) -> bool {
	param_shapes(name).is_some()
}

/// Draws the icon `name` ("concept" or "concept+modifier") at `size` units square, its top left at
/// the Draw's origin: the concept, then (for a known modifier) the knockout and the modifier's mark.
/// Nothing for none or an unknown concept.
pub fn draw_param_icon(d: &mut impl Draw, name: &str, size: f32) {
	let Some((concept, modifier)) = param_shapes(name) else { return };
	let k = size / 24.0;
	draw_shapes(d, concept, k);
	if let Some(m) = modifier {
		let (kx, ky, kr) = KNOCKOUT;
		d.knockout(kx * k, ky * k, kr * k);
		draw_shapes(d, m, k);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// what a Draw was asked to do, as text
	#[derive(Default)]
	struct Log(Vec<String>);

	impl Draw for Log {
		fn line(&mut self, pts: &[(f32, f32)], width: f32) {
			self.0.push(format!("line {pts:?} {width}"));
		}
		fn circle(&mut self, cx: f32, cy: f32, r: f32, width: f32) {
			self.0.push(format!("circle {cx} {cy} {r} {width}"));
		}
		fn disc(&mut self, cx: f32, cy: f32, r: f32) {
			self.0.push(format!("disc {cx} {cy} {r}"));
		}
		fn knockout(&mut self, cx: f32, cy: f32, r: f32) {
			self.0.push(format!("knockout {cx} {cy} {r}"));
		}
	}

	fn drawn(name: &str, size: f32) -> Vec<String> {
		let mut log = Log::default();
		draw_param_icon(&mut log, name, size);
		log.0
	}

	#[test]
	fn an_icon_is_drawn_as_its_shapes() {
		assert_eq!(drawn("accent", 24.0), ["line [(4.0, 6.0), (16.0, 11.0), (4.0, 16.0)] 1.5", "line [(6.0, 20.0), (18.0, 20.0)] 1.5"]);
		assert_eq!(drawn("accent", 12.0)[1], "line [(3.0, 10.0), (9.0, 10.0)] 0.75");
		// a modifier: its concept, the knockout, its mark
		let d = drawn("level+pedal", 24.0);
		assert_eq!(d.len(), drawn("level", 24.0).len() + 1 + drawn("mod-pedal", 24.0).len());
		assert_eq!(d[drawn("level", 24.0).len()], "knockout 19 19 5.5");
		// an unknown modifier: the concept alone
		assert_eq!(drawn("level+nosuch", 24.0), drawn("level", 24.0));
	}

	#[test]
	fn the_names_with_a_drawing() {
		assert!(has_param_icon("level") && has_param_icon("level+pedal") && has_param_icon("level+nosuch"));
		assert!(!has_param_icon("") && !has_param_icon("no such icon") && !has_param_icon("+pedal"));
		assert!(drawn("", 24.0).is_empty());
		for (name, _) in shapes::SHAPES {
			assert!(!drawn(name, 24.0).is_empty(), "{name} has shapes");
		}
	}
}
