// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugins' editor (app/DESIGN.md, "The plugin editor"): the standalone app's screen, drawn to
//! the same design and tokens (tokens.rs, generated from app/design/tokens.json). This part is the
//! same on every OS: the layout, the painting (through Canvas) and the input. canvas.rs paints it
//! with tiny-skia (on the CPU, the font and the logo in the binary), window.rs puts it in the host's
//! window (baseview) and onto the screen (softbuffer).
//!
//!   header   the logo, the engine's title, the preset picker (previous, the name, next), the theme
//!   body     the sound's name, the engine's summary, the hero knobs four to a row, "Every parameter"
//!            (grouped slider rows, then mono); the body scrolls. Each parameter shows its icon by
//!            its name (awva's assets/icons: param_icons.rs), and its label and hover text as a
//!            tooltip when the pointer rests on it
//!   footer   the voices playing, mono
//!   menu     the presets, over the body
pub mod canvas;
#[rustfmt::skip]
pub mod param_icons;
#[rustfmt::skip]
pub mod tokens;
pub mod window;

use std::f32::consts::PI;

use crate::component::{Component, NSC_MAX_HEROES, NSC_PARAM_CONTINUOUS, NSC_PARAM_TOGGLE, NscParam, text};
use tokens::{self as t, Colors, TypeToken};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
	pub x: f32,
	pub y: f32,
	pub w: f32,
	pub h: f32,
}

impl Rect {
	pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
		Rect { x, y, w, h }
	}
	pub fn contains(&self, px: f32, py: f32) -> bool {
		px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
	Left,
	Center,
	Right,
}

/// What the editor draws with (sizes in points, colours 0xAARRGGBB)
pub trait Canvas {
	fn fill(&mut self, r: Rect, argb: u32, radius: f32);
	fn stroke(&mut self, r: Rect, argb: u32, width: f32, radius: f32);
	/// round ends
	fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, argb: u32, width: f32);
	/// radians, clockwise from +x, round ends
	fn arc(&mut self, cx: f32, cy: f32, r: f32, from: f32, sweep: f32, argb: u32, width: f32);
	fn disc(&mut self, cx: f32, cy: f32, r: f32, argb: u32);
	/// points (x, y), round ends and joins
	fn polyline(&mut self, xy: &[f32], argb: u32, width: f32);
	/// one line, vertically centred, ellipsised
	fn text(&mut self, s: &str, r: Rect, t: &TypeToken, argb: u32, a: Align);
	fn text_width(&mut self, s: &str, t: &TypeToken) -> f32;
	fn logo(&mut self, r: Rect);
	fn push_clip(&mut self, r: Rect);
	fn pop_clip(&mut self);
}

/// What the editor needs from the plugin (the editor's thread)
pub trait Host {
	fn component(&self) -> Component;
	/// the factory preset the sound started from, -1 none
	fn preset(&self) -> i32;
	/// a parameter's value now
	fn value(&self, index: i32) -> f32;
	/// a gesture on a parameter starts (the host records it)
	fn begin(&mut self, index: i32);
	fn set(&mut self, index: i32, v: f32);
	fn end(&mut self, index: i32);
	fn select_preset(&mut self, index: i32);
	fn mono(&self) -> bool;
	fn set_mono(&mut self, on: bool);
	fn voices(&self) -> i32;
	/// "system", "light", "dark"
	fn theme(&self) -> String;
	fn set_theme(&mut self, t: &str);
	/// the OS's appearance
	fn os_dark(&self) -> bool;
}

const START: f32 = PI * 0.75; // the knob's 270 degrees
const SWEEP: f32 = PI * 1.5;
/// ticks (30 a second) the pointer rests before a tooltip
const TIP_TICKS: i32 = 10;

fn label_of(name: &str) -> String {
	name.replace('_', " ")
}

/// C's "%.<prec>f" (Rust's formatting rounds the same: to the nearest, ties of the exact value to even)
fn format_value(v: f32, p: &NscParam) -> String {
	if p.kind != NSC_PARAM_CONTINUOUS {
		return format!("{}", (v as f64).round() as i64);
	}
	let span = (p.max - p.min).abs();
	let prec = if span >= 100.0 {
		0
	} else if span >= 10.0 {
		1
	} else {
		2
	};
	format!("{:.*}", prec, v as f64)
}

