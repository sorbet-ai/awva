// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The screen's header (DESIGN.md, "Layout"): the mark, the engine and preset pickers, MIDI, the
// level, the theme, settings. It is the window's title bar too ("The window's bar"): wherever it has
// no control (the logo, the MIDI dot, the bare stretch after the pickers, the gaps) a drag moves the
// window, a double click maximizes it (macOS: the user's setting), a right click opens the window's
// menu. Windows and Linux: the window's own buttons end the row (minimize, maximize or restore,
// close); macOS: the traffic lights are the OS's, at the bar's left.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
	AnyElement, CursorStyle, ElementId, ImageFrame, MouseButton, MouseDownEvent, Pixels, RenderImage, ResizeEdge, Role, SharedString,
	Window, WindowControlArea, div, img, px,
};

use super::controls::dot;
use super::{MAC_LEADING_INSET, MenuKind, Screen, act};
use crate::icons::{self, Icon};
use crate::theme::{self, Colors, alpha, c, text};

/// the logo's height in the bar
const LOGO_HEIGHT: f32 = 22.0;
/// three window buttons of 32, and the gutter under close
const WINDOW_CONTROLS: f32 = 3.0 * 32.0 + theme::S2;

/// The logo at a scale factor: scaled down from its 2048 px once, with a good filter (the GPU's
/// own filtering of a far larger texture aliases).
fn logo(scale: f32) -> Arc<RenderImage> {
	static CACHE: OnceLock<Mutex<HashMap<u32, Arc<RenderImage>>>> = OnceLock::new();
	let key = (scale * 100.0).round() as u32;
	let cache = CACHE.get_or_init(Default::default);
	if let Some(i) = cache.lock().expect("the logo cache").get(&key) {
		return i.clone();
	}
	let src = image::load_from_memory_with_format(theme::LOGO, image::ImageFormat::Png).expect("the logo").into_rgba8();
	let h = (LOGO_HEIGHT * scale).round().max(1.0) as u32;
	let w = ((src.width() as f32) * h as f32 / src.height() as f32).round() as u32;
	let small = image::imageops::resize(&src, w, h, image::imageops::FilterType::Lanczos3);
	let mut bgra = small.into_raw();
	for p in bgra.as_chunks_mut::<4>().0 {
		p.swap(0, 2);
	}
	let frame = ImageFrame::from_bgra(w, h, bgra, Duration::ZERO).expect("the logo's pixels");
	let i = Arc::new(RenderImage::from_frames([frame]));
	cache.lock().expect("the logo cache").insert(key, i.clone());
	i
}

/// the logo's width in the bar
fn logo_width() -> f32 {
	LOGO_HEIGHT * 2048.0 / 463.0
}

