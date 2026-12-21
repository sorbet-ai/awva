// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The sound: its name, the engine's summary, the heroes (the preset's own, else the engine's; eight
// at most) four to a row, and "Every parameter": the grouped slider rows, then "play" (mono). Then
// the effects (the master effects after the engine, the board's): their heroes (the reverb's and
// the delay's levels) and "Every effect", their grouped slider rows.
use awva_core::awva_host::abi::NSC_PARAM_TOGGLE;
use awva_core::awva_host::param;
use awva_icons::pen;
use gpui::prelude::*;
use gpui::{AnyElement, ElementId, SharedString, Window, div, px};

use super::controls::shown_name;
use super::{Param, Screen, act};
use crate::core::Sound;
use crate::icons::{self, Icon};
use crate::theme::{self, Colors, c, text};

/// the sound's column at most: four knobs and their gaps, and room
const COLUMN: f32 = 4.0 * (theme::KNOB + 24.0) + 3.0 * theme::S6 + 120.0;
/// a row's icon and name together
const ROW_NAME: f32 = 180.0;

impl Screen {
	pub(super) fn body(&mut self, k: &Colors, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
		let Some(s) = self.k.sound.clone() else {
			return div()
				.flex_1()
				.flex()
				.items_center()
				.justify_center()
				.child(text(div(), theme::BODY, k.text2).child(self.k.message.clone().unwrap_or_else(|| "No engine to play.".into())))
				.into_any_element();
		};
		let heroes = s.heroes.clone(); // (the core's: the preset's, else the engine's, else the first eight)
		let mut col = div()
			.flex()
			.flex_col()
			.max_w(px(COLUMN))
			.min_w_0()
			.child(text(div(), theme::SOUND, k.text1).truncate().child(if s.presets.is_empty() {
				s.engine.title.clone()
			} else {
				s.preset_name().to_string()
			}))
			.child(div().h(px(theme::S1)))
			.child(text(div(), theme::BODY, k.text2).line_clamp(2).child(s.engine.summary.clone()));
		if self.all {
			// (the rows take the column's whole width)
			col = col.w(px(COLUMN));
		}
		if let Some(m) = &self.k.message {
			col = col.child(div().h(px(theme::S2))).child(text(div(), theme::BODY, k.error).child(m.clone()));
		}
		if self.k.status.engine_stopped != 0 {
			col = col.child(
				text(div(), theme::BODY, k.error)
					.pt(px(theme::S2))
					.child("This engine went past its safe level and was stopped. Choose another engine."),
			);
		}
		// (four to a row: 8 heroes are two rows of four)
		let mut knobs =
			div().flex().flex_wrap().gap_x(px(theme::S6)).gap_y(px(theme::S5)).max_w(px(4.0 * (theme::KNOB + 24.0) + 3.0 * theme::S6));
		for i in heroes {
			let Some(p) = s.params.get(i) else { continue };
			knobs = knobs.child(self.hero(Param::Engine(i), p, k, window, cx));
		}
		col = col.child(div().h(px(theme::S6))).child(knobs).child(div().h(px(theme::S6)));

		let face = self.disclosure("every parameter", "Every parameter", self.all, |s| s.all = !s.all, k, window, cx);
		col = col.child(div().flex().child(face));
		if self.all {
			col = col.child(div().h(px(theme::S3))).child(self.all_params(&s, k, window, cx));
		}

		// the effects: a group of their own after the engine's, as the sound goes through them
		col = col.child(div().h(px(theme::S4))).child(Self::group_heading("effects", k));
		let mut knobs = div().flex().flex_wrap().gap_x(px(theme::S6)).gap_y(px(theme::S5)).pt(px(theme::S2));
		for &i in &s.effect_heroes {
			let Some(p) = s.effects.get(i) else { continue };
			knobs = knobs.child(self.hero(Param::Fx(i), p, k, window, cx));
		}
		col = col.child(knobs).child(div().h(px(theme::S5)));
		let face = self.disclosure("every effect", "Every effect", self.effects, |s| s.effects = !s.effects, k, window, cx);
		col = col.child(div().flex().child(face));
		if self.effects {
			col = col.child(div().h(px(theme::S3))).child(self.all_effects(&s, k, window, cx));
		}
		div()
			.id("sound")
			.flex_1()
			.min_h_0()
			.overflow_y_scroll()
			.child(div().pt(px(theme::S5)).pb(px(theme::S6)).px(px(theme::S6)).flex().justify_center().child(col))
			.into_any_element()
	}

	/// a hero: a knob, or a toggle's switch
	fn hero(&mut self, i: Param, p: &crate::core::ParamInfo, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		if p.kind == NSC_PARAM_TOGGLE { self.toggle_tile(i, p, k, window, cx) } else { self.knob(i, p, k, window, cx) }
	}