fn with_alpha(argb: u32, a: f32) -> u32 {
	(((a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32) << 24) | (argb & 0xff_ffff)
}

/// the drawn icons: 16 pt, 1.6 pt lines, round ends. dir: 0 down, -1 left, 1 right
fn chevron(c: &mut dyn Canvas, cx: f32, cy: f32, dir: i32, col: u32) {
	let s = 16.0;
	if dir == 0 {
		c.line(cx - s * 0.22, cy - s * 0.1, cx, cy + s * 0.12, col, 1.6);
		c.line(cx, cy + s * 0.12, cx + s * 0.22, cy - s * 0.1, col, 1.6);
	} else {
		let d = dir as f32;
		c.line(cx - d * s * 0.1, cy - s * 0.22, cx + d * s * 0.12, cy, col, 1.6);
		c.line(cx + d * s * 0.12, cy, cx - d * s * 0.1, cy + s * 0.22, col, 1.6);
	}
}
fn theme_icon(c: &mut dyn Canvas, cx: f32, cy: f32, col: u32) {
	let r = 16.0 * 0.32;
	c.arc(cx, cy, r, 0.0, 2.0 * PI, col, 1.6);
	let mut a = -PI / 2.0;
	while a < PI / 2.0 {
		c.line(cx, cy, cx + a.cos() * r, cy + a.sin() * r, col, 1.4);
		a += PI / 24.0;
	}
}

/// a text's words in lines no wider than w
fn wrap(c: &mut dyn Canvas, s: &str, ty: &TypeToken, w: f32) -> Vec<String> {
	let mut lines = Vec::new();
	let mut line = String::new();
	for word in s.split(' ') {
		let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
		if !line.is_empty() && c.text_width(&next, ty) > w {
			lines.push(std::mem::replace(&mut line, word.to_string()));
		} else {
			line = next;
		}
	}
	if !line.is_empty() {
		lines.push(line);
	}
	lines
}

/// one icon's shapes (param_icons.rs) at x, y, k points a grid unit
fn draw_shapes(c: &mut dyn Canvas, s: &[f32], x: f32, y: f32, k: f32, col: u32) {
	let mut pts = Vec::new();
	let mut i = 0;
	while i < s.len() {
		match s[i] as i32 {
			0 => {
				let n = s[i + 1] as usize;
				pts.clear();
				for j in 0..n {
					pts.push(x + s[i + 2 + 2 * j] * k);
					pts.push(y + s[i + 3 + 2 * j] * k);
				}
				c.polyline(&pts, col, 1.5 * k);
				i += 2 + 2 * n;
			}
			kind => {
				if kind == 1 {
					c.arc(x + s[i + 1] * k, y + s[i + 2] * k, s[i + 3] * k, 0.0, 2.0 * PI, col, 1.5 * k);
				} else {
					c.disc(x + s[i + 1] * k, y + s[i + 2] * k, s[i + 3] * k, col);
				}
				i += 4;
			}
		}
	}
}

/// an icon's shapes by its name ("level", "mod-pedal")
fn icon(name: &str) -> Option<&'static [f32]> {
	param_icons::SHAPES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Hit {
	#[default]
	None,
	Prev,
	Next,
	Preset,
	Theme,
	Knob,
	Toggle,
	All,
	Slider,
	Mono,
	MenuItem,
	Menu,
	/// a parameter's name (its tooltip)
	Param,
}

#[derive(Clone, Copy, Debug, Default)]
struct Target {
	kind: Hit,
	r: Rect,
	index: i32, // a parameter, or a preset
}

/// The editor: its layout, painting and input
pub struct Editor {
	h: Box<dyn Host>,
	w: f32,
	h_px: f32,
	scroll: f32,
	content_h: f32,
	all: bool,
	menu: bool,
	menu_scroll: f32,
	targets: Vec<Target>, // laid out by the last paint
	menu_rect: Rect,
	drag: i32, // the parameter being dragged
	drag_kind: Hit,
	drag_y: f32,
	drag_v: f32,
	drag_rect: Rect,
	hover_x: f32,
	hover_y: f32,
	rest_ticks: i32, // ticks the pointer has rested on the parameter under it
	tip: i32,        // the parameter whose tooltip shows (-1 none)
	tip_anchor: Rect,
	// what was last painted, to know when to paint again
	seen: Vec<f32>,
	seen_preset: i32,
	seen_voices: i32,
	seen_mono: bool,
	seen_dark: bool,
}

impl Editor {
	pub fn new(h: Box<dyn Host>) -> Editor {
		Editor {
			h,
			w: t::EDITOR_WIDTH as f32,
			h_px: t::EDITOR_HEIGHT as f32,
			scroll: 0.0,
			content_h: 0.0,
			all: false,
			menu: false,
			menu_scroll: 0.0,
			targets: Vec::new(),
			menu_rect: Rect::default(),
			drag: -1,
			drag_kind: Hit::None,
			drag_y: 0.0,
			drag_v: 0.0,
			drag_rect: Rect::default(),
			hover_x: -1.0,
			hover_y: -1.0,
			rest_ticks: 0,
			tip: -1,
			tip_anchor: Rect::default(),
			seen: Vec::new(),
			seen_preset: -2,
			seen_voices: -1,
			seen_mono: false,
			seen_dark: false,
		}
	}

	/// the views a click opens (also for the screenshots)
	pub fn show_all(&mut self, on: bool) {
		self.all = on;
	}
	pub fn show_menu(&mut self, on: bool) {
		self.menu = on;
	}
	/// a parameter's tooltip (-1 none; for the screenshots)
	pub fn show_tip(&mut self, index: i32) {
		self.tip = index;
	}
	pub fn host(&self) -> &dyn Host {
		&*self.h
	}
	pub fn host_mut(&mut self) -> &mut dyn Host {
		&mut *self.h
	}

	pub fn colors(&self) -> &'static Colors {
		let th = self.h.theme();
		let dark = th == "dark" || (th != "light" && self.h.os_dark());
		if dark { &t::DARK } else { &t::LIGHT }
	}

	fn params(&self) -> &'static [NscParam] {
		self.h.component().params()
	}

	fn heroes(&self) -> Vec<i32> {
		let c = self.h.component();
		let d = c.desc();
		let mut names = &d.heroes;
		let p = self.h.preset();
		if p >= 0 && p < d.num_presets && !c.presets()[p as usize].heroes[0].is_null() {
			names = &c.presets()[p as usize].heroes;
		}
		let params = c.params();
		let mut v = Vec::new();
		for n in names.iter().take(NSC_MAX_HEROES).take_while(|n| !n.is_null()) {
			let name = text(*n);
			for (i, p) in params.iter().enumerate() {
				if text(p.name) == name {
					v.push(i as i32);
				}
			}
		}
		if v.is_empty() {
			v = (0..params.len().min(8) as i32).collect();
		}
		v
	}

	fn norm(&self, i: i32) -> f32 {
		let p = &self.params()[i as usize];
		if p.max > p.min { ((self.h.value(i) - p.min) / (p.max - p.min)).clamp(0.0, 1.0) } else { 0.0 }
	}
	fn set_norm(&mut self, i: i32, n: f32) {
		let p = &self.params()[i as usize];
		let mut v = p.min + n.clamp(0.0, 1.0) * (p.max - p.min);
		if p.kind != NSC_PARAM_CONTINUOUS {
			v = v.round();
		}
		self.h.set(i, v);
	}

	// --- painting --------------------------------------------------------------------------------

	/// a parameter's icon ("concept" or "concept+modifier", awva docs/icons.md) in a size x size
	/// square: the concept, then a knockout of the background at (19, 19) r 5.5 and the modifier;
	/// nothing for none (an engine built without its text) or an unknown one
	fn paint_icon(c: &mut dyn Canvas, name: &str, x: f32, y: f32, size: f32, fg: u32, bg: u32) {
		if name.is_empty() {
			return;
		}
		let (base, modifier) = match name.split_once('+') {
			Some((b, m)) => (b, Some(m)),
			None => (name, None),
		};
		let Some(b) = icon(base) else { return };
		let k = size / 24.0;
		draw_shapes(c, b, x, y, k, fg);
		let Some(m) = modifier else { return };
		if let Some(m) = icon(&format!("mod-{m}")) {
			c.disc(x + 19.0 * k, y + 19.0 * k, 5.5 * k, bg);
			draw_shapes(c, m, x, y, k, fg);
		}
	}

	/// the tooltip of parameter tip: its label (strong) and its hover text, under what it is about
	fn paint_tip(&self, c: &mut dyn Canvas) {
		let params = self.params();
		if self.tip < 0 || self.tip as usize >= params.len() {
			return;
		}
		let p = &params[self.tip as usize];
		let (label, hover) = (text(p.label), text(p.hover));
		if label.is_empty() && hover.is_empty() {
			return;
		}
		let k = self.colors();
		let (pad_x, pad_y) = (10.0, t::S2);
		let inner = t::TIP_WIDTH - 2.0 * pad_x;
		let lines = wrap(c, hover, &t::TYPE_SMALL, inner);
		let mut tw = if label.is_empty() { 0.0 } else { inner.min(c.text_width(label, &t::TYPE_SMALL_STRONG)) };
		for l in &lines {
			tw = tw.max(inner.min(c.text_width(l, &t::TYPE_SMALL)));
		}
		let lh = t::TYPE_SMALL.line;
		let bw = tw + 2.0 * pad_x + 1.0;
		let bh = (lines.len() + if label.is_empty() { 0 } else { 1 }) as f32 * lh + 2.0 * pad_y;
		let x = self.tip_anchor.x.clamp(t::S2, t::S2.max(self.w - bw - t::S2));
		let mut y = self.tip_anchor.y + self.tip_anchor.h + t::S2;
		if y + bh > self.h_px - t::S2 {
			y = t::S2.max(self.tip_anchor.y - bh - t::S2);
		}
		let bx = Rect::new(x, y, bw, bh);
		c.fill(
			Rect::new(bx.x - 1.0, bx.y + 3.0, bx.w + 2.0, bx.h + 2.0),
			with_alpha(k.shadow, if k.dark { 0.35 } else { 0.10 }),
			t::RADIUS_SMALL,
		);
		c.fill(bx, k.bg1, t::RADIUS_SMALL);
		c.stroke(bx, k.hairline, 1.0, t::RADIUS_SMALL);
		let mut ty = y + pad_y;
		if !label.is_empty() {
			c.text(label, Rect::new(x + pad_x, ty, tw + 1.0, lh), &t::TYPE_SMALL_STRONG, k.text1, Align::Left);
			ty += lh;
		}
		for l in &lines {
			c.text(l, Rect::new(x + pad_x, ty, tw + 1.0, lh), &t::TYPE_SMALL, k.text1, Align::Left);
			ty += lh;
		}
	}

	fn paint_knob(&mut self, c: &mut dyn Canvas, r: Rect, i: i32, active: bool) {
		let k = self.colors();
		let p = &self.params()[i as usize];
		let size = t::KNOB;
		let (cx, cy, rad) = (r.x + r.w / 2.0, r.y + size / 2.0, size / 2.0 - t::KNOB_STROKE / 2.0 - 1.0);
		let v = self.norm(i);
		let from = if p.min < 0.0 && p.max > 0.0 { (0.0 - p.min) / (p.max - p.min) } else { 0.0 };
		c.arc(cx, cy, rad, START, SWEEP, k.bg3, t::KNOB_STROKE);
		let (a, b) = (from.min(v), from.max(v));
		if b - a > 0.001 {
			c.arc(cx, cy, rad, START + SWEEP * a, SWEEP * (b - a), k.sage, t::KNOB_STROKE);
		}
		let ang = START + SWEEP * v;
		let pr = rad - t::KNOB_STROKE - 3.0;
		let col = if active { k.text1 } else { k.text2 };
		c.line(cx + ang.cos() * (pr - 7.0), cy + ang.sin() * (pr - 7.0), cx + ang.cos() * pr, cy + ang.sin() * pr, col, 2.5);
		c.text(&format_value(self.h.value(i), p), Rect::new(cx - 30.0, cy - 9.0, 60.0, 18.0), &t::TYPE_VALUE, col, Align::Center);
		self.paint_label(c, Rect::new(r.x - 4.0, r.y + size + t::S1, r.w + 8.0, 18.0), i);
	}

	/// a hero's name under it, its icon before it, centred together
	fn paint_label(&mut self, c: &mut dyn Canvas, r: Rect, i: i32) {
		let k = self.colors();
		let p = &self.params()[i as usize];
		let name = label_of(text(p.name));
		let icon_name = text(p.icon);
		let iw = if icon_name.is_empty() { 0.0 } else { t::ICON_SMALL + 5.0 };
		let tw = (r.w - iw).min(c.text_width(&name, &t::TYPE_BODY));
		let x = r.x + (r.w - iw - tw) / 2.0;
		if !icon_name.is_empty() {
			Self::paint_icon(c, icon_name, x, r.y + (r.h - t::ICON_SMALL) / 2.0, t::ICON_SMALL, k.text2, k.bg0);
		}
		c.text(&name, Rect::new(x + iw, r.y, tw + 1.0, r.h), &t::TYPE_BODY, k.text2, Align::Left);
		self.targets.push(Target { kind: Hit::Param, r, index: i });
	}

	fn switch(c: &mut dyn Canvas, k: &Colors, sw: Rect, on: bool) {
		c.fill(sw, if on { k.sage } else { k.bg3 }, 9.0);
		c.disc(if on { sw.x + 23.0 } else { sw.x + 9.0 }, sw.y + 9.0, 6.0, if on { k.on_sage } else { k.text3 });
	}

	fn paint_slider_row(&mut self, c: &mut dyn Canvas, r: Rect, i: i32) {
		let k = self.colors();
		let p = &self.params()[i as usize];
		Self::paint_icon(c, text(p.icon), r.x, r.y + (r.h - t::ICON_ROW) / 2.0, t::ICON_ROW, k.text2, k.bg0);
		c.text(
			&label_of(text(p.name)),
			Rect::new(r.x + t::ICON_ROW + 8.0, r.y, 180.0 - t::ICON_ROW - 8.0, r.h),
			&t::TYPE_BODY,
			k.text2,
			Align::Left,
		);
		self.targets.push(Target { kind: Hit::Param, r: Rect::new(r.x, r.y, 180.0, r.h), index: i });
		let s = Rect::new(r.x + 180.0, r.y, r.w - 180.0 - 64.0, r.h);
		let y = r.y + r.h / 2.0;
		if p.kind == NSC_PARAM_TOGGLE {
			let sw = Rect::new(s.x, y - 9.0, 32.0, 18.0);
			Self::switch(c, k, sw, self.h.value(i) >= 0.5);
			self.targets.push(Target { kind: Hit::Toggle, r: sw, index: i });
		} else {
			let v = self.norm(i);
			let from = if p.min < 0.0 && p.max > 0.0 { (0.0 - p.min) / (p.max - p.min) } else { 0.0 };
			c.line(s.x + 2.0, y, s.x + s.w - 2.0, y, k.bg3, t::SLIDER_STROKE);
			let (a, b) = (from.min(v), from.max(v));
			c.line(s.x + 2.0 + (s.w - 4.0) * a, y, s.x + 2.0 + (s.w - 4.0) * b, y, k.sage, t::SLIDER_STROKE);
			self.targets.push(Target { kind: Hit::Slider, r: s, index: i });
		}
		c.text(&format_value(self.h.value(i), p), Rect::new(r.x + r.w - 64.0, r.y, 64.0, r.h), &t::TYPE_VALUE, k.text2, Align::Right);
	}

	fn paint_menu(&mut self, c: &mut dyn Canvas) {
		let k = self.colors();
		let comp = self.h.component();
		let presets = comp.presets();
		let n = presets.len() as f32;
		let row = t::ROW;
		let hmax = 120.0f32.max(self.h_px - self.menu_rect.y - t::S4);
		self.menu_rect.h = hmax.min(n * row + 12.0);
		let maxs = 0.0f32.max(n * row + 12.0 - self.menu_rect.h);
		self.menu_scroll = self.menu_scroll.clamp(0.0, maxs);
		let m = self.menu_rect;
		c.fill(Rect::new(m.x - 1.0, m.y + 3.0, m.w + 2.0, m.h + 2.0), with_alpha(k.shadow, if k.dark { 0.35 } else { 0.10 }), t::RADIUS);
		c.fill(m, k.bg1, t::RADIUS);
		c.stroke(m, k.hairline, 1.0, t::RADIUS);
		self.targets.push(Target { kind: Hit::Menu, r: m, index: -1 });
		c.push_clip(Rect::new(m.x, m.y + 4.0, m.w, m.h - 8.0));
		for (i, p) in presets.iter().enumerate() {
			let r = Rect::new(m.x + 6.0, m.y + 6.0 + i as f32 * row - self.menu_scroll, m.w - 12.0, row);
			if r.y + r.h < m.y || r.y > m.y + m.h {
				continue;
			}
			if r.contains(self.hover_x, self.hover_y) {
				c.fill(r, k.bg2, t::RADIUS_SMALL);
			}
			if i as i32 == self.h.preset() {
				c.disc(r.x + 8.0, r.y + r.h / 2.0, 3.0, k.sage);
			}
			c.text(text(p.name), Rect::new(r.x + 18.0, r.y, r.w - 24.0, r.h), &t::TYPE_BODY, k.text1, Align::Left);
			self.targets.push(Target { kind: Hit::MenuItem, r, index: i as i32 });
		}
		c.pop_clip();
	}

	pub fn paint(&mut self, c: &mut dyn Canvas, w: f32, h: f32) {
		self.w = w;
		self.h_px = h;
		self.targets.clear();
		let k = self.colors();
		let comp = self.h.component();
		let d = comp.desc();
		let params = comp.params();
		c.fill(Rect::new(0.0, 0.0, w, h), k.bg0, 0.0);

		// the header
		let hy = t::HEADER / 2.0;
		let logo_w = 22.0 * 360.0 / 69.0;
		c.logo(Rect::new(t::S4, hy - 11.0, logo_w, 22.0));
		let mut x = t::S4 + logo_w + t::S5;
		let name = text(d.name);
		let tw = 220.0f32.min(c.text_width(name, &t::TYPE_TITLE));
		c.text(name, Rect::new(x, 0.0, tw, t::HEADER), &t::TYPE_TITLE, k.text2, Align::Left);
		x += tw + t::S4;
		let presets = d.num_presets > 0;
		let (hx, hyv) = (self.hover_x, self.hover_y);
		let button = |c: &mut dyn Canvas, targets: &mut Vec<Target>, kind: Hit, r: Rect| {
			if r.contains(hx, hyv) && presets {
				c.fill(r, k.bg2, t::RADIUS_SMALL);
			}
			targets.push(Target { kind, r, index: -1 });
		};
		let prev = Rect::new(x, hy - 16.0, 32.0, 32.0);
		button(c, &mut self.targets, Hit::Prev, prev);
		chevron(c, prev.x + 16.0, hy, -1, if presets { k.text2 } else { k.text3 });
		x += 32.0;
		let p = self.h.preset();
		let pname = if p >= 0 && p < d.num_presets {
			text(comp.presets()[p as usize].name)
		} else if presets {
			"Custom"
		} else {
			"Default"
		};
		let extra = if presets { 20.0 } else { 0.0 };
		let pw = 220.0f32.min(c.text_width(pname, &t::TYPE_TITLE)) + 20.0 + extra;
		let pick = Rect::new(x, hy - 17.0, pw, 34.0);
		button(c, &mut self.targets, Hit::Preset, pick);
		c.text(pname, Rect::new(pick.x + 10.0, pick.y, pw - 20.0 - extra, pick.h), &t::TYPE_TITLE, k.text1, Align::Left);
		if presets {
			chevron(c, pick.x + pw - 18.0, hy, 0, k.text3);
		}
		x += pw;
		let next = Rect::new(x, hy - 16.0, 32.0, 32.0);
		button(c, &mut self.targets, Hit::Next, next);
		chevron(c, next.x + 16.0, hy, 1, if presets { k.text2 } else { k.text3 });
		let theme = Rect::new(w - t::S4 - 32.0, hy - 16.0, 32.0, 32.0);
		if theme.contains(self.hover_x, self.hover_y) {
			c.fill(theme, k.bg2, t::RADIUS_SMALL);
		}
		theme_icon(c, theme.x + 16.0, hy, k.text2);
		self.targets.push(Target { kind: Hit::Theme, r: theme, index: -1 });
		self.menu_rect = Rect::new(pick.x, pick.y + pick.h + 6.0, 280.0, 0.0);

		// the body, scrolled
		let body = Rect::new(0.0, t::HEADER, w, 0.0f32.max(h - t::HEADER - t::FOOTER));
		c.push_clip(body);
		let colw = 4.0 * (t::KNOB + 24.0) + 3.0 * t::S6 + 120.0;
		let bx = t::S6.max((w - colw) / 2.0);
		let mut y = body.y + t::S5 - self.scroll;
		let title = if p >= 0 && p < d.num_presets { text(comp.presets()[p as usize].name) } else { text(d.name) };
		c.text(title, Rect::new(bx, y, w - bx - t::S5, t::TYPE_SOUND.line), &t::TYPE_SOUND, k.text1, Align::Left);
		y += t::TYPE_SOUND.line + t::S1;
		c.text(text(d.summary), Rect::new(bx, y, w - bx - t::S5, t::TYPE_BODY.line), &t::TYPE_BODY, k.text2, Align::Left);
		y += t::TYPE_BODY.line + t::S6;
		let hs = self.heroes();
		let cell = t::KNOB + 24.0;
		let per_row = 1.max(4.min(((w - 2.0 * bx + t::S6) / (cell + t::S6)) as i32)) as usize;
		for (n, &i) in hs.iter().enumerate() {
			let cx = bx + (n % per_row) as f32 * (cell + t::S6);
			let cy = y + (n / per_row) as f32 * (t::KNOB + t::S1 + 18.0 + t::S5);
			let r = Rect::new(cx, cy, cell, t::KNOB + t::S1 + 18.0);
			if params[i as usize].kind == NSC_PARAM_TOGGLE {
				let sw = Rect::new(cx + cell / 2.0 - 16.0, cy + t::KNOB / 2.0 - 9.0, 32.0, 18.0);
				Self::switch(c, k, sw, self.h.value(i) >= 0.5);
				self.paint_label(c, Rect::new(r.x - 4.0, r.y + t::KNOB + t::S1, r.w + 8.0, 18.0), i);
				self.targets.push(Target { kind: Hit::Toggle, r: Rect::new(r.x, r.y, r.w, t::KNOB), index: i });
			} else {
				let active = self.drag == i || r.contains(self.hover_x, self.hover_y);
				self.paint_knob(c, r, i, active);
				self.targets.push(Target { kind: Hit::Knob, r: Rect::new(r.x, r.y, r.w, t::KNOB), index: i });
			}
		}
		let rows = hs.len().div_ceil(per_row);
		y += rows as f32 * (t::KNOB + t::S1 + 18.0) + rows.saturating_sub(1) as f32 * t::S5 + t::S6;
		// every parameter
		let allw = c.text_width("Every parameter", &t::TYPE_BODY_STRONG);
		let all = Rect::new(bx, y, allw + 24.0, 22.0);
		c.text("Every parameter", Rect::new(bx, y, allw + 4.0, 22.0), &t::TYPE_BODY_STRONG, k.text2, Align::Left);
		chevron(c, bx + allw + 12.0, y + 11.0, if self.all { 0 } else { 1 }, k.text3);
		self.targets.push(Target { kind: Hit::All, r: all, index: -1 });
		y += 22.0;
		if self.all {
			y += t::S3;
			let rw = colw.min(w - bx - t::S6);
			let mut group: Option<&str> = None;
			for (i, prm) in params.iter().enumerate() {
				let g = text(prm.group);
				if group != Some(g) {
					group = Some(g);
					y += t::S4;
					c.text(
						if g.is_empty() { "general" } else { g },
						Rect::new(bx, y, rw, t::TYPE_MICRO.line),
						&t::TYPE_MICRO,
						k.text3,
						Align::Left,
					);
					y += t::TYPE_MICRO.line + t::S1;
				}
				self.paint_slider_row(c, Rect::new(bx, y, rw, t::ROW), i as i32);
				y += t::ROW;
			}
			y += t::S4;
			c.text("play", Rect::new(bx, y, rw, t::TYPE_MICRO.line), &t::TYPE_MICRO, k.text3, Align::Left);
			y += t::TYPE_MICRO.line + t::S1;
			Self::paint_icon(c, "mono", bx, y + (t::ROW - t::ICON_ROW) / 2.0, t::ICON_ROW, k.text2, k.bg0);
			c.text("mono", Rect::new(bx + t::ICON_ROW + 8.0, y, 180.0 - t::ICON_ROW - 8.0, t::ROW), &t::TYPE_BODY, k.text2, Align::Left);
			let sw = Rect::new(bx + 180.0, y + t::ROW / 2.0 - 9.0, 32.0, 18.0);
			Self::switch(c, k, sw, self.h.mono());
			self.targets.push(Target { kind: Hit::Mono, r: sw, index: -1 });
			y += t::ROW;
		}
		y += t::S6;
		self.content_h = y + self.scroll - body.y;
		c.pop_clip();

		// the footer
		let fy = h - t::FOOTER;
		c.fill(Rect::new(0.0, fy, w, t::FOOTER), k.bg0, 0.0);
		let voices = self.h.voices();
		let f = format!("{} voice{} playing{}", voices, if voices == 1 { "" } else { "s" }, if self.h.mono() { " · mono" } else { "" });
		c.disc(t::S4 + 3.0, fy + t::FOOTER / 2.0, 3.0, if voices > 0 { k.blue } else { k.text3 });
		c.text(&f, Rect::new(t::S4 + 12.0, fy, w / 2.0, t::FOOTER), &t::TYPE_SMALL, k.text3, Align::Left);
		c.text(
			&format!("awva {}", text(d.version)),
			Rect::new(w / 2.0, fy, w / 2.0 - t::S4, t::FOOTER),
			&t::TYPE_SMALL,
			k.text3,
			Align::Right,
		);

		if self.menu && d.num_presets > 0 {
			self.paint_menu(c);
		} else if self.tip >= 0 {
			// (laid out by this paint: the anchor is the parameter's name, under the knob or in the row)
			if let Some(t) = self.targets.iter().rev().find(|t| t.index == self.tip && t.kind == Hit::Param) {
				self.tip_anchor = t.r;
			}
			self.paint_tip(c);
		}

		// what this paint showed
		self.seen = (0..params.len() as i32).map(|i| self.h.value(i)).collect();
		self.seen_preset = self.h.preset();
		self.seen_voices = voices;
		self.seen_mono = self.h.mono();
		self.seen_dark = k.dark;
	}

	// --- input -----------------------------------------------------------------------------------

	fn hit(&self, x: f32, y: f32) -> Target {
		let menu = |t: &&Target| t.kind == Hit::MenuItem || t.kind == Hit::Menu;
		self.targets.iter().rev().filter(|t| !self.menu || menu(t)).find(|t| t.r.contains(x, y)).copied().unwrap_or_default()
	}

	/// input, in points: true if a paint is needed
	pub fn mouse_down(&mut self, x: f32, y: f32, _shift: bool, double_click: bool) -> bool {
		let tg = self.hit(x, y);
		self.tip = -1;
		self.rest_ticks = -1_000_000; // (no tooltip until the pointer moves to another target)
		let comp = self.h.component();
		let np = comp.desc().num_presets;
		if self.menu {
			if tg.kind == Hit::MenuItem {
				self.h.select_preset(tg.index);
			}
			if tg.kind != Hit::Menu {
				self.menu = false;
			}
			return true;
		}
		match tg.kind {
			Hit::Prev | Hit::Next => {
				if np > 0 {
					let p = self.h.preset();
					let n = if p < 0 { 0 } else { (p + if tg.kind == Hit::Next { 1 } else { -1 } + np) % np };
					self.h.select_preset(n);
				}
				true
			}
			Hit::Preset => {
				self.menu = np > 0;
				self.menu_scroll = 0.0f32.max((self.h.preset() - 3) as f32 * t::ROW);
				true
			}
			Hit::Theme => {
				let dark = self.colors().dark;
				self.h.set_theme(if dark { "light" } else { "dark" });
				true
			}
			Hit::All => {
				self.all = !self.all;
				true
			}
			Hit::Mono => {
				let m = self.h.mono();
				self.h.set_mono(!m);
				true
			}
			Hit::Toggle => {
				self.h.begin(tg.index);
				let v = if self.h.value(tg.index) >= 0.5 { 0.0 } else { 1.0 };
				self.h.set(tg.index, v);
				self.h.end(tg.index);
				true
			}
			Hit::Knob | Hit::Slider => {
				self.h.begin(tg.index);
				if double_click {
					self.h.set(tg.index, comp.params()[tg.index as usize].def);
					self.h.end(tg.index);
					return true;
				}
				self.drag = tg.index;
				self.drag_kind = tg.kind;
				self.drag_rect = tg.r;
				self.drag_y = y;
				self.drag_v = self.norm(tg.index);
				if tg.kind == Hit::Slider {
					self.set_norm(tg.index, (x - tg.r.x - 2.0) / 1.0f32.max(tg.r.w - 4.0));
				}
				true
			}
			_ => false,
		}
	}

	pub fn mouse_drag(&mut self, x: f32, y: f32, shift: bool) -> bool {
		self.hover_x = x;
		self.hover_y = y;
		if self.drag < 0 {
			return false;
		}
		if self.drag_kind == Hit::Knob {
			self.drag_v = (self.drag_v - (y - self.drag_y) / if shift { 800.0 } else { 200.0 }).clamp(0.0, 1.0);
			self.drag_y = y;
			self.set_norm(self.drag, self.drag_v);
		} else {
			self.set_norm(self.drag, (x - self.drag_rect.x - 2.0) / 1.0f32.max(self.drag_rect.w - 4.0));
		}
		true
	}

	pub fn mouse_up(&mut self, _x: f32, _y: f32) -> bool {
		if self.drag < 0 {
			return false;
		}
		self.h.end(self.drag);
		self.drag = -1;
		true
	}

	pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
		let before = self.hit(self.hover_x, self.hover_y);
		self.hover_x = x;
		self.hover_y = y;
		let after = self.hit(x, y);
		let changed = before.kind != after.kind || before.index != after.index;
		if changed {
			self.rest_ticks = 0;
			if self.tip >= 0 {
				self.tip = -1;
				return true;
			}
		}
		changed || self.menu
	}

	/// dy > 0: up / away
	pub fn wheel(&mut self, x: f32, y: f32, dy: f32) -> bool {
		if self.menu {
			self.menu_scroll -= dy * 40.0;
			return true;
		}
		let tg = self.hit(x, y);
		if tg.kind == Hit::Knob || tg.kind == Hit::Slider {
			let p = &self.params()[tg.index as usize];
			let step = if p.kind != NSC_PARAM_CONTINUOUS && p.max > p.min { 1.0 / (p.max - p.min) } else { 0.01 };
			self.h.begin(tg.index);
			let n = self.norm(tg.index) + if dy > 0.0 { step } else { -step };
			self.set_norm(tg.index, n);
			self.h.end(tg.index);
			return true;
		}
		let maxs = 0.0f32.max(self.content_h - (self.h_px - t::HEADER - t::FOOTER));
		let s = (self.scroll - dy * 40.0).clamp(0.0, maxs);
		if s == self.scroll {
			return false;
		}
		self.scroll = s;
		true
	}

	/// 30 times a second: true when something it shows changed (a value, the preset, the voices, a
	/// tooltip due)
	pub fn tick(&mut self) -> bool {
		// a tooltip once the pointer has rested on a parameter (not while dragging or in the menu)
		if self.tip < 0 && self.drag < 0 && !self.menu {
			let tg = self.hit(self.hover_x, self.hover_y);
			let param = tg.index >= 0 && matches!(tg.kind, Hit::Knob | Hit::Slider | Hit::Toggle | Hit::Param);
			if param {
				self.rest_ticks += 1;
				if self.rest_ticks == TIP_TICKS {
					self.tip = tg.index;
					return true;
				}
			}
		}
		if self.h.preset() != self.seen_preset
			|| self.h.voices() != self.seen_voices
			|| self.h.mono() != self.seen_mono
			|| self.colors().dark != self.seen_dark
		{
			return true;
		}
		let n = self.params().len();
		self.seen.len() != n || (0..n).any(|i| self.h.value(i as i32) != self.seen[i])
	}
}

