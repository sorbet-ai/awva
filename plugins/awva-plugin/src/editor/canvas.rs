// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The editor painted on the CPU with tiny-skia, at any scale (pixels per point): its shapes
//! antialiased, its type set from the embedded DM Sans (the variable font at the type's weight,
//! shaped by rustybuzz, its outlines filled) and the embedded logo. Nothing is installed; the same
//! pixels on every OS, in a window (window.rs) or a PNG (the screenshots).
use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::{Mutex, OnceLock};

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder, Tag};
use tiny_skia::{
	Color, FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

use super::{Align, Canvas, Rect};
use awva_desktop::design::tokens::TypeToken;

/// DM Sans (OFL; app/assets/fonts), the variable font: its weight axis takes each type's weight
static FONT: &[u8] = include_bytes!("../../../../app/assets/fonts/DMSans.ttf");
/// the logo (assets/logo.png)
static LOGO: &[u8] = include_bytes!("../../assets/logo.png");
/// the optical size of the font's named instances (DM Sans "Regular", "Medium", ...)
const OPSZ: f32 = 14.0;

/// a weight's face (the variable font at that weight), its glyphs' outlines kept
struct Face {
	face: rustybuzz::Face<'static>,
	upem: f32,
	ascent: f32,  // font units
	descent: f32, // font units, positive
	outlines: HashMap<u16, Option<Path>>,
}

fn faces() -> &'static Mutex<HashMap<i32, Face>> {
	static F: OnceLock<Mutex<HashMap<i32, Face>>> = OnceLock::new();
	F.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_face<R>(weight: i32, f: impl FnOnce(&mut Face) -> R) -> Option<R> {
	let mut all = faces().lock().unwrap_or_else(|e| e.into_inner());
	if let std::collections::hash_map::Entry::Vacant(v) = all.entry(weight) {
		let mut face = rustybuzz::Face::from_slice(FONT, 0)?;
		face.set_variations(&[
			rustybuzz::Variation { tag: Tag::from_bytes(b"wght"), value: weight as f32 },
			rustybuzz::Variation { tag: Tag::from_bytes(b"opsz"), value: OPSZ },
		]);
		let upem = face.units_per_em() as f32;
		let (ascent, descent) = (face.ascender() as f32, -(face.descender() as f32));
		v.insert(Face { face, upem, ascent, descent, outlines: HashMap::new() });
	}
	all.get_mut(&weight).map(f)
}

/// one glyph of a set line: its id and pen position, points from the line's start
struct Glyph {
	id: u16,
	x: f32,
	y: f32,
}

/// a line of type: its glyphs and its width (with the type's letter spacing after each glyph)
fn shape(s: &str, t: &TypeToken) -> (Vec<Glyph>, f32) {
	with_face(t.weight, |f| {
		let mut b = rustybuzz::UnicodeBuffer::new();
		b.push_str(s);
		let out = rustybuzz::shape(&f.face, &[], b);
		let k = t.size / f.upem;
		let mut x = 0.0;
		let mut g = Vec::with_capacity(out.len());
		for (info, pos) in out.glyph_infos().iter().zip(out.glyph_positions()) {
			g.push(Glyph { id: info.glyph_id as u16, x: x + pos.x_offset as f32 * k, y: -(pos.y_offset as f32) * k });
			x += pos.x_advance as f32 * k + t.spacing;
		}
		(g, x)
	})
	.unwrap_or_default()
}

/// a line's width in points
pub fn text_width(s: &str, t: &TypeToken) -> f32 {
	if s.is_empty() { 0.0 } else { shape(s, t).1 }
}

/// a glyph's outline in font units (y up), as a path
struct Outline(PathBuilder);

impl OutlineBuilder for Outline {
	fn move_to(&mut self, x: f32, y: f32) {
		self.0.move_to(x, y);
	}
	fn line_to(&mut self, x: f32, y: f32) {
		self.0.line_to(x, y);
	}
	fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
		self.0.quad_to(x1, y1, x, y);
	}
	fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
		self.0.cubic_to(x1, y1, x2, y2, x, y);
	}
	fn close(&mut self) {
		self.0.close();
	}
}

fn color(argb: u32) -> Color {
	Color::from_rgba8((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, (argb >> 24) as u8)
}

fn paint(argb: u32) -> Paint<'static> {
	let mut p = Paint::default();
	p.set_color(color(argb));
	p.anti_alias = true;
	p
}

