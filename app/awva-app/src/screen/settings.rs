// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The settings panel (380 px, over the right edge, under the header, so the window can be moved,
// minimized and closed while it is open): appearance, the audio output, the delay figures, MIDI
// inputs, play, your engines. A press beside it or Esc closes it.
use gpui::prelude::*;
use gpui::{Animation, AnimationExt, AnyElement, Div, ElementId, Window, div, px};

use super::controls::{dot, shadow};
use super::menu::bus_name;
use super::{MenuKind, Screen, act};
use crate::controller::THEMES;
use crate::core::{AudioMode, Bus, PortState, StreamState};
use crate::icons::Icon;
use crate::theme::{self, Colors, c, text};

const WIDTH: f32 = 380.0;

fn head(t: &str, k: &Colors) -> Div {
	div().pt(px(theme::S5)).pb(px(theme::S2)).child(text(div(), theme::MICRO, k.text3).child(t.to_string()))
}

fn gap(h: f32) -> Div {
	div().h(px(h)).flex_none()
}

impl Screen {
	pub(super) fn settings_panel(&mut self, k: &'static Colors, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
		let a = self.k.audio.clone();
		let mut col = div().flex().flex_col();

		let close = self.button("settings-close", Some(Icon::Close), None, "close", act(|s, _, _| s.settings = false), k, window, cx);
		col = col.child(div().flex().items_center().child(text(div(), theme::TITLE, k.text1).flex_1().child("Settings")).child(close));

		col = col.child(head("appearance", k));
		let mut seg = div().flex().gap(px(4.0));
		for (t, title) in THEMES {
			let current = self.k.theme == t;
			seg = seg.child(self.segment(title, title, current, None, std::rc::Rc::new(move |s, _, _| s.k.set_theme(t)), k, window, cx));
		}
		col = col.child(seg);

		col = col.child(head("audio output", k));
		if !self.k.devices.is_empty() {
			let label = self.k.devices.iter().find(|d| d.id == a.chosen).map_or("System default".to_string(), |d| d.name.clone());
			let menu = self.menu_for(MenuKind::Output, k, window, cx);
			let mut face = self.segment(
				"output",
				&label,
				false,
				Some(Icon::ChevronDown),
				std::rc::Rc::new(|s, _, _| s.open_menu(MenuKind::Output)),
				k,
				window,
				cx,
			);
			if let Some(m) = menu {
				face = face.child(m);
			}
			col = col.child(div().flex().child(face)).child(gap(theme::S2));
		}
		let device = if a.device.is_empty() {
			if a.state == StreamState::Null { "None (--no-audio)".to_string() } else { "No device".to_string() }
		} else {
			a.device.clone()
		};
		col = col.child(text(div(), theme::BODY, k.text1).child(device));
		let running = a.state == StreamState::Running;
		let wants_exclusive = a.wanted == AudioMode::Exclusive;
		let line = if running {
			let volume = if a.mode == AudioMode::Exclusive && a.volume >= 0.0 {
				format!(" · volume {}%", (a.volume * 100.0).round() as i64)
			} else {
				String::new()
			};
			let bus = bus_name(a.bus);
			let bus = if bus.is_empty() { String::new() } else { format!("{bus} · ") };
			format!("{bus}{} {} · {} Hz{volume}", a.backend, a.mode.name(), a.rate)
		} else if a.message.is_empty() {
			a.backend.clone()
		} else {
			a.message.clone()
		};
		col = col.child(text(div(), theme::SMALL, if a.state == StreamState::Failed { k.error } else { k.text3 }).child(line));
		if !a.notice.is_empty() {
			col = col.child(text(div(), theme::SMALL, k.butter).child(a.notice.clone()));
		}
		if running && !a.message.is_empty() {
			col = col.child(text(div(), theme::SMALL, k.butter).child(a.message.clone()));
		}
		if a.exclusive_available {
			let shared = self.segment(
				"shared",
				"Shared",
				!wants_exclusive,
				None,
				std::rc::Rc::new(|s, _, _| s.k.set_audio_mode(AudioMode::Shared, None)),
				k,
				window,
				cx,
			);
			let exclusive = self.segment(
				"exclusive",
				"Exclusive",
				wants_exclusive,
				None,
				std::rc::Rc::new(|s, _, _| s.k.set_audio_mode(AudioMode::Exclusive, None)),
				k,
				window,
				cx,
			);
			col = col.child(gap(theme::S2)).child(div().flex().gap(px(4.0)).child(shared).child(exclusive));
			if wants_exclusive && a.bus == Bus::BLUETOOTH {
				// (a Bluetooth output: no buffer offered it can't sustain; the app raises it on glitches)
				col = col.child(gap(theme::S2));
				if a.mode == AudioMode::Exclusive {
					col = col.child(text(div(), theme::SMALL, k.text3).child(format!("buffer {} frames", a.buffer)));
				} else {
					let again = self.button(
						"exclusive-again",
						Some(Icon::Refresh),
						Some("Try exclusive again"),
						"Try exclusive again",
						act(|s, _, _| s.k.set_audio_mode(AudioMode::Exclusive, None)),
						k,
						window,
						cx,
					);
					col = col.child(div().flex().child(again));
				}
			} else if wants_exclusive {
				// (256, about 5 ms, the default; 0 the device's smallest: less delay, more risk of glitches)
				let mut row =
					div().flex().items_center().gap(px(4.0)).child(text(div(), theme::SMALL, k.text3).mr(px(4.0)).child("buffer"));
				for f in [0i64, 128, 256, 512] {
					let label = if f == 0 { "smallest".to_string() } else { f.to_string() };
					row = row.child(self.segment(
						&format!("buffer-{f}"),
						&label,
						a.frames == f,
						None,
						std::rc::Rc::new(move |s, _, _| s.k.set_audio_mode(AudioMode::Exclusive, Some(f as i32))),
						k,
						window,
						cx,
					));
				}
				col = col.child(gap(theme::S2)).child(row);
			}
		}
		let restart = self.button(
			"restart-audio",
			Some(Icon::Refresh),
			Some("Restart audio"),
			"Restart audio",
			act(|s, _, _| s.k.restart_audio()),
			k,
			window,
			cx,
		);
		col = col.child(gap(theme::S2)).child(div().flex().child(restart));

		col = col.child(head("delay, key to sound", k)).child(self.latency_table(k));

		col = col.child(head("midi inputs", k));
		if self.k.ports.is_empty() {
			col = col.child(text(div(), theme::SMALL, k.text3).child("No MIDI inputs"));
		}
		for (n, p) in self.k.ports.clone().into_iter().enumerate() {
			let color = match p.state {
				PortState::Open => k.sage,
				PortState::Busy => k.butter,
				PortState::Failed => k.error,
				PortState::Closed => k.bg3,
			};
			let name = p.name.clone();
			let sw = self.switch(&format!("port-{n}"), &p.name, p.enabled, move |s, on, _, _| s.k.enable_port(&name, on), k, window, cx);
			let mut item = div().pb(px(theme::S2)).flex().flex_col().child(
				div()
					.flex()
					.items_center()
					.child(dot(color, 8.0))
					.child(gap(0.0).w(px(theme::S2)))
					.child(text(div(), theme::BODY, k.text1).flex_1().min_w_0().truncate().child(p.name.clone()))
					.child(sw),
			);
			if !p.message.is_empty() {
				item = item.child(text(div(), theme::SMALL, k.butter).pl(px(16.0)).pt(px(2.0)).child(p.message.clone()));
			}
			col = col.child(item);
		}

		col = col.child(head("play", k));
		let mono = self.k.sound.as_ref().is_some_and(|s| s.mono);
		let sw = self.switch("mono", "mono", mono, |s, on, _, _| s.k.set_mono(on), k, window, cx);
		col = col.child(div().flex().items_center().child(text(div(), theme::BODY, k.text1).flex_1().child("mono")).child(sw));
		let panic =
			self.button("panic", Some(Icon::Stop), Some("All notes off"), "All notes off", act(|s, _, _| s.k.panic()), k, window, cx);
		col = col.child(gap(theme::S2)).child(div().flex().child(panic));

		col = col.child(head("your engines", k)).child(text(div(), theme::SMALL, k.text2).child(self.k.engines_dir.clone()));
		let rescan = self.button("rescan", Some(Icon::Refresh), Some("Rescan"), "Rescan", act(|s, _, _| s.k.rescan()), k, window, cx);
		col = col.child(gap(theme::S2)).child(div().flex().child(rescan));
		for e in self.k.engines.iter().filter(|e| !e.builtin) {
			let mut about = div().flex_1().min_w_0().flex().flex_col().child(text(div(), theme::BODY, k.text1).child(e.label.clone()));
			about = about.child(text(div(), theme::SMALL, if e.ok { k.text3 } else { k.error }).child(if e.ok {
				format!("{}{} · {}", e.title, if e.version.is_empty() { String::new() } else { format!(" · {}", e.version) }, e.source)
			} else {
				e.error.clone()
			}));
			for r in &e.refused {
				about = about.child(text(div(), theme::SMALL, k.butter).child(format!("preset refused: {r}")));
			}
			col = col.child(
				div()
					.pt(px(theme::S2))
					.flex()
					.items_start()
					.child(div().pt(px(5.0)).child(dot(if e.ok { k.sage } else { k.error }, 6.0)))
					.child(gap(0.0).w(px(theme::S2)))
					.child(about),
			);
		}

		let panel = div()
			.id("settings")
			.occlude()
			.absolute()
			.top_0()
			.bottom_0()
			.w(px(WIDTH))
			.bg(c(k.bg1))
			.border_l_1()
			.border_color(c(k.hairline))
			.shadow(shadow(k))
			.overflow_y_scroll()
			.child(div().pt(px(theme::S3)).px(px(theme::S5)).pb(px(theme::S5)).child(col));
		let panel = if self.animate {
			panel
				.with_animation(("settings-slide", self.settings_opened), Animation::new(theme::OPEN), |el, t| {
					let e = 1.0 - (1.0 - t).powi(3);
					el.right(px(-WIDTH * (1.0 - e)))
				})
				.into_any_element()
		} else {
			panel.right_0().into_any_element()
		};
		div()
			.absolute()
			.top(px(theme::HEADER))
			.left_0()
			.right_0()
			.bottom_0()
			.overflow_hidden()
			.child(div().id("settings-dismiss").absolute().size_full().on_click(cx.listener(|s: &mut Screen, _, _, cx| {
				s.settings = false;
				cx.notify();
			})))
			.child(panel)
			.into_any_element()
	}

