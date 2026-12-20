// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The footer: audio and MIDI in one line, the CPU, the limiter while it works, a notice. A line in
// butter only where the user can act on it.
use gpui::prelude::*;
use gpui::{AnyElement, div, px};

use super::Screen;
use super::controls::dot;
use crate::core::{AudioMode, PortState, StreamState};
use crate::theme::{self, Colors, text};

impl Screen {
	/// the audio part of the footer's line
	pub fn audio_line(&self) -> String {
		let a = &self.k.audio;
		match a.state {
			StreamState::Running => format!(
				"{}{} · {:.1} kHz · key to sound {:.1} ms",
				a.device,
				if a.mode == AudioMode::Exclusive { " (exclusive)" } else { "" },
				a.rate as f64 / 1000.0,
				self.k.latency.total_ms
			),
			StreamState::Null => "No audio output (--no-audio)".into(),
			StreamState::Failed => format!("Audio: {}", if a.message.is_empty() { "not running" } else { &a.message }),
			StreamState::Off => "Audio off".into(),
		}
	}

	/// the MIDI part of the footer's line, and whether it asks for an action
	pub fn midi_line(&self) -> (String, bool) {
		let ports = &self.k.ports;
		if let Some(b) = ports.iter().find(|p| matches!(p.state, PortState::Busy | PortState::Failed)) {
			return (format!("{}: {}", b.name, b.message), true);
		}
		let open: Vec<&str> = ports.iter().filter(|p| p.state == PortState::Open).map(|p| p.name.as_str()).collect();
		if open.is_empty() { ("No MIDI input".into(), false) } else { (format!("MIDI in: {}", open.join(", ")), false) }
	}

	pub(super) fn footer(&self, k: &Colors) -> AnyElement {
		let a = &self.k.audio;
		let st = self.k.status;
		// exclusive asked for, shared playing (a Bluetooth output that glitched at every buffer, a
		// volume that can't be read, a device that refused): the reason, in one line
		let running = a.state == StreamState::Running;
		let fallback = running && a.wanted == AudioMode::Exclusive && a.mode != AudioMode::Exclusive && !a.message.is_empty();
		let failed = a.state == StreamState::Failed;
		let mut row = div()
			.h(px(theme::FOOTER))
			.flex_none()
			.px(px(theme::S4))
			.flex()
			.items_center()
			.child(dot(
				if running {
					k.sage
				} else if failed {
					k.error
				} else {
					k.text3
				},
				6.0,
			))
			.child(div().w(px(6.0)).flex_none())
			.child(
				text(div(), theme::SMALL, if failed { k.error } else { k.text3 })
					.min_w_0()
					.flex_shrink(1.0)
					.truncate()
					.child(self.audio_line()),
			)
			.child(div().w(px(theme::S4)).flex_none())
			.child(text(div(), theme::SMALL, k.text3).flex_none().child(format!("CPU {}%", (st.cpu * 100.0).round() as i32)));
		if st.reduction_db > 0.5 {
			row = row
				.child(div().w(px(theme::S4)).flex_none())
				.child(text(div(), theme::SMALL, k.butter).flex_none().child(format!("limiter −{:.1} dB", st.reduction_db)));
		}
		if let Some(n) = &self.k.note {
			row = row.child(div().w(px(theme::S4)).flex_none()).child(text(div(), theme::SMALL, k.butter).flex_none().child(n.clone()));
		}
		if fallback || !a.notice.is_empty() {
			row = row.child(div().w(px(theme::S4)).flex_none()).child(
				text(div(), theme::SMALL, k.butter).min_w_0().flex_shrink(1.0).truncate().child(if a.notice.is_empty() {
					a.message.clone()
				} else {
					a.notice.clone()
				}),
			);
		}
		let (midi, busy) = self.midi_line();
		row.child(div().flex_1().min_w(px(theme::S4)))
			.child(text(div(), theme::SMALL, if busy { k.butter } else { k.text3 }).min_w_0().flex_shrink(1.0).truncate().child(midi))
			.into_any_element()
	}
}