impl Screen {
	pub(super) fn header(&mut self, k: &'static Colors, dark: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
		let bar = self.chrome.window_bar;
		let controls = bar && self.chrome.draws_controls;
		let lead = if bar && self.chrome.traffic_lights && !window.is_fullscreen() { MAC_LEADING_INSET } else { 0.0 };
		let (pad_l, pad_r) = (lead.max(theme::S4), if controls { 0.0 } else { theme::S4 });
		let width = f32::from(window.viewport_size().width) - pad_l - pad_r;
		// a narrow window (the 720 minimum): the pickers give way first, never the level and the
		// buttons; the MIDI word goes, its dot stays; where the window's own buttons leave under
		// 640 px, the level's figure goes too, its ribbon stays
		let narrow = width < 900.0;
		let gap = if narrow { theme::S3 } else { theme::S5 };
		let gap_level = if narrow { theme::S2 } else { theme::S5 };
		let gap_buttons = if narrow { theme::S2 } else { theme::S3 };
		let gap_window = if narrow { theme::S2 } else { theme::S4 };
		let tight = width - if controls { gap_window + WINDOW_CONTROLS } else { 0.0 } < 640.0;

		// the pickers share what the rest of the row leaves, the engine's (a title and maybe a chip)
		// three fifths of it, each 240 px at most
		let midi_w = 8.0 + if narrow { 0.0 } else { 6.0 + 28.0 };
		let level_w = widgets_level_width(!tight);
		let rest = logo_width()
			+ gap
			+ gap
			+ midi_w
			+ gap_level
			+ level_w
			+ gap_buttons
			+ 2.0 * 32.0
			+ if controls { gap_window + WINDOW_CONTROLS } else { 0.0 };
		let left = (width - rest - theme::S2 - 2.0 * 32.0).max(0.0);
		let pick_engine = (left * 0.6).clamp(72.0, 240.0);
		let pick_preset = (left * 0.4).clamp(72.0, 240.0);

		let s = self.k.sound.clone();
		let has_presets = s.as_ref().is_some_and(|s| !s.presets.is_empty());
		let engine_menu = self.menu_for(MenuKind::Engine, k, window, cx);
		let engine = self.picker(
			"engine",
			s.as_ref().map_or("No engine", |s| s.engine.title.as_str()),
			s.as_ref().filter(|s| !s.engine.builtin).map(|s| s.engine.label.as_str()),
			pick_engine,
			act(|s, _, _| s.open_menu(MenuKind::Engine)),
			engine_menu,
			k,
			window,
			cx,
		);
		let step = |d: i32| if has_presets { act(move |s, _, _| s.k.step(d)) } else { None };
		let prev = self.button("prev", Some(Icon::ChevronLeft), None, "previous preset", step(-1), k, window, cx);
		let preset_menu = self.menu_for(MenuKind::Preset, k, window, cx);
		let preset_title = match &s {
			None => String::new(),
			Some(s) if s.presets.is_empty() => "Default".into(),
			Some(s) => s.preset_name().to_string(),
		};
		let preset = self.picker(
			"preset",
			&preset_title,
			None,
			pick_preset,
			if has_presets { act(|s, _, _| s.open_menu(MenuKind::Preset)) } else { None },
			preset_menu,
			k,
			window,
			cx,
		);
		let next = self.button("next", Some(Icon::ChevronRight), None, "next preset", step(1), k, window, cx);
		let pickers = div()
			.flex_1()
			.min_w_0()
			.flex()
			.items_center()
			.child(engine)
			.child(div().w(px(theme::S2)).flex_none())
			.child(prev)
			.child(preset)
			.child(next);

		let any_open = self.k.ports.iter().any(|p| p.state == crate::core::PortState::Open);
		let midi_color = if self.k.midi_active {
			k.blue
		} else if any_open {
			k.text3
		} else {
			k.bg3
		};
		let mut midi = div().flex().flex_none().items_center().child(dot(midi_color, 8.0));
		if !narrow {
			midi = midi.child(div().w(px(6.0))).child(text(div(), theme::SMALL, k.text2).child("MIDI"));
		}
		let level = self.level(!tight, k, window, cx);
		let theme_btn =
			self.button("theme", Some(Icon::Theme), None, "light or dark", act(move |s, _, cx| s.toggle_theme(dark, cx)), k, window, cx);
		let settings_btn = self.button(
			"settings",
			Some(Icon::Settings),
			None,
			"settings",
			act(|s, _, _| {
				let open = !s.settings;
				s.open_settings(open);
			}),
			k,
			window,
			cx,
		);

		let mut row = div()
			.absolute()
			.top_0()
			.left_0()
			.size_full()
			.flex()
			.items_center()
			.pl(px(pad_l))
			.pr(px(pad_r))
			.child(img(logo(window.scale_factor())).h(px(LOGO_HEIGHT)).w(px(logo_width())).flex_none())
			.child(div().w(px(gap)).flex_none())
			.child(pickers)
			// (a bare stretch of bar always: with long names the pickers take all they are given)
			.child(div().w(px(gap)).flex_none())
			.child(midi)
			.child(div().w(px(gap_level)).flex_none())
			.child(level)
			.child(div().w(px(gap_buttons)).flex_none())
			.child(theme_btn)
			.child(settings_btn);
		if controls {
			row = row.child(div().w(px(gap_window)).flex_none()).child(self.window_controls(k, window, cx));
		}
		let mut header = div().id("header").h(px(theme::HEADER)).w_full().flex_none().relative();
		if bar {
			header = header.child(drag_area(window));
		}
		header.child(row).into_any_element()
	}