	/// the delay chain, figure by figure
	fn latency_table(&self, k: &Colors) -> Div {
		let l = &self.k.latency;
		let ms = |v: f64| format!("{v:.1} ms");
		let row = |what: &str, value: String, strong: bool| {
			div()
				.pb(px(2.0))
				.flex()
				.items_start()
				.child(
					text(div(), if strong { theme::BODY_STRONG } else { theme::SMALL }, if strong { k.text1 } else { k.text2 })
						.flex_1()
						.child(what.to_string()),
				)
				.child(text(div(), theme::VALUE, if strong { k.text1 } else { k.text2 }).child(value))
		};
		div()
			.flex()
			.flex_col()
			.child(row(
				"MIDI in to output",
				if l.midi_count > 0 {
					format!("{} ({:.1}–{:.1})", ms(l.midi_mean_ms), l.midi_min_ms, l.midi_max_ms)
				} else {
					"–".into()
				},
				false,
			))
			.child(row("engine step", format!("up to {}", ms(l.step_ms)), false))
			.child(row("engine block", format!("{} fr · {}", l.block_frames, ms(l.block_ms)), false))
			.child(row("output buffer", format!("{} fr · {}", l.buffer_frames, ms(l.buffer_ms)), false))
			.child(row("device latency", if l.stream_ms >= 0.0 { ms(l.stream_ms) } else { "–".into() }, false))
			.child(row("key to sound", ms(l.total_ms), true))
			.child(gap(theme::S2))
			.child(row(
				"glitches",
				if l.recoveries > 0 { format!("{} · re-opened {}×", l.glitches, l.recoveries) } else { l.glitches.to_string() },
				false,
			))
	}
}

#[allow(dead_code)]
fn _id(_: ElementId) {}
