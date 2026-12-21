// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The controls (DESIGN.md, "Components"), wired to the screen: the keyboard focus and its ring,
// buttons, segments, the switch, the dot, the pickers, a parameter's tooltip, the knob, a
// parameter's ribbon and the level. Every control is in the Tab order (the order they are drawn
// in): Enter or Space presses it, the arrow keys turn it (Shift: fine), Home and End go to the
// ends, Delete to the default. The control with the focus wears a 1.5 px sage ring 2 px outside it.
use awva_core::awva_host::param;
use awva_icons::pen::{self, Pen};
use gpui::prelude::*;
use gpui::{
	AnyElement, App, Bounds, CursorStyle, DispatchPhase, Div, ElementId, HitboxBehavior, KeyDownEvent, MouseButton, MouseDownEvent, Pixels,
	Role, ScrollEvent, SharedString, Stateful, Window, anchored, canvas, deferred, div, point, px,
};

use super::{Act, Drag, Keys, Param, Screen, act};
use crate::core::ParamInfo;
use crate::icons::{self, Icon};
use crate::theme::{self, Colors, alpha, c, text};
use crate::widgets::{self, LevelColors};

/// how a button looks
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
	/// icon only: a fill on hover
	Quiet,
	/// with a label: bg2, bg3 on hover
	Labelled,
}

