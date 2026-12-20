// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugins' editor, rendered offscreen to PNGs (no window, no host): the screenshots of the
//! editor in both themes, and a check that it paints with an engine's descriptor.
//!   editor_shot ENGINE OUT_DIR
//! writes OUT_DIR/editor_<engine>_{light,dark}.png (760 x 480 points at 2x), the "Every parameter"
//! view (_params, 760 x 760), the preset menu (_menu) and the first hero's tooltip (_tip).
use std::process::ExitCode;

use awva_plugin::awva_host::abi::NscComponent;
use awva_plugin::awva_host::{Component, Instance};
use awva_plugin::editor::{Editor, Host, canvas};

/// every engine's component (the full profile, as its plugin has it)
fn component(id: &str) -> Option<&'static NscComponent> {
	Some(match id {
		"accordion" => &awva_accordion::awva_accordion_full,
		"bowed" => &awva_bowed::awva_bowed_full,
		"brass" => &awva_brass::awva_brass_full,
		"clarinet" => &awva_clarinet::awva_clarinet_full,
		"ep" => &awva_ep::awva_ep_full,
		"modal" => &awva_modal::awva_modal_full,
		"reed" => &awva_reed::awva_reed_full,
		"sine" => &awva_sine::awva_sine_full,
		"va" => &awva_va::awva_va_full,
		"wind" => &awva_wind::awva_wind_full,
		_ => return None,
	})
}

/// the editor's host: an instance of the component at 48 kHz, its third factory preset (when it has
/// three), three voices playing, the theme given
struct ShotHost {
	inst: Instance,
	theme: String,
}

impl ShotHost {
	fn new(c: Component, theme: &str) -> ShotHost {
		let mut inst = Instance::new(c, 48000, 10).expect("the engine at 48 kHz");
		if c.desc().num_presets > 2 {
			inst.set_preset(2);
		}
		ShotHost { inst, theme: theme.to_string() }
	}
}

impl Host for ShotHost {
	fn component(&self) -> Component {
		self.inst.c()
	}
	fn preset(&self) -> i32 {
		self.inst.preset()
	}
	fn value(&self, i: i32) -> f32 {
		self.inst.param(i as usize)
	}
	fn begin(&mut self, _: i32) {}
	fn set(&mut self, i: i32, v: f32) {
		self.inst.set_param(i as usize, v);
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
		3
	}
	fn theme(&self) -> String {
		self.theme.clone()
	}
	fn set_theme(&mut self, t: &str) {
		self.theme = t.to_string();
	}
	fn os_dark(&self) -> bool {
		false
	}
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().collect();
	if args.len() < 3 {
		eprintln!("usage: editor_shot ENGINE OUT_DIR");
		return ExitCode::from(2);
	}
	let Some(c) = component(&args[1]).and_then(|c| Component::new(c).ok()) else {
		eprintln!("editor_shot: no engine {}", args[1]);
		return ExitCode::from(2);
	};
	let (out, id) = (&args[2], c.id());
	let mut bad = 0;
	for theme in ["light", "dark"] {
		let base = format!("{out}/editor_{id}_{theme}");
		let editor = |f: &dyn Fn(&mut Editor)| {
			let mut e = Editor::new(Box::new(ShotHost::new(c, theme)));
			f(&mut e);
			e
		};
		let mut shot = |mut e: Editor, h: f32, name: &str| {
			let ok = canvas::render(&mut e, 760.0, h, 2.0).is_some_and(|p| p.save_png(format!("{base}{name}.png")).is_ok());
			bad += !ok as i32;
		};
		shot(editor(&|_| {}), 480.0, "");
		shot(editor(&|e| e.show_all(true)), 760.0, "_params"); // "Every parameter" open, taller
		shot(editor(&|e| e.show_menu(true)), 480.0, "_menu"); // the preset menu
		// the first hero's tooltip: its icon, label and hover text
		let tip = c.hero_names(-1).first().and_then(|h| c.param_named(h)).map_or(-1, |i| i as i32);
		shot(editor(&|e| e.show_tip(tip)), 480.0, "_tip");
		println!("editor_shot: {base}.png");
	}
	if bad > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