	/// The window's own buttons where the app draws them (Windows, Linux): minimize, maximize (or
	/// restore), close, as the header's other buttons (a quiet fill on hover; close in `error`). Each
	/// takes the pointer over the header's whole height, and close out to the window's corner. They
	/// are not Tab stops, as the OS's are not: Alt+Space and Alt+F4 are theirs. Windows 11 opens its
	/// snap layouts on maximize.
	fn window_controls(&mut self, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let maximized = window.is_maximized();
		let buttons = [
			(Icon::WindowMinimize, "minimize", WindowControlArea::Min, false, 0.0),
			(
				if maximized { Icon::WindowRestore } else { Icon::WindowMaximize },
				if maximized { "restore" } else { "maximize" },
				WindowControlArea::Max,
				false,
				0.0,
			),
			(Icon::Close, "close", WindowControlArea::Close, true, theme::S2),
		];
		let mut row = div().flex().flex_none().h_full().items_center();
		for (icon, label, area, closes, trailing) in buttons {
			let sid: SharedString = format!("window-{label}").into();
			let hover = self.is_hover(&sid);
			let fg = if closes && hover {
				k.error
			} else if hover {
				k.text1
			} else {
				k.text2
			};
			let face = div()
				.size(px(32.0))
				.flex()
				.items_center()
				.justify_center()
				.rounded(px(theme::RADIUS_SMALL))
				.when(hover, |el| el.bg(if closes { alpha(k.error, 0.14) } else { c(k.bg2) }))
				.child(icons::icon(icon, fg, 16.0));
			let mut b = div()
				.id(ElementId::Name(sid.clone()))
				.occlude()
				.role(Role::Button)
				.aria_label(SharedString::from(label))
				.w(px(32.0 + trailing))
				.h_full()
				.flex()
				.items_center()
				.child(face);
			b = self.hoverable(b, &sid, cx);
			// Windows: the OS's own buttons under ours (the hit test), so the OS acts (and shows its
			// snap layouts); elsewhere the app does
			if cfg!(windows) {
				b = b.window_control_area(area);
			} else {
				b = b.on_click(cx.listener(move |_, _, window, _| match area {
					WindowControlArea::Min => window.minimize_window(),
					WindowControlArea::Max => window.zoom_window(),
					WindowControlArea::Close => window.remove_window(),
					WindowControlArea::Drag => {}
				}));
				let _ = &cx;
			}
			row = row.child(b);
		}
		row.into_any_element()
	}
}

/// the level's width in the header, with its figure or without
fn widgets_level_width(figure: bool) -> f32 {
	crate::widgets::LEVEL_WIDTH + if figure { theme::S2 + 52.0 } else { 0.0 }
}

/// the bar under the header's controls: the window's title bar
fn drag_area(_window: &Window) -> AnyElement {
	let area = div().id("titlebar").absolute().top_0().left_0().size_full();
	if cfg!(windows) {
		// (the OS's caption: a drag, a double click, a right click are its own)
		return area.window_control_area(WindowControlArea::Drag).into_any_element();
	}
	area.on_mouse_down(MouseButton::Left, |e: &MouseDownEvent, window, _| {
		if e.click_count >= 2 {
			window.titlebar_double_click();
		} else {
			window.start_window_move();
		}
	})
	.on_mouse_down(MouseButton::Right, |e: &MouseDownEvent, window, _| window.show_window_menu(e.position))
	.into_any_element()
}

/// Linux: the window's edges resize it (the OS gives a window with its own bar no frame of its own)
pub(super) fn resize_edges(window: &Window) -> AnyElement {
	if window.is_maximized() || window.is_fullscreen() {
		return div().into_any_element();
	}
	const E: f32 = 6.0;
	let edge = |id: &'static str, edge: ResizeEdge, cursor: CursorStyle| {
		div().id(id).absolute().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, _| window.start_window_resize(edge))
	};
	let e = px(E);
	let full = |d: gpui::Stateful<gpui::Div>| d;
	div()
		.absolute()
		.size_full()
		.child(full(edge("edge-top", ResizeEdge::Top, CursorStyle::ResizeUpDown).top_0().left(e).right(e).h(e)))
		.child(full(edge("edge-bottom", ResizeEdge::Bottom, CursorStyle::ResizeUpDown).bottom_0().left(e).right(e).h(e)))
		.child(full(edge("edge-left", ResizeEdge::Left, CursorStyle::ResizeLeftRight).left_0().top(e).bottom(e).w(e)))
		.child(full(edge("edge-right", ResizeEdge::Right, CursorStyle::ResizeLeftRight).right_0().top(e).bottom(e).w(e)))
		.child(full(edge("edge-tl", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight).top_0().left_0().size(e)))
		.child(full(edge("edge-tr", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft).top_0().right_0().size(e)))
		.child(full(edge("edge-bl", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft).bottom_0().left_0().size(e)))
		.child(full(edge("edge-br", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight).bottom_0().right_0().size(e)))
		.into_any_element()
}

#[allow(dead_code)]
fn unused(_: Pixels) {}