impl Screen {
	/// `el` as a control in the Tab order, named `name`, answering `keys`; its ring while it has the
	/// keyboard's focus. A disabled control is skipped.
	pub(super) fn focusable(
		&mut self,
		el: Stateful<Div>,
		name: impl Into<SharedString>,
		radius: f32,
		keys: Keys,
		enabled: bool,
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> Stateful<Div> {
		if !enabled {
			return el;
		}
		let name = name.into();
		let fh = self.focus_of(&name, cx);
		let ring = fh.is_focused(window) && window.last_input_was_keyboard();
		let el = el.track_focus(&fh).relative().on_key_down(cx.listener(move |s: &mut Screen, e: &KeyDownEvent, window, cx| {
			let fine = e.keystroke.modifiers.shift;
			let run = |f: &Option<Act>, s: &mut Screen, window: &mut Window, cx: &mut Context<Screen>| match f {
				Some(f) => {
					f(s, window, cx);
					true
				}
				None => false,
			};
			let handled = match e.keystroke.key.as_str() {
				"enter" | "space" => run(&keys.press, s, window, cx),
				"up" | "right" => keys.arrow.as_ref().map(|f| f(s, 1, fine, window, cx)).is_some(),
				"down" | "left" => keys.arrow.as_ref().map(|f| f(s, -1, fine, window, cx)).is_some(),
				"home" => run(&keys.home, s, window, cx),
				"end" => run(&keys.end, s, window, cx),
				"delete" | "backspace" => run(&keys.reset, s, window, cx),
				_ => false,
			};
			if handled {
				cx.stop_propagation();
				cx.notify();
			}
		}));
		if ring {
			el.child(
				div()
					.absolute()
					.top(px(-2.0))
					.left(px(-2.0))
					.right(px(-2.0))
					.bottom(px(-2.0))
					.border(px(1.5))
					.border_color(c(k.sage))
					.rounded(px(radius + 2.0)),
			)
		} else {
			el
		}
	}

	/// a control that lights up under the pointer (its id in `hover`)
	pub(super) fn hoverable(&self, el: Stateful<Div>, id: &SharedString, cx: &mut Context<Self>) -> Stateful<Div> {
		let i = id.clone();
		el.on_hover(cx.listener(move |s: &mut Screen, on: &bool, _, cx| s.set_hover(&i, *on, cx)))
	}

	/// A button: an icon, a label or both; `tip` its name (the Tab order's, the screen reader's).
	/// None: disabled.
	pub(super) fn button(
		&mut self,
		id: &str,
		icon: Option<Icon>,
		label: Option<&str>,
		tip: &str,
		on: Option<Act>,
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let kind = if label.is_some() { ButtonKind::Labelled } else { ButtonKind::Quiet };
		let sid: SharedString = format!("button-{id}").into();
		let enabled = on.is_some();
		let hover = enabled && self.is_hover(&sid);
		let fg = if !enabled {
			k.text3
		} else if hover {
			k.text1
		} else {
			k.text2
		};
		let bg = match kind {
			ButtonKind::Labelled => Some(if hover { k.bg3 } else { k.bg2 }),
			ButtonKind::Quiet => hover.then_some(k.bg2),
		};
		let mut el = div()
			.id(ElementId::Name(sid.clone()))
			.occlude()
			.role(Role::Button)
			.aria_label(SharedString::from(tip.to_string()))
			.h(px(32.0))
			.flex()
			.flex_none()
			.items_center()
			.gap(px(6.0))
			.px(px(if kind == ButtonKind::Quiet { 8.0 } else { 12.0 }))
			.rounded(px(theme::RADIUS_SMALL));
		if let Some(bg) = bg {
			el = el.bg(c(bg));
		}
		if let Some(i) = icon {
			el = el.child(icons::icon(i, fg, 16.0));
		}
		if let Some(l) = label {
			el = el.child(text(div(), theme::BODY_STRONG, fg).child(l.to_string()));
		}
		el = self.hoverable(el, &sid, cx);
		if let Some(f) = on.clone() {
			el = el.cursor_pointer().on_click(cx.listener(move |s: &mut Screen, _, window, cx| {
				f(s, window, cx);
				cx.notify();
			}));
		}
		self.focusable(el, tip.to_string(), theme::RADIUS_SMALL, Keys { press: on, ..Default::default() }, enabled, k, window, cx)
			.into_any_element()
	}

	/// a segment of a choice (Settings): bg3 when chosen or under the pointer, else bg2; with a
	/// trailing chevron it is a picker's face
	pub(super) fn segment(
		&mut self,
		id: &str,
		label: &str,
		selected: bool,
		trailing: Option<Icon>,
		on: Act,
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> Stateful<Div> {
		let sid: SharedString = format!("segment-{id}").into();
		let hover = self.is_hover(&sid);
		let mut el = div()
			.id(ElementId::Name(sid.clone()))
			.occlude()
			.role(Role::Button)
			.aria_label(SharedString::from(label.to_string()))
			.h(px(30.0))
			.px(px(12.0))
			.flex()
			.flex_none()
			.items_center()
			.justify_center()
			.rounded(px(theme::RADIUS_SMALL))
			.bg(c(if selected || hover { k.bg3 } else { k.bg2 }))
			.cursor_pointer();
		el = match trailing {
			None => el.child(text(div(), theme::BODY_STRONG, if selected { k.text1 } else { k.text2 }).child(label.to_string())),
			Some(i) => el
				.max_w_full()
				.gap(px(4.0))
				.child(text(div(), theme::BODY_STRONG, k.text1).min_w_0().truncate().child(label.to_string()))
				.child(icons::icon(i, k.text3, 16.0)),
		};
		el = self.hoverable(el, &sid, cx);
		let f = on.clone();
		el = el.on_click(cx.listener(move |s: &mut Screen, _, window, cx| {
			f(s, window, cx);
			cx.notify();
		}));
		self.focusable(el, label.to_string(), theme::RADIUS_SMALL, Keys { press: Some(on), ..Default::default() }, true, k, window, cx)
	}

	/// on/off: a 32 x 18 ribbon with a dot, sage when on
	pub(super) fn switch(
		&mut self,
		id: &str,
		name: &str,
		value: bool,
		on: impl Fn(&mut Screen, bool, &mut Window, &mut Context<Screen>) + 'static,
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let on = std::rc::Rc::new(on);
		let toggle: Act = {
			let on = on.clone();
			std::rc::Rc::new(move |s, window, cx| on(s, !value, window, cx))
		};
		let t = toggle.clone();
		let el = div()
			.id(ElementId::Name(format!("switch-{id}").into()))
			.occlude()
			.role(Role::Switch)
			.aria_label(SharedString::from(name.to_string()))
			.w(px(32.0))
			.h(px(18.0))
			.flex_none()
			.p(px(3.0))
			.flex()
			.items_center()
			.when(value, |el| el.justify_end())
			.rounded(px(9.0))
			.bg(c(if value { k.sage } else { k.bg3 }))
			.cursor_pointer()
			.child(div().size(px(12.0)).rounded_full().bg(c(if value { k.on_sage } else { k.text3 })))
			.on_click(cx.listener(move |s: &mut Screen, _, window, cx| {
				t(s, window, cx);
				cx.notify();
			}));
		self.focusable(el, format!("switch {name}"), 9.0, Keys { press: Some(toggle), ..Default::default() }, true, k, window, cx)
			.into_any_element()
	}

	/// a picker's face: its title (and a package's label in a butter chip), a chevron; a fill
	/// under the pointer; it opens a menu under it (`menu`, drawn as its child)
	pub(super) fn picker(
		&mut self,
		id: &str,
		title: &str,
		detail: Option<&str>,
		max_w: f32,
		on: Option<Act>,
		menu: Option<AnyElement>,
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let sid: SharedString = format!("picker-{id}").into();
		let enabled = on.is_some();
		let hover = enabled && self.is_hover(&sid);
		// the room inside (the padding, the chevron): the chip its text's width up to 45 % of it,
		// the title the rest, 220 at most
		let inner = max_w - 20.0 - if enabled { 20.0 } else { 0.0 };
		let mut el = div()
			.id(ElementId::Name(sid.clone()))
			.occlude()
			.role(Role::Button)
			.aria_label(SharedString::from(title.to_string()))
			.h(px(34.0))
			.px(px(10.0))
			.max_w(px(max_w))
			.min_w_0()
			.flex()
			.items_center()
			.rounded(px(theme::RADIUS_SMALL))
			.when(hover, |el| el.bg(c(k.bg2)))
			.child(
				text(div(), theme::TITLE, k.text1).min_w(px(24.0)).max_w(px(220.0)).flex_shrink(1.0).truncate().child(title.to_string()),
			);
		if let Some(d) = detail {
			el = el.child(
				div()
					.ml(px(8.0))
					.px(px(6.0))
					.py(px(1.0))
					.min_w_0()
					.max_w(px((inner * 0.45).max(24.0)))
					.flex_shrink(1.0)
					.rounded(px(4.0))
					.bg(alpha(k.butter, 0.18))
					.child(text(div(), theme::SMALL, k.butter).truncate().child(d.to_string())),
			);
		}
		if enabled {
			el = el.cursor_pointer().child(div().ml(px(4.0)).child(icons::icon(Icon::ChevronDown, k.text3, 16.0)));
		}
		el = self.hoverable(el, &sid, cx);
		if let Some(f) = on.clone() {
			el = el.on_click(cx.listener(move |s: &mut Screen, _, window, cx| {
				f(s, window, cx);
				cx.notify();
			}));
		}
		if let Some(m) = menu {
			el = el.child(m);
		}
		self.focusable(el, title.to_string(), theme::RADIUS_SMALL, Keys { press: on, ..Default::default() }, enabled, k, window, cx)
			.into_any_element()
	}

	/// A parameter's tooltip around `el`: its label (strong) and its hover text, under it after the
	/// pointer rests on it; gone when it leaves or presses. Nothing without a text.
	pub(super) fn with_tip(
		&mut self,
		el: Stateful<Div>,
		id: &SharedString,
		p: &ParamInfo,
		k: &Colors,
		cx: &mut Context<Self>,
	) -> Stateful<Div> {
		if p.label.is_empty() && p.hover.is_empty() {
			return el;
		}
		let i = id.clone();
		let mut el = el
			.on_hover(cx.listener(move |s: &mut Screen, on: &bool, _, cx| {
				s.set_hover(&i, *on, cx);
				s.rest(&i, *on, cx);
			}))
			.on_any_mouse_down(cx.listener(|s: &mut Screen, _, _, cx| s.untip(cx)));
		if self.tip.as_ref() == Some(id) {
			let mut tip = div()
				.max_w(px(theme::TIP_WIDTH))
				.px(px(10.0))
				.py(px(theme::S2))
				.rounded(px(theme::RADIUS_SMALL))
				.bg(c(k.bg1))
				.border_1()
				.border_color(c(k.hairline))
				.shadow(shadow(k));
			if !p.label.is_empty() {
				tip = tip.child(text(div(), theme::SMALL_STRONG, k.text1).child(p.label.clone()));
			}
			if !p.hover.is_empty() {
				tip = tip.child(text(div(), theme::SMALL, k.text1).child(p.hover.clone()));
			}
			el = el.child(div().absolute().left_0().top_full().child(
				deferred(anchored().offset(point(px(0.0), px(theme::S2))).snap_to_window_with_margin(px(8.0)).child(tip)).priority(3),
			));
		}
		el
	}

	/// a parameter's name (lower case, spaced), led by its icon, centred
	pub(super) fn param_name(index: Param, p: &ParamInfo, k: &Colors) -> Div {
		let mut row = div().flex().items_center().justify_center().max_w_full().min_w_0();
		if awva_icons::has_param_icon(&p.icon) {
			row = row.child(pen::param_icon(&p.icon, c(k.text2), c(k.bg0), theme::ICON_SMALL)).child(div().w(px(5.0)).flex_none());
		}
		row.child(text(div(), theme::BODY, k.text2).min_w_0().truncate().child(shown_name(index, p)))
	}

	/// A knob (76 px): the value as a ribbon arc, the figure inside, the name under it. Drag up or
	/// down (200 px for the whole range; Shift: 800), scroll (the wheel is the knob's alone), double
	/// click for the default; the arrow keys, Home, End, Delete.
	pub(super) fn knob(&mut self, index: Param, p: &ParamInfo, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let sid: SharedString = index.id("knob").into();
		let dragging = matches!(self.drag, Some(Drag::Knob { index: i, .. }) if i == index);
		let active = dragging || self.is_hover(&sid);
		let size = theme::KNOB;
		let v = param::norm(p.value, p.min, p.max) as f32;
		let from = param::origin(p.min, p.max) as f32;
		let (track, arc, dot) = (k.bg3, k.sage, if active { k.text1 } else { k.text2 });
		let span = p.max - p.min;
		let step = if p.kind != 0 { 1.0 } else { span / 100.0 };
		let (value, def, min, max, kind) = (p.value, p.def, p.min, p.max, p.kind);
		let dial = div()
			.size(px(size))
			.relative()
			.flex()
			.items_center()
			.justify_center()
			.child(
				canvas(
					|_, _, _| (),
					move |b: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
						let mut pen = Pen { window, origin: b.origin, color: c(track) };
						widgets::paint_knob(&mut pen, size, v, from, track, arc, dot);
					},
				)
				.absolute()
				.size_full(),
			)
			.child(text(div(), theme::VALUE, if active { k.text1 } else { k.text2 }).child(param::format_value(value, min, max, kind)));
		let el = div()
			.id(ElementId::Name(sid.clone()))
			.occlude()
			.role(Role::Slider)
			.aria_label(SharedString::from(shown_name(index, p)))
			.aria_numeric_value(value)
			.w(px(size + 24.0))
			.flex()
			.flex_col()
			.items_center()
			.cursor(CursorStyle::ResizeUpDown)
			.child(dial)
			.child(div().h(px(theme::S1)))
			.child(Self::param_name(index, p, k))
			.on_mouse_down(
				MouseButton::Left,
				cx.listener(move |s: &mut Screen, e: &MouseDownEvent, _, cx| {
					if e.click_count >= 2 {
						s.set_param(index, def, cx);
					} else {
						s.start_drag(Drag::Knob { index, v: value, y: e.position.y }, e.position, cx);
					}
				}),
			)
			.on_scroll(cx.listener(move |s: &mut Screen, e: &ScrollEvent, _, cx| {
				let dy = f32::from(e.delta.pixel_delta(px(16.0)).y);
				if dy != 0.0 {
					s.set_param(index, value + dy.signum() as f64 * step, cx);
				}
				cx.stop_propagation();
			}));
		let el = self.with_tip(el, &sid, p, k, cx);
		let el = if p.label.is_empty() && p.hover.is_empty() { self.hoverable(el, &sid, cx) } else { el };
		self.focusable(
			el,
			index.focus_name("knob", &p.name),
			size / 2.0,
			value_keys(index, value, step, kind, min, max, def),
			true,
			k,
			window,
			cx,
		)
		.into_any_element()
	}

	/// A parameter's ribbon (in "Every parameter"): click or drag anywhere on it; double click for
	/// the default; the arrow keys, Home, End, Delete.
	pub(super) fn ribbon(&mut self, index: Param, p: &ParamInfo, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let v = param::norm(p.value, p.min, p.max) as f32;
		let from = param::origin(p.min, p.max) as f32;
		let (track, fill) = (k.bg3, k.sage);
		let (value, def, min, max, kind) = (p.value, p.def, p.min, p.max, p.kind);
		let step = if kind != 0 { 1.0 } else { (max - min) / 100.0 };
		let view = cx.entity().downgrade();
		let paint = canvas(
			|b, window: &mut Window, _: &mut App| window.insert_hitbox(b, HitboxBehavior::Normal),
			move |b: Bounds<Pixels>, hitbox, window: &mut Window, _: &mut App| {
				window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
				let mut pen = Pen { window, origin: b.origin, color: c(track) };
				widgets::paint_ribbon(&mut pen, b, v, from, track, fill);
				let view = view.clone();
				window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
					if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hitbox.is_hovered(window) {
						return;
					}
					let _ = view.update(cx, |s, cx| {
						if e.click_count >= 2 {
							s.set_param(index, def, cx);
						} else {
							s.start_drag(Drag::Ribbon { index, bounds: b }, e.position, cx);
						}
					});
				});
			},
		)
		.size_full();
		let el = div()
			.id(ElementId::Name(index.id("ribbon").into()))
			.role(Role::Slider)
			.aria_label(SharedString::from(shown_name(index, p)))
			.aria_numeric_value(value)
			.flex_1()
			.h(px(theme::ROW))
			.child(paint);
		self.focusable(
			el,
			index.focus_name("row", &p.name),
			theme::ROW / 2.0,
			value_keys(index, value, step, kind, min, max, def),
			true,
			k,
			window,
			cx,
		)
		.into_any_element()
	}

	/// The master level, dB: a short ribbon with its handle (drag, click or scroll; double click:
	/// -18 dB), the meter under it (the output's peaks, blue; butter while the limiter works), the
	/// figure beside it unless the header is tight.
	pub(super) fn level(&mut self, show_value: bool, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let st = self.k.status;
		let db = st.master_db as f64;
		let colors =
			LevelColors { track: k.bg3, fill: k.text2, meter: if st.reduction_db > 0.5 { k.butter } else { k.blue }, knob: k.text1 };
		let view = cx.entity().downgrade();
		let (pl, pr) = (st.peak_l, st.peak_r);
		let paint = canvas(
			|b, window: &mut Window, _: &mut App| window.insert_hitbox(b, HitboxBehavior::Normal),
			move |b: Bounds<Pixels>, hitbox, window: &mut Window, _: &mut App| {
				window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
				let mut pen = Pen { window, origin: b.origin, color: c(colors.track) };
				widgets::paint_level(&mut pen, b, db, pl, pr, &colors);
				let v = view.clone();
				let hb = hitbox.clone();
				window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
					if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hb.is_hovered(window) {
						return;
					}
					let _ = v.update(cx, |s, cx| {
						if e.click_count >= 2 {
							s.set_master(widgets::LEVEL_DEFAULT_DB, cx);
						} else {
							s.start_drag(Drag::Level { bounds: b }, e.position, cx);
						}
					});
				});
				let v = view.clone();
				window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
					if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
						return;
					}
					let dy = f32::from(e.delta.pixel_delta(px(16.0)).y);
					if dy != 0.0 {
						let _ = v.update(cx, |s, cx| s.set_master(db + dy.signum() as f64, cx));
					}
					cx.stop_propagation();
				});
			},
		)
		.w(px(widgets::LEVEL_WIDTH))
		.h(px(24.0));
		let keys = Keys {
			arrow: Some(std::rc::Rc::new(move |s: &mut Screen, dir, _, _, cx| s.set_master(db + dir as f64, cx))),
			home: act(|s, _, cx| s.set_master(widgets::LEVEL_MIN_DB, cx)),
			end: act(|s, _, cx| s.set_master(widgets::LEVEL_MAX_DB, cx)),
			reset: act(|s, _, cx| s.set_master(widgets::LEVEL_DEFAULT_DB, cx)),
			press: None,
		};
		let fader = div().id("level").occlude().role(Role::Slider).aria_label("level").aria_numeric_value(db).flex_none().child(paint);
		let fader = self.focusable(fader, "level", theme::RADIUS_SMALL, keys, true, k, window, cx);
		let mut row = div().flex().flex_none().items_center().child(fader);
		if show_value {
			row = row
				.child(div().w(px(theme::S2)))
				.child(text(div(), theme::VALUE, k.text2).w(px(52.0)).flex().justify_end().child(widgets::level_text(db)));
		}
		row.into_any_element()
	}
}