#[cfg(test)]
mod tests {
	use super::canvas::Measure;
	use super::*;
	use crate::component::Instance;

	/// a host on the va engine's component: its values set, its gestures counted
	struct H {
		inst: Instance,
		gestures: std::rc::Rc<std::cell::Cell<i32>>,
	}
	impl Host for H {
		fn component(&self) -> Component {
			self.inst.c
		}
		fn preset(&self) -> i32 {
			self.inst.preset()
		}
		fn value(&self, i: i32) -> f32 {
			self.inst.param(i)
		}
		fn begin(&mut self, _: i32) {
			self.gestures.set(self.gestures.get() + 1);
		}
		fn set(&mut self, i: i32, v: f32) {
			let _ = self.inst.set_param(i, v);
		}
		fn end(&mut self, _: i32) {}
		fn select_preset(&mut self, i: i32) {
			self.inst.set_preset(i);
		}
		fn mono(&self) -> bool {
			false
		}
		fn set_mono(&mut self, _: bool) {}
		fn voices(&self) -> i32 {
			0
		}
		fn theme(&self) -> String {
			"light".into()
		}
		fn set_theme(&mut self, _: &str) {}
		fn os_dark(&self) -> bool {
			false
		}
	}

	fn editor() -> (Editor, std::rc::Rc<std::cell::Cell<i32>>) {
		let inst = Instance::new(Component(&awva_va::awva_va_full));
		let _ = inst.init(48000, 10);
		let g = std::rc::Rc::new(std::cell::Cell::new(0));
		let mut e = Editor::new(Box::new(H { inst, gestures: g.clone() }));
		e.paint(&mut Measure, 760.0, 480.0);
		(e, g)
	}
	/// the first hero knob's centre, as the layout puts it at 760 points wide
	fn first_knob() -> (f32, f32) {
		let colw = 4.0 * (t::KNOB + 24.0) + 3.0 * t::S6 + 120.0;
		let bx = t::S6.max((760.0 - colw) / 2.0);
		let y0 = t::HEADER + t::S5 + t::TYPE_SOUND.line + t::S1 + t::TYPE_BODY.line + t::S6;
		(bx + (t::KNOB + 24.0) / 2.0, y0 + t::KNOB / 2.0)
	}