fn round_stroke(width: f32) -> Stroke {
	Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

/// a rectangle with round corners (radius 0: square)
fn rrect(r: Rect, radius: f32) -> Option<Path> {
	let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
	if rad <= 0.0 {
		return Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(r.x, r.y, r.w, r.h)?));
	}
	let k = rad * 0.552_284_8; // (a quarter circle's cubic)
	let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
	let mut p = PathBuilder::new();
	p.move_to(x0 + rad, y0);
	p.line_to(x1 - rad, y0);
	p.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
	p.line_to(x1, y1 - rad);
	p.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
	p.line_to(x0 + rad, y1);
	p.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
	p.line_to(x0, y0 + rad);
	p.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
	p.close();
	p.finish()
}

/// an arc as cubics (from, sweep in radians, clockwise on the screen), none longer than a quarter
fn arc_path(cx: f32, cy: f32, r: f32, from: f32, sweep: f32) -> Option<Path> {
	let mut p = PathBuilder::new();
	if sweep >= 2.0 * PI - 1e-3 {
		p.push_circle(cx, cy, r);
		return p.finish();
	}
	let n = (sweep.abs() / (PI / 2.0)).ceil().max(1.0) as usize;
	let d = sweep / n as f32;
	let a = 4.0 / 3.0 * (d / 4.0).tan();
	p.move_to(cx + r * from.cos(), cy + r * from.sin());
	for i in 0..n {
		let (a0, a1) = (from + d * i as f32, from + d * (i + 1) as f32);
		let (c0, s0, c1, s1) = (a0.cos(), a0.sin(), a1.cos(), a1.sin());
		p.cubic_to(
			cx + r * (c0 - a * s0),
			cy + r * (s0 + a * c0),
			cx + r * (c1 + a * s1),
			cy + r * (s1 - a * c1),
			cx + r * c1,
			cy + r * s1,
		);
	}
	p.finish()
}

fn logo() -> Option<&'static Pixmap> {
	static L: OnceLock<Option<Pixmap>> = OnceLock::new();
	L.get_or_init(|| Pixmap::decode_png(LOGO).ok()).as_ref()
}

/// The editor's canvas on a tiny-skia pixmap, scale pixels a point
pub struct SkiaCanvas<'p> {
	pm: &'p mut Pixmap,
	scale: f32,
	clips: Vec<Rect>,
	mask: Option<Mask>,
}

