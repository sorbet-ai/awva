// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The UI's icons (DESIGN.md, "Components"): chevrons, settings, theme, close, refresh, stop, the
// window's buttons, drawn with awva-icons' pen (the parameters' icons are awva-icons' own: the same
// ones the plugins' editor draws).
use std::f32::consts::PI;

use awva_icons::pen::Pen;
use gpui::{App, Bounds, IntoElement, Pixels, Styled, Window, canvas, px};

use crate::theme::c;

/// The UI's icons, drawn at 16 px in 1.6 px lines with round ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
	ChevronDown,
	ChevronLeft,
	ChevronRight,
	/// three ribbons with their stops
	Settings,
	/// a circle half filled
	Theme,
	Close,
	/// the window's own buttons: a line, a frame, a frame before another
	WindowMinimize,
	WindowMaximize,
	WindowRestore,
	Refresh,
	/// all notes off: a square
	Stop,
}

pub fn paint_icon(icon: Icon, pen: &mut Pen, s: f32) {
	let w = 1.6;
	match icon {
		Icon::ChevronDown => pen.line(&[(s * 0.28, s * 0.40), (s * 0.5, s * 0.62), (s * 0.72, s * 0.40)], w),
		Icon::ChevronLeft => pen.line(&[(s * 0.60, s * 0.28), (s * 0.38, s * 0.5), (s * 0.60, s * 0.72)], w),
		Icon::ChevronRight => pen.line(&[(s * 0.40, s * 0.28), (s * 0.62, s * 0.5), (s * 0.40, s * 0.72)], w),
		Icon::Settings => {
			for (y, x) in [(0.28, 0.65), (0.5, 0.35), (0.72, 0.58)] {
				pen.line(&[(s * 0.15, s * y), (s * 0.85, s * y)], w);
				pen.disc(s * x, s * y, 2.2);
			}
		}
		Icon::Theme => {
			let (cx, cy, r) = (s / 2.0, s / 2.0, s * 0.32);
			pen.circle(cx, cy, r, w);
			let mut half = vec![(cx, cy)];
			half.extend(Pen::arc_points(cx, cy, r, -PI / 2.0, PI));
			pen.fill(&half);
		}
		Icon::Close => {
			pen.line(&[(s * 0.3, s * 0.3), (s * 0.7, s * 0.7)], w);
			pen.line(&[(s * 0.7, s * 0.3), (s * 0.3, s * 0.7)], w);
		}
		Icon::WindowMinimize => pen.line(&[(s * 0.28, s * 0.5), (s * 0.72, s * 0.5)], w),
		Icon::WindowMaximize => pen.rrect(s * 0.28, s * 0.28, s * 0.72, s * 0.72, 1.5, w),
		Icon::WindowRestore => {
			pen.rrect(s * 0.27, s * 0.39, s * 0.61, s * 0.73, 1.5, w);
			let mut back = vec![(s * 0.41, s * 0.27)];
			back.extend(Pen::arc_points(s * 0.65, s * 0.35, s * 0.08, -PI / 2.0, PI / 2.0));
			back.push((s * 0.73, s * 0.59));
			pen.line(&back, w);
		}
		Icon::Refresh => {
			let (cx, cy, r) = (s / 2.0, s / 2.0, s * 0.3);
			pen.arc(cx, cy, r, -PI * 0.35, PI * 1.6, w);
			let (ex, ey) = (cx + (-PI * 0.35).cos() * r, cy + (-PI * 0.35).sin() * r);
			pen.line(&[(ex - 3.5, ey - 2.0), (ex, ey), (ex - 0.5, ey - 4.0)], w);
		}
		Icon::Stop => {
			let h = s * 0.23;
			pen.rrect(s / 2.0 - h, s / 2.0 - h, s / 2.0 + h, s / 2.0 + h, 2.0, w);
		}
	}
}

/// an icon as an element, `size` square
pub fn icon(i: Icon, color: u32, sz: f32) -> impl IntoElement {
	canvas(
		|_, _, _| (),
		move |b: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
			let mut pen = Pen { window, origin: b.origin, color: c(color) };
			paint_icon(i, &mut pen, sz);
		},
	)
	.size(px(sz))
	.flex_none()
}