	#[test]
	fn a_pointer_resting_on_a_knob_shows_its_tooltip() {
		let (mut e, _) = editor();
		let (x, y) = first_knob();
		e.mouse_move(x, y);
		for _ in 0..TIP_TICKS - 1 {
			e.tick();
		}
		assert_eq!(e.tip, -1);
		assert!(e.tick(), "the tooltip is due: a paint");
		assert_eq!(e.tip, e.heroes()[0]);
		assert!(e.mouse_move(-1.0, -1.0), "the pointer leaves: the tooltip goes");
		assert_eq!(e.tip, -1);
	}

	#[test]
	fn a_knob_dragged_up_is_one_gesture_and_a_higher_value() {
		let (mut e, g) = editor();
		let (x, y) = first_knob();
		let i = e.heroes()[0];
		let before = e.host().value(i);
		e.mouse_move(x, y);
		assert!(e.mouse_down(x, y, false, false));
		for k in 1..=10 {
			e.mouse_drag(x, y - 4.0 * k as f32, false);
		}
		assert!(e.mouse_up(x, y - 40.0));
		assert_eq!(g.get(), 1);
		assert!(e.host().value(i) > before);
	}

	#[test]
	fn the_preset_menu_picks_a_preset() {
		let (mut e, _) = editor();
		let pick = e.targets.iter().find(|t| t.kind == Hit::Preset).expect("the picker").r;
		assert!(e.mouse_down(pick.x + 5.0, pick.y + 5.0, false, false));
		assert!(e.menu);
		e.paint(&mut Measure, 760.0, 480.0);
		let item = *e.targets.iter().find(|t| t.kind == Hit::MenuItem && t.index == 2).expect("the third preset");
		e.mouse_down(item.r.x + 5.0, item.r.y + 5.0, false, false);
		assert!(!e.menu);
		assert_eq!(e.host().preset(), 2);
	}
}