impl<'p> SkiaCanvas<'p> {
	pub fn new(pm: &'p mut Pixmap, scale: f32) -> SkiaCanvas<'p> {
		SkiaCanvas { pm, scale, clips: Vec::new(), mask: None }
	}
	fn t(&self) -> Transform {
		Transform::from_scale(self.scale, self.scale)
	}
	fn fill_path(&mut self, p: &Path, argb: u32) {
		let t = self.t();
		self.pm.fill_path(p, &paint(argb), FillRule::Winding, t, self.mask.as_ref());
	}
	fn stroke_path(&mut self, p: &Path, argb: u32, width: f32) {
		let t = self.t();
		self.pm.stroke_path(p, &paint(argb), &round_stroke(width), t, self.mask.as_ref());
	}
	/// the clip: the stack's rectangles' intersection, pixel-aligned (no antialiasing), as a mask
	fn update_mask(&mut self) {
		let Some(first) = self.clips.first().copied() else {
			self.mask = None;
			return;
		};
		let r = self.clips.iter().skip(1).fold(first, |a, b| {
			let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
			let (x1, y1) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
			Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
		});
		let Some(mut m) = Mask::new(self.pm.width(), self.pm.height()) else { return };
		let s = self.scale;
		let (x0, y0) = ((r.x * s).round(), (r.y * s).round());
		let (x1, y1) = (((r.x + r.w) * s).round(), ((r.y + r.h) * s).round());
		if let Some(rect) = tiny_skia::Rect::from_ltrb(x0, y0, x1.max(x0), y1.max(y0)) {
			m.fill_path(&PathBuilder::from_rect(rect), FillRule::Winding, false, Transform::identity());
		}
		self.mask = Some(m);
	}
}

impl Canvas for SkiaCanvas<'_> {
	fn fill(&mut self, r: Rect, argb: u32, radius: f32) {
		if let Some(p) = rrect(r, radius) {
			self.fill_path(&p, argb);
		}
	}
	fn stroke(&mut self, r: Rect, argb: u32, width: f32, radius: f32) {
		let h = width / 2.0;
		if let Some(p) = rrect(Rect::new(r.x + h, r.y + h, r.w - width, r.h - width), radius) {
			self.stroke_path(&p, argb, width);
		}
	}
	fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, argb: u32, width: f32) {
		let mut p = PathBuilder::new();
		p.move_to(x0, y0);
		p.line_to(x1, y1);
		if let Some(p) = p.finish() {
			self.stroke_path(&p, argb, width);
		}
	}
	fn arc(&mut self, cx: f32, cy: f32, r: f32, from: f32, sweep: f32, argb: u32, width: f32) {
		if let Some(p) = arc_path(cx, cy, r, from, sweep) {
			self.stroke_path(&p, argb, width);
		}
	}
	fn disc(&mut self, cx: f32, cy: f32, r: f32, argb: u32) {
		if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
			self.fill_path(&p, argb);
		}
	}
	fn polyline(&mut self, xy: &[f32], argb: u32, width: f32) {
		if xy.len() < 4 {
			return;
		}
		let mut p = PathBuilder::new();
		p.move_to(xy[0], xy[1]);
		for q in xy[2..].as_chunks::<2>().0 {
			p.line_to(q[0], q[1]);
		}
		if let Some(p) = p.finish() {
			self.stroke_path(&p, argb, width);
		}
	}
	fn text(&mut self, s: &str, r: Rect, t: &TypeToken, argb: u32, a: Align) {
		if s.is_empty() {
			return;
		}
		let (mut glyphs, mut w) = shape(s, t);
		if w > r.w {
			// ellipsised: the longest start that fits with "…"
			let cuts: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
			for &k in cuts.iter().rev() {
				let (g, gw) = shape(&format!("{}\u{2026}", &s[..k]), t);
				(glyphs, w) = (g, gw);
				if gw <= r.w {
					break;
				}
			}
		}
		let Some((ascent, descent, upem)) = with_face(t.weight, |f| (f.ascent, f.descent, f.upem)) else { return };
		let k = t.size / upem;
		let x = match a {
			Align::Left => r.x,
			Align::Center => r.x + (r.w - w) / 2.0,
			Align::Right => r.x + r.w - w,
		};
		let baseline = r.y + r.h / 2.0 + (ascent - descent) * k / 2.0;
		let s = self.scale;
		let pnt = paint(argb);
		with_face(t.weight, |f| {
			for g in &glyphs {
				let outline = f.outlines.entry(g.id).or_insert_with(|| {
					let mut b = Outline(PathBuilder::new());
					f.face.outline_glyph(GlyphId(g.id), &mut b).and_then(|_| b.0.finish())
				});
				let Some(path) = outline else { continue };
				// font units (y up) -> points at the pen -> pixels
				let tr = Transform::from_row(s * k, 0.0, 0.0, -s * k, s * (x + g.x), s * (baseline + g.y));
				self.pm.fill_path(path, &pnt, FillRule::Winding, tr, self.mask.as_ref());
			}
		});
	}
	fn text_width(&mut self, s: &str, t: &TypeToken) -> f32 {
		text_width(s, t)
	}
	fn logo(&mut self, r: Rect) {
		let Some(img) = logo() else { return };
		let (iw, ih) = (img.width() as f32, img.height() as f32);
		let s = self.scale;
		let tr = Transform::from_row(s * r.w / iw, 0.0, 0.0, s * r.h / ih, s * r.x, s * r.y);
		let p = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
		self.pm.draw_pixmap(0, 0, img.as_ref(), &p, tr, self.mask.as_ref());
	}
	fn push_clip(&mut self, r: Rect) {
		self.clips.push(r);
		self.update_mask();
	}
	fn pop_clip(&mut self) {
		self.clips.pop();
		self.update_mask();
	}
}

/// A canvas that only measures: the editor's layout without its pixels (its input before a paint)
pub struct Measure;

impl Canvas for Measure {
	fn fill(&mut self, _: Rect, _: u32, _: f32) {}
	fn stroke(&mut self, _: Rect, _: u32, _: f32, _: f32) {}
	fn line(&mut self, _: f32, _: f32, _: f32, _: f32, _: u32, _: f32) {}
	fn arc(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: u32, _: f32) {}
	fn disc(&mut self, _: f32, _: f32, _: f32, _: u32) {}
	fn polyline(&mut self, _: &[f32], _: u32, _: f32) {}
	fn text(&mut self, _: &str, _: Rect, _: &TypeToken, _: u32, _: Align) {}
	fn text_width(&mut self, s: &str, t: &TypeToken) -> f32 {
		text_width(s, t)
	}
	fn logo(&mut self, _: Rect) {}
	fn push_clip(&mut self, _: Rect) {}
	fn pop_clip(&mut self) {}
}

/// the editor painted at w x h points, scale pixels a point
pub fn render(editor: &mut super::Editor, w: f32, h: f32, scale: f32) -> Option<Pixmap> {
	let mut pm = Pixmap::new((w * scale).round() as u32, (h * scale).round() as u32)?;
	editor.paint(&mut SkiaCanvas::new(&mut pm, scale), w, h);
	Some(pm)
}
