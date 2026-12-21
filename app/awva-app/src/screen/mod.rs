// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The one screen (DESIGN.md, "Layout"): the header (the mark, the engine, the preset, MIDI, the
// level, the theme, settings), the sound (its name and its hero knobs, every parameter below on
// request), the footer (audio and MIDI in one line), and the settings panel over the right edge,
// under the header. The header is the window's title bar too (header.rs).
mod body;
mod controls;
mod footer;
mod header;
mod menu;
mod settings;

use awva_core::awva_host::param;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
	AnyElement, App, Bounds, Context, DispatchPhase, FocusHandle, KeyBinding, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString,
	Task, Window, WindowAppearance, actions, canvas, div,
};

pub use self::menu::MenuKind;
use crate::controller::Controller;
use crate::core::{ParamInfo, Theme};
use crate::theme::{self, Colors, colors};

actions!(awva, [Rescan, Dismiss, FocusNext, FocusPrev]);

/// The keys the screen answers: Ctrl+R (Cmd+R) rescans the engines, Esc closes a menu or the
/// settings panel, Tab and Shift+Tab walk the controls.
pub fn bind_keys(cx: &mut App) {
	cx.bind_keys([
		KeyBinding::new("ctrl-r", Rescan, Some("awva")),
		KeyBinding::new("cmd-r", Rescan, Some("awva")),
		KeyBinding::new("escape", Dismiss, Some("awva")),
		KeyBinding::new("tab", FocusNext, Some("awva")),
		KeyBinding::new("shift-tab", FocusPrev, Some("awva")),
	]);
}

/// The window around the screen, as the header needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
	/// the header draws minimize, maximize and close itself (Windows, Linux); false where the OS
	/// draws its own over the bar (macOS's traffic lights)
	pub draws_controls: bool,
	/// the OS's own buttons sit at the bar's left (macOS)
	pub traffic_lights: bool,
	/// the header is the window's bar (the app's window); false: a header only (tests)
	pub window_bar: bool,
}

impl Chrome {
	/// the app's own window on this OS
	pub fn native() -> Self {
		Self { draws_controls: !cfg!(target_os = "macos"), traffic_lights: cfg!(target_os = "macos"), window_bar: true }
	}
}

/// the traffic lights' room on macOS: the first 20 in, each 14 wide and 23 apart (AppKit's 9 px gap
/// since macOS 26, 6 before: the room is the wider one's), then the gutter
pub const MAC_LEADING_INSET: f32 = 20.0 + 2.0 * 23.0 + 14.0 + 16.0;

/// a parameter the screen shows: the engine's (its index in Sound::params) or a master effect's
/// (its index in Sound::effects)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
	Engine(usize),
	Fx(usize),
}

impl Param {
	/// its control's id: `<what>-<index>`, an effect's `fx-<what>-<index>` (`knob-3`, `fx-knob-19`)
	pub fn id(self, what: &str) -> String {
		match self {
			Param::Engine(i) => format!("{what}-{i}"),
			Param::Fx(i) => format!("fx-{what}-{i}"),
		}
	}
	/// its name in the Tab order: `<what> <name>`, an effect's `effect <what> <name>`
	pub fn focus_name(self, what: &str, name: &str) -> String {
		match self {
			Param::Engine(_) => format!("{what} {name}"),
			Param::Fx(_) => format!("effect {what} {name}"),
		}
	}
}

/// a drag in progress (the pointer pressed on a control and moving)
#[derive(Clone, Copy, Debug)]
pub enum Drag {
	/// a knob: up and down turn it (200 px for the whole range; Shift: 800)
	Knob { index: Param, v: f64, y: Pixels },
	/// a parameter's ribbon: the value under the pointer
	Ribbon { index: Param, bounds: Bounds<Pixels> },
	/// the level: the level under the pointer
	Level { bounds: Bounds<Pixels> },
}

/// what a key does to a control
#[derive(Clone, Default)]
pub struct Keys {
	/// Enter or Space
	pub press: Option<Act>,
	/// the arrow keys: +1 up or right, -1 down or left; Shift: fine
	pub arrow: Option<Arrow>,
	pub home: Option<Act>,
	pub end: Option<Act>,
	/// Delete or Backspace: the default
	pub reset: Option<Act>,
}

pub type Act = Rc<dyn Fn(&mut Screen, &mut Window, &mut Context<Screen>)>;
/// an arrow key: the direction (+1, -1) and whether Shift is down (fine)
pub type Arrow = Rc<dyn Fn(&mut Screen, i32, bool, &mut Window, &mut Context<Screen>)>;

pub fn act(f: impl Fn(&mut Screen, &mut Window, &mut Context<Screen>) + 'static) -> Option<Act> {
	Some(Rc::new(f))
}

