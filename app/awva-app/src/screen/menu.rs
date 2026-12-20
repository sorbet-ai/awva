// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The popover menus (DESIGN.md, "Menu"): bg1, a hairline, a soft shadow; rows 32 high with a sage dot
// for the current one; headings in `micro`; a refused item shown, dimmed, with its reason in `error`.
// The engines, a sound's presets, the audio outputs. A menu is drawn under the picker that opened
// it; a press outside it or Esc closes it.
use gpui::prelude::*;
use gpui::{Animation, AnimationExt, AnyElement, ElementId, SharedString, Window, anchored, deferred, div, point, px};

use super::controls::{dot, shadow};
use super::{Act, Screen, act};
use crate::core::Bus;
use crate::theme::{self, Colors, c, text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
	Engine,
	Preset,
	Output,
}

pub struct MenuItem {
	pub title: String,
	pub detail: String,
	pub trailing: String,
	pub selected: bool,
	pub enabled: bool,
	pub heading: bool,
	pub on: Option<Act>,
}

impl MenuItem {
	fn heading(title: &str) -> Self {
		Self {
			title: title.into(),
			detail: String::new(),
			trailing: String::new(),
			selected: false,
			enabled: true,
			heading: true,
			on: None,
		}
	}
	fn item(title: &str, on: Option<Act>) -> Self {
		Self { title: title.into(), detail: String::new(), trailing: String::new(), selected: false, enabled: true, heading: false, on }
	}
}

/// "Ctrl+R" (Cmd+R on macOS)
pub fn rescan_keys() -> &'static str {
	if cfg!(target_os = "macos") { "Cmd+R" } else { "Ctrl+R" }
}

/// a bus as the output list and the settings show it: ioquay's text for it, nothing when unknown
pub fn bus_name(bus: Bus) -> &'static str {
	if bus == Bus::UNKNOWN { "" } else { bus.label() }
}

impl Screen {
	fn menu_items(&self, kind: MenuKind) -> (Vec<MenuItem>, f32) {
		let k = &self.k;
		match kind {
			MenuKind::Engine => {
				let current = k.sound.as_ref().map(|s| s.engine.key.clone()).unwrap_or_default();
				let mut items = vec![MenuItem::heading("built in")];
				let engine = |e: &crate::core::EngineInfo, title: &str, trailing: &str| {
					let key = e.key.clone();
					MenuItem {
						title: title.into(),
						detail: if e.ok { String::new() } else { e.error.clone() },
						trailing: trailing.into(),
						selected: e.key == current,
						enabled: e.ok,
						heading: false,
						on: act(move |s, _, cx| {
							s.k.select_engine(&key);
							cx.notify();
						}),
					}
				};
				for e in k.engines.iter().filter(|e| e.builtin) {
					items.push(engine(e, &e.title, ""));
				}
				items.push(MenuItem::heading("your engines"));
				let packages: Vec<_> = k.engines.iter().filter(|e| !e.builtin).collect();
				if packages.is_empty() {
					items.push(MenuItem { enabled: false, ..MenuItem::item("None yet", None) });
				}
				for e in packages {
					items.push(engine(e, &e.label, if e.ok { &e.title } else { "" }));
				}
				items.push(MenuItem {
					trailing: rescan_keys().into(),
					..MenuItem::item(
						"Rescan your engines",
						act(|s, _, cx| {
							s.k.rescan();
							cx.notify();
						}),
					)
				});
				(items, 300.0)
			}
			MenuKind::Preset => {
				let mut items = Vec::new();
				if let Some(s) = &k.sound {
					for (i, p) in s.presets.iter().enumerate() {
						items.push(MenuItem {
							trailing: if p.factory { String::new() } else { "file".into() },
							selected: i as i32 == s.preset,
							..MenuItem::item(&p.name, act(move |s, _, _| s.k.select_preset(i as i32)))
						});
					}
				}
				(items, 280.0)
			}
			MenuKind::Output => {
				let chosen = k.audio.chosen.clone();
				let mut items = vec![MenuItem {
					selected: chosen.is_empty(),
					..MenuItem::item("System default", act(|s, _, _| s.k.set_audio_device("")))
				}];
				for d in &k.devices {
					let id = d.id.clone();
					items.push(MenuItem {
						trailing: bus_name(d.bus).into(),
						selected: d.id == chosen,
						..MenuItem::item(&d.name, act(move |s, _, _| s.k.set_audio_device(&id)))
					});
				}
				(items, 340.0)
			}
		}
	}