	/// a disclosure ("Every parameter", "Every effect"): its words and a chevron, pressed to open or
	/// close what it heads
	fn disclosure(
		&mut self,
		name: &'static str,
		words: &'static str,
		open: bool,
		flip: fn(&mut Screen),
		k: &Colors,
		window: &Window,
		cx: &mut Context<Self>,
	) -> AnyElement {
		let face = div()
			.id(SharedString::from(name.replace(' ', "-")))
			.role(gpui::Role::Button)
			.aria_label(name)
			.flex()
			.flex_none()
			.items_center()
			.cursor_pointer()
			.child(text(div(), theme::BODY_STRONG, k.text2).child(words))
			.child(div().w(px(4.0)))
			.child(icons::icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, k.text3, 16.0))
			.on_click(cx.listener(move |s: &mut Screen, _, _, cx| {
				flip(s);
				cx.notify();
			}));
		self.focusable(
			face,
			name,
			theme::RADIUS_SMALL,
			super::Keys { press: act(move |s, _, _| flip(s)), ..Default::default() },
			true,
			k,
			window,
			cx,
		)
		.into_any_element()
	}

	/// a toggle hero: a switch where a knob would be, its name under it
	fn toggle_tile(&mut self, i: Param, p: &crate::core::ParamInfo, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let sid: SharedString = i.id("toggle").into();
		let sw = self.switch(
			&i.id("hero"),
			&switch_name(i, p),
			p.value >= 0.5,
			move |s, on, _, cx| s.set_param(i, if on { 1.0 } else { 0.0 }, cx),
			k,
			window,
			cx,
		);
		let tile = div()
			.id(ElementId::Name(sid.clone()))
			.w(px(theme::KNOB + 24.0))
			.h(px(theme::KNOB + 22.0))
			.flex()
			.flex_col()
			.items_center()
			.child(div().flex_1().flex().items_center().child(sw))
			.child(Self::param_name(i, p, k));
		self.with_tip(tile, &sid, p, k, cx).into_any_element()
	}

	fn group_heading(name: &str, k: &Colors) -> AnyElement {
		div().pt(px(theme::S4)).pb(px(theme::S1)).child(text(div(), theme::MICRO, k.text3).child(name.to_string())).into_any_element()
	}

	fn all_params(&mut self, s: &Sound, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let mut rows = div().flex().flex_col().w_full();
		let mut group: Option<&str> = None;
		for (i, p) in s.params.iter().enumerate() {
			if group != Some(p.group.as_str()) {
				group = Some(p.group.as_str());
				rows = rows.child(Self::group_heading(if p.group.is_empty() { "general" } else { &p.group }, k));
			}
			rows = rows.child(self.param_row(Param::Engine(i), p, k, window, cx));
		}
		rows = rows.child(Self::group_heading("play", k));
		let mono = self.switch(
			"mono-row",
			"mono",
			s.mono,
			|s, on, _, cx| {
				s.k.set_mono(on);
				cx.notify();
			},
			k,
			window,
			cx,
		);
		rows = rows.child(
			div()
				.h(px(theme::ROW))
				.flex()
				.items_center()
				.child(
					div()
						.w(px(ROW_NAME))
						.flex()
						.items_center()
						.child(pen::param_icon("mono", c(k.text2), c(k.bg0), theme::ICON_ROW))
						.child(div().w(px(theme::S2)))
						.child(text(div(), theme::BODY, k.text2).child("mono")),
				)
				.child(mono),
		);
		rows.into_any_element()
	}

	/// every effect as a row, under its group's heading (the effects' own groups: drive, phaser, ...)
	fn all_effects(&mut self, s: &Sound, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let mut rows = div().flex().flex_col().w_full();
		let mut group: Option<&str> = None;
		for (i, p) in s.effects.iter().enumerate() {
			if group != Some(p.group.as_str()) {
				group = Some(p.group.as_str());
				rows = rows.child(Self::group_heading(&p.group, k));
			}
			rows = rows.child(self.param_row(Param::Fx(i), p, k, window, cx));
		}
		rows.into_any_element()
	}

	/// a parameter as a row: its icon and name (its tooltip on them), a ribbon, its value
	fn param_row(&mut self, i: Param, p: &crate::core::ParamInfo, k: &Colors, window: &Window, cx: &mut Context<Self>) -> AnyElement {
		let sid: SharedString = i.id("row-name").into();
		let name = div()
			.id(ElementId::Name(sid.clone()))
			.flex()
			.items_center()
			.child(pen::param_icon(&p.icon, c(k.text2), c(k.bg0), theme::ICON_ROW))
			.child(div().w(px(theme::S2)).flex_none())
			.child(
				text(div(), theme::BODY, k.text2).w(px(ROW_NAME - theme::ICON_ROW - theme::S2 - 4.0)).truncate().child(shown_name(i, p)),
			);
		let name = self.with_tip(name, &sid, p, k, cx);
		let control = if p.kind == NSC_PARAM_TOGGLE {
			self.switch(
				&i.id("row"),
				&switch_name(i, p),
				p.value >= 0.5,
				move |s, on, _, cx| s.set_param(i, if on { 1.0 } else { 0.0 }, cx),
				k,
				window,
				cx,
			)
		} else {
			self.ribbon(i, p, k, window, cx)
		};
		div()
			.h(px(theme::ROW))
			.flex()
			.items_center()
			.child(div().w(px(ROW_NAME)).flex_none().flex().child(name))
			.child(control)
			.child(
				text(div(), theme::VALUE, k.text2)
					.w(px(64.0))
					.flex_none()
					.flex()
					.justify_end()
					.child(param::format_value(p.value, p.min, p.max, p.kind)),
			)
			.into_any_element()
	}
}

/// a switch's name in the Tab order ("switch <name>"): an engine's parameter's name, an effect's
/// "effect <name>"
fn switch_name(i: Param, p: &crate::core::ParamInfo) -> String {
	match i {
		Param::Engine(_) => p.name.clone(),
		Param::Fx(_) => format!("effect {}", p.name),
	}
}