pub struct Screen {
	pub k: Controller,
	pub chrome: Chrome,
	/// the settings panel open, and how often it was opened (its slide's id)
	pub settings: bool,
	settings_opened: usize,
	/// "Every parameter" open
	pub all: bool,
	/// "Every effect" open
	pub effects: bool,
	pub menu: Option<MenuKind>,
	menu_opened: usize,
	/// menus fade in and the settings panel slides in (not in the screenshots)
	pub animate: bool,
	/// the control under the pointer (its id)
	hover: Option<SharedString>,
	/// the parameter whose tooltip shows (its id), and the wait before it does
	tip: Option<SharedString>,
	tip_wait: Option<Task<()>>,
	drag: Option<Drag>,
	/// every control's focus, by its name (the Tab order is the order they are drawn in)
	focus: HashMap<SharedString, FocusHandle>,
	root: FocusHandle,
	/// the OS's light or dark, where a test gives it
	pub os_dark: Option<bool>,
	_ticks: Vec<Task<()>>,
}

impl Screen {
	/// The screen over a controller. poll: read the core's status 30 times a second and its ports and
	/// output every two seconds (the app; the tests drive the ticks themselves).
	pub fn new(k: Controller, chrome: Chrome, poll: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
		let root = cx.focus_handle();
		window.focus(&root, cx);
		let mut ticks = Vec::new();
		if poll {
			ticks.push(cx.spawn(async move |this, cx| {
				loop {
					cx.background_executor().timer(Duration::from_millis(33)).await;
					let alive = this.update(cx, |s, cx| {
						let ch = s.k.tick();
						if ch.screen || ch.status {
							cx.notify();
						}
					});
					if alive.is_err() {
						break;
					}
				}
			}));
			ticks.push(cx.spawn(async move |this, cx| {
				loop {
					cx.background_executor().timer(Duration::from_secs(2)).await;
					let alive = this.update(cx, |s, cx| {
						s.slow_tick();
						cx.notify();
					});
					if alive.is_err() {
						break;
					}
				}
			}));
		}
		cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
		Self {
			k,
			chrome,
			settings: false,
			settings_opened: 0,
			all: false,
			effects: false,
			menu: None,
			menu_opened: 0,
			animate: poll,
			hover: None,
			tip: None,
			tip_wait: None,
			drag: None,
			focus: HashMap::new(),
			root,
			os_dark: None,
			_ticks: ticks,
		}
	}

	/// the two-second tick: the ports and the output read again (a test calls it)
	pub fn slow_tick(&mut self) {
		self.k.slow_tick();
	}