	/// the menu of `kind`, as the child of what opened it (under it), when it is the one open
	pub(super) fn menu_for(&mut self, kind: MenuKind, k: &Colors, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
		if self.menu != Some(kind) {
			return None;
		}
		let (items, width) = self.menu_items(kind);
		let max_h = (f32::from(window.viewport_size().height) - theme::HEADER - 22.0).max(120.0);
		let mut list = div()
			.id("menu")
			.occlude()
			.w(px(width))
			.max_h(px(max_h))
			.overflow_y_scroll()
			.py(px(6.0))
			.rounded(px(theme::RADIUS))
			.bg(c(k.bg1))
			.border_1()
			.border_color(c(k.hairline))
			.shadow(shadow(k))
			.on_mouse_down_out(cx.listener(|s: &mut Screen, _, _, cx| {
				s.menu = None;
				cx.notify();
			}));
		for (n, it) in items.into_iter().enumerate() {
			list = list.child(self.menu_row(n, it, k, cx));
		}
		let list = if self.animate {
			list.with_animation(("menu-fade", self.menu_opened), Animation::new(theme::QUICK), |el, t| el.opacity(t)).into_any_element()
		} else {
			list.into_any_element()
		};
		Some(
			div()
				.absolute()
				.left_0()
				.top_full()
				.child(deferred(anchored().offset(point(px(0.0), px(6.0))).snap_to_window_with_margin(px(8.0)).child(list)).priority(2))
				.into_any_element(),
		)
	}

	fn menu_row(&mut self, n: usize, it: MenuItem, k: &Colors, cx: &mut Context<Self>) -> AnyElement {
		if it.heading {
			return div()
				.px(px(14.0))
				.pt(px(10.0))
				.pb(px(4.0))
				.child(text(div(), theme::MICRO, k.text3).child(it.title))
				.into_any_element();
		}
		let sid: SharedString = format!("menu-row-{n}").into();
		let hover = it.enabled && self.is_hover(&sid);
		let mut main = div().flex_1().min_w_0().flex().flex_col().child(
			text(div(), theme::BODY, if it.enabled { k.text1 } else { k.text3 }).line_clamp(2).text_ellipsis().child(it.title.clone()),
		);
		if !it.detail.is_empty() {
			main = main.child(text(div(), theme::SMALL, if it.enabled { k.text3 } else { k.error }).child(it.detail.clone()));
		}
		let mut row = div()
			.id(ElementId::Name(sid.clone()))
			.mx(px(6.0))
			.px(px(8.0))
			.py(px(6.0))
			.flex()
			.items_start()
			.rounded(px(theme::RADIUS_SMALL))
			.when(hover, |el| el.bg(c(k.bg2)))
			.child(div().w(px(14.0)).flex_none().when(it.selected, |el| el.pt(px(6.0)).child(dot(k.sage, 6.0))))
			.child(main);
		if !it.trailing.is_empty() {
			row = row.child(
				div()
					.pl(px(8.0))
					.max_w(px(128.0))
					.flex_none()
					.child(text(div(), theme::SMALL, k.text3).pt(px(1.0)).truncate().child(it.trailing.clone())),
			);
		}
		row = self.hoverable(row, &sid, cx);
		if it.enabled
			&& let Some(f) = it.on
		{
			row = row.cursor_pointer().on_click(cx.listener(move |s: &mut Screen, _, window, cx| {
				s.menu = None;
				f(s, window, cx);
				cx.notify();
			}));
		}
		row.into_any_element()
	}

	pub(super) fn open_menu(&mut self, kind: MenuKind) {
		if self.menu == Some(kind) {
			self.menu = None;
			return;
		}
		if kind == MenuKind::Output {
			// (the outputs read again as the picker opens)
			self.k.refresh_devices();
		}
		self.menu = Some(kind);
		self.menu_opened += 1;
	}
}