/// a value's keys: the arrows by a step (Shift: a tenth of it, continuous only), Home, End, Delete
fn value_keys(index: Param, value: f64, step: f64, kind: i32, min: f64, max: f64, def: f64) -> Keys {
	Keys {
		arrow: Some(std::rc::Rc::new(move |s: &mut Screen, dir, fine, _, cx| {
			let d = if fine && kind == 0 { step / 10.0 } else { step };
			s.set_param(index, value + dir as f64 * d, cx);
		})),
		home: act(move |s, _, cx| s.set_param(index, min, cx)),
		end: act(move |s, _, cx| s.set_param(index, max, cx)),
		reset: act(move |s, _, cx| s.set_param(index, def, cx)),
		press: None,
	}
}

/// a parameter's name as the screen shows it, lower case: an engine's its name (`_` a space), an
/// effect's its label (the effects' names are the board's short ones: "rvmix" is "reverb")
pub(super) fn shown_name(index: Param, p: &ParamInfo) -> String {
	match index {
		Param::Fx(_) if !p.label.is_empty() => p.label.to_lowercase(),
		_ => param::label(&p.name),
	}
}

/// the soft shadow of a menu, the settings panel, a tooltip
pub fn shadow(k: &Colors) -> Vec<gpui::BoxShadow> {
	vec![gpui::BoxShadow {
		color: c(k.shadow),
		offset: point(px(0.0), px(8.0)),
		blur_radius: px(24.0),
		spread_radius: px(0.0),
		inset: false,
	}]
}

/// a small dot: open / busy / off
pub fn dot(color: u32, size: f32) -> Div {
	div().size(px(size)).flex_none().rounded_full().bg(c(color))
}