	pub fn dark(&self, window: &Window) -> bool {
		match self.k.theme {
			Theme::Dark => true,
			Theme::Light => false,
			Theme::System => {
				self.os_dark.unwrap_or_else(|| matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark))
			}
		}
	}

	pub fn open_settings(&mut self, open: bool) {
		if open && !self.settings {
			self.settings_opened += 1;
		}
		self.settings = open;
		self.menu = None;
	}

	/// a parameter's tooltip shown at once (the screenshots): `knob-<index>`, `row-name-<index>`
	/// (an effect's: `fx-knob-<index>`, `fx-row-name-<index>`)
	pub fn show_tip(&mut self, id: &str) {
		self.tip = Some(SharedString::from(id.to_string()));
	}

	/// the pointer over a control at once (the screenshots): its id (`knob-<index>`, `picker-engine`)
	pub fn show_hover(&mut self, id: &str) {
		self.hover = Some(SharedString::from(id.to_string()));
	}

	/// the name of the control with the keyboard's focus (the tests walk the Tab order by it)
	pub fn focused(&self, window: &Window) -> Option<SharedString> {
		self.focus.iter().find(|(_, h)| h.is_focused(window)).map(|(n, _)| n.clone())
	}

	/// a control's focus (made the first time it is drawn)
	fn focus_of(&mut self, name: &SharedString, cx: &mut Context<Self>) -> FocusHandle {
		self.focus.entry(name.clone()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
	}

	fn is_hover(&self, id: &str) -> bool {
		self.hover.as_ref().is_some_and(|h| h == id)
	}

	fn set_hover(&mut self, id: &SharedString, on: bool, cx: &mut Context<Self>) {
		if on {
			if self.hover.as_ref() != Some(id) {
				self.hover = Some(id.clone());
				cx.notify();
			}
		} else if self.hover.as_ref() == Some(id) {
			self.hover = None;
			cx.notify();
		}
	}

	/// the pointer rests on a parameter: its tooltip after a while; leaves or presses: gone
	fn rest(&mut self, id: &SharedString, on: bool, cx: &mut Context<Self>) {
		if on {
			let id = id.clone();
			self.tip_wait = Some(cx.spawn(async move |this, cx| {
				cx.background_executor().timer(theme::TIP_DELAY).await;
				let _ = this.update(cx, |s, cx| {
					s.tip = Some(id);
					cx.notify();
				});
			}));
		} else {
			self.tip_wait = None;
			if self.tip.as_ref() == Some(id) {
				self.tip = None;
				cx.notify();
			}
		}
	}

	fn untip(&mut self, cx: &mut Context<Self>) {
		self.tip_wait = None;
		if self.tip.take().is_some() {
			cx.notify();
		}
	}

	fn start_drag(&mut self, d: Drag, at: Point<Pixels>, cx: &mut Context<Self>) {
		self.drag = Some(d);
		self.untip(cx);
		self.drag_to(at, false, cx);
	}

	fn drag_to(&mut self, at: Point<Pixels>, fine: bool, cx: &mut Context<Self>) {
		let Some(d) = self.drag else { return };
		match d {
			Drag::Knob { index, v, y } => {
				let Some(p) = self.param(index).cloned() else { return };
				let dy = f32::from(at.y - y) as f64;
				let span = p.max - p.min;
				let nv = (v - dy / if fine { 800.0 } else { 200.0 } * span).clamp(p.min, p.max);
				self.drag = Some(Drag::Knob { index, v: nv, y: at.y });
				self.set_param(index, nv, cx);
			}
			Drag::Ribbon { index, bounds } => {
				let Some(p) = self.param(index).cloned() else { return };
				let mut v = p.min + crate::widgets::ribbon_at(bounds, at.x) * (p.max - p.min);
				if p.kind != 0 {
					v = v.round();
				}
				self.set_param(index, v, cx);
			}
			Drag::Level { bounds } => {
				let db = crate::widgets::level_at(bounds, at.x);
				self.set_master(db, cx);
			}
		}
	}

	/// a parameter of the sound: the engine's or an effect's
	pub fn param(&self, p: Param) -> Option<&ParamInfo> {
		let s = self.k.sound.as_ref()?;
		match p {
			Param::Engine(i) => s.params.get(i),
			Param::Fx(i) => s.effects.get(i),
		}
	}

	/// a parameter set: clamped to its range, whole for steps; nothing when unchanged
	pub fn set_param(&mut self, index: Param, v: f64, cx: &mut Context<Self>) {
		let Some(p) = self.param(index) else { return };
		let v = param::settle(v, p.min, p.max, p.kind);
		if v != p.value {
			match index {
				Param::Engine(i) => self.k.set_param(i, v),
				Param::Fx(i) => self.k.set_fx(i, v),
			}
			cx.notify();
		}
	}

	pub fn set_master(&mut self, db: f64, cx: &mut Context<Self>) {
		let db = db.clamp(crate::widgets::LEVEL_MIN_DB, crate::widgets::LEVEL_MAX_DB);
		if (db - self.k.status.master_db as f64).abs() > 1e-6 {
			self.k.set_master(db);
			cx.notify();
		}
	}

	pub fn toggle_theme(&mut self, dark_now: bool, cx: &mut Context<Self>) {
		let t = match self.k.theme {
			Theme::System => {
				if dark_now {
					Theme::Light
				} else {
					Theme::Dark
				}
			}
			Theme::Light => Theme::Dark,
			Theme::Dark => Theme::Light,
		};
		self.k.set_theme(t);
		cx.notify();
	}

	/// while a drag goes on: the pointer's moves and its release, wherever they are
	fn drag_catcher(&self, cx: &mut Context<Self>) -> AnyElement {
		let view = cx.entity().downgrade();
		canvas(
			|_, _, _| (),
			move |_, _, window: &mut Window, _: &mut App| {
				let v = view.clone();
				window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
					if phase == DispatchPhase::Bubble {
						let _ = v.update(cx, |s, cx| s.drag_to(e.position, e.modifiers.shift, cx));
					}
				});
				let v = view.clone();
				window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
					if phase == DispatchPhase::Bubble {
						let _ = v.update(cx, |s, cx| {
							s.drag = None;
							cx.notify();
						});
					}
				});
			},
		)
		.absolute()
		.size_0()
		.into_any_element()
	}
}

impl Render for Screen {
	fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
		let dark = self.dark(window);
		let k: &'static Colors = colors(dark);
		let header = self.header(k, dark, window, cx);
		let body = self.body(k, window, cx);
		let footer = self.footer(k);
		let mut root = theme::text(div(), theme::BODY, k.text1)
			.id("awva")
			.key_context("awva")
			.track_focus(&self.root)
			.size_full()
			.relative()
			.overflow_hidden()
			.bg(theme::c(k.bg0))
			.on_action(cx.listener(|s: &mut Screen, _: &Rescan, _, cx| {
				s.k.rescan();
				cx.notify();
			}))
			.on_action(cx.listener(|s: &mut Screen, _: &Dismiss, _, cx| {
				if s.menu.is_some() {
					s.menu = None;
				} else if s.settings {
					s.settings = false;
				}
				cx.notify();
			}))
			.on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
			.on_action(cx.listener(|_, _: &FocusPrev, window, cx| window.focus_prev(cx)))
			.child(div().flex().flex_col().size_full().child(header).child(body).child(footer));
		if self.settings {
			root = root.child(self.settings_panel(k, window, cx));
		}
		if self.drag.is_some() {
			root = root.child(self.drag_catcher(cx));
		}
		if self.chrome.window_bar && cfg!(all(unix, not(target_os = "macos"))) {
			root = root.child(header::resize_edges(window));
		}
		root
	}
}
