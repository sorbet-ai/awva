// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A pen on a GPUI window (lines with round ends and joins, arcs, discs): what the apps paint their
//! controls and icons with; and a parameter's icon as a GPUI element.
use std::f32::consts::PI;

use gpui::{
	App, Bounds, Hsla, IntoElement, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Styled, Window, canvas, point,
	px, quad, size,
};

/// A pen at an origin, in a colour: what the painted controls draw with.
pub struct Pen<'a> {
	pub window: &'a mut Window,
	pub origin: Point<Pixels>,
	pub color: Hsla,
}

impl Pen<'_> {
	fn at(&self, x: f32, y: f32) -> Point<Pixels> {
		point(self.origin.x + px(x), self.origin.y + px(y))
	}

	/// a polyline, width w, round caps and joins
	pub fn line(&mut self, pts: &[(f32, f32)], w: f32) {
		if pts.len() < 2 {
			return;
		}
		let mut b = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
			line_width: w,
			line_cap: LineCap::Round,
			line_join: LineJoin::Round,
			miter_limit: 4.0,
		}));
		b.move_to(self.at(pts[0].0, pts[0].1));
		for p in &pts[1..] {
			b.line_to(self.at(p.0, p.1));
		}
		if let Ok(path) = b.build() {
			self.window.paint_path(path, self.color);
		}
	}

	/// the points of an arc: centre, radius, start angle and sweep (radians, clockwise from +x as the
	/// screen's y points down)
	pub fn arc_points(cx: f32, cy: f32, r: f32, start: f32, sweep: f32) -> Vec<(f32, f32)> {
		let n = ((sweep.abs() / (PI / 48.0)).ceil() as usize).max(2);
		(0..=n)
			.map(|i| {
				let a = start + sweep * i as f32 / n as f32;
				(cx + r * a.cos(), cy + r * a.sin())
			})
			.collect()
	}

	pub fn arc(&mut self, cx: f32, cy: f32, r: f32, start: f32, sweep: f32, w: f32) {
		let pts = Self::arc_points(cx, cy, r, start, sweep);
		self.line(&pts, w);
	}

	/// a filled disc
	pub fn disc(&mut self, cx: f32, cy: f32, r: f32) {
		self.disc_in(cx, cy, r, self.color);
	}

	/// a disc in another colour (a knockout)
	pub fn disc_in(&mut self, cx: f32, cy: f32, r: f32, color: Hsla) {
		let b = Bounds { origin: self.at(cx - r, cy - r), size: size(px(2.0 * r), px(2.0 * r)) };
		self.window.paint_quad(quad(b, px(r), color, px(0.0), gpui::transparent_black(), Default::default()));
	}

	/// a circle's line, width w, centred on radius r
	pub fn circle(&mut self, cx: f32, cy: f32, r: f32, w: f32) {
		let pts = Self::arc_points(cx, cy, r, 0.0, 2.0 * PI);
		self.line(&pts, w);
	}

	/// a filled shape (a polygon)
	pub fn fill(&mut self, pts: &[(f32, f32)]) {
		let mut b = PathBuilder::fill();
		b.move_to(self.at(pts[0].0, pts[0].1));
		for p in &pts[1..] {
			b.line_to(self.at(p.0, p.1));
		}
		b.close();
		if let Ok(path) = b.build() {
			self.window.paint_path(path, self.color);
		}
	}

	/// a rounded rectangle's line
	pub fn rrect(&mut self, l: f32, t: f32, r: f32, b: f32, radius: f32, w: f32) {
		let mut pts = Vec::new();
		let q = PI / 2.0;
		pts.extend(Self::arc_points(r - radius, t + radius, radius, -q, q));
		pts.extend(Self::arc_points(r - radius, b - radius, radius, 0.0, q));
		pts.extend(Self::arc_points(l + radius, b - radius, radius, q, q));
		pts.extend(Self::arc_points(l + radius, t + radius, radius, 2.0 * q, q));
		pts.push(pts[0]);
		self.line(&pts, w);
	}

	/// the icon of a parameter (crate::draw_param_icon) at `sz` px, its knockout in `background`
	pub fn param_icon(&mut self, name: &str, sz: f32, background: Hsla) {
		crate::draw_param_icon(&mut OnBackground { pen: self, background }, name, sz);
	}
}

/// a pen with the background its icon's knockout is in
struct OnBackground<'p, 'w> {
	pen: &'p mut Pen<'w>,
	background: Hsla,
}

impl crate::Draw for OnBackground<'_, '_> {
	fn line(&mut self, pts: &[(f32, f32)], width: f32) {
		self.pen.line(pts, width);
	}
	fn circle(&mut self, cx: f32, cy: f32, r: f32, width: f32) {
		self.pen.circle(cx, cy, r, width);
	}
	fn disc(&mut self, cx: f32, cy: f32, r: f32) {
		self.pen.disc(cx, cy, r);
	}
	fn knockout(&mut self, cx: f32, cy: f32, r: f32) {
		self.pen.disc_in(cx, cy, r, self.background);
	}
}

/// a parameter's icon as an element, `sz` px square, in `color` on `background` (an empty square
/// without a drawing)
pub fn param_icon(name: &str, color: Hsla, background: Hsla, sz: f32) -> impl IntoElement {
	let name = name.to_string();
	canvas(
		|_, _, _| (),
		move |b: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
			Pen { window, origin: b.origin, color }.param_icon(&name, sz, background);
		},
	)
	.size(px(sz))
	.flex_none()
}
