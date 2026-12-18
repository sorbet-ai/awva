// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// awva, the standalone instrument: the UI (GPUI) over the core's C ABI (app/core, awva_app.h). The
// UI holds no logic: what it shows comes from the core, and what the user does goes to the core.
//   core.rs        the core through its C ABI ([`core::Backend`]; [`fake`] a fixed one for the tests)
//   controller.rs  what the screen shows, read from the core
//   screen/        the one screen: header (the window's bar), the sound, footer, settings
//   theme.rs       the design tokens (DESIGN.md; tokens.rs generated from design/tokens.json)
//   icons.rs       the UI's icons and the parameters' (param_icons.rs generated from assets/icons)
//   widgets.rs     the knob, the ribbons, the level: their painting and figures
use std::borrow::Cow;

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};

pub mod controller;
pub mod core;
pub mod fake;
pub mod icons;
#[rustfmt::skip]
mod param_icons;
pub mod screen;
pub mod theme;
#[rustfmt::skip]
#[allow(dead_code)]
mod tokens;
pub mod widgets;

/// the window's size at the start and its least (DESIGN.md, "Windows")
pub const WINDOW_SIZE: (f32, f32) = (1040.0, 640.0);
pub const WINDOW_MIN: (f32, f32) = (720.0, 440.0);

/// DM Sans into the text system (compiled in: the app installs no font)
pub fn load_fonts(cx: &App) {
	if let Err(e) = cx.text_system().add_fonts(vec![Cow::Borrowed(theme::DM_SANS)]) {
		eprintln!("awva: the font did not load: {e:#}");
	}
}

/// The app's window: the screen fills it, under no title bar of the OS's (the header is the bar);
/// the frame stays the OS's (its resize edges, snapping, shadow, system menu). macOS: the traffic
/// lights centred in the bar's height, the first 20 px in.
pub fn window_options(hidden: bool, cx: &App) -> WindowOptions {
	let bounds = Bounds::centered(None, size(px(WINDOW_SIZE.0), px(WINDOW_SIZE.1)), cx);
	WindowOptions {
		window_bounds: Some(WindowBounds::Windowed(bounds)),
		titlebar: Some(TitlebarOptions {
			title: Some("awva".into()),
			appears_transparent: true,
			traffic_light_position: Some(point(px(20.0), px((theme::HEADER - 14.0) / 2.0))),
		}),
		window_min_size: Some(size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
		show: !hidden,
		focus: !hidden,
		app_owns_titlebar_drag: cfg!(target_os = "macos"),
		app_id: Some("awva".into()),
		window_decorations: if cfg!(all(unix, not(target_os = "macos"))) { Some(gpui::WindowDecorations::Client) } else { None },
		..Default::default()
	}
}
