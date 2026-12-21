// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The screen against a fixed core (fake.rs: the real core's catalog and sounds), drawn by the OS's
// own renderer without a window (Direct3D 11, Metal, wgpu) and text system:
//   - the screenshots (DESIGN.md's states, both themes) into the workspace's target/screens/<os>/, each against its
//     golden (tests/goldens/<os>/: AWVA_UPDATE_GOLDENS=1 writes them), and checked for what must be
//     in them (the window's colour, the knobs' sage);
//   - three window sizes (the 720 x 440 minimum, the default, a large one) in both themes, with
//     long names, every state drawn;
//   - the Tab order and the keys; Esc; a MIDI port that leaves and comes back.
use std::path::PathBuf;
use std::sync::Arc;

use awva_app::controller::Controller;
use awva_app::core::{AudioMode, Bus, MidiPortInfo, PortState, Theme};
use awva_app::fake::FakeBackend;
use awva_app::screen::{Chrome, MenuKind, Screen};
use awva_app::theme;
use gpui::{
	AnyWindowHandle, AppContext, Entity, HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
	MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, WindowHandle, point, px, size,
};
use image::RgbaImage;

struct Shot {
	cx: HeadlessAppContext,
	window: AnyWindowHandle,
	screen: Entity<Screen>,
}

/// the chrome of the screenshots: the window's own buttons drawn (Windows and Linux)
const CHROME: Chrome = Chrome { draws_controls: true, traffic_lights: false, window_bar: true };

fn open(fake: &FakeBackend, w: f32, h: f32, dark: bool, chrome: Chrome) -> Shot {
	let mut cx =
		HeadlessAppContext::with_platform(gpui_platform::current_text_system(), Arc::new(()), gpui_platform::current_headless_renderer);
	cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(theme::DM_SANS)]).expect("DM Sans");
	cx.update(awva_app::screen::bind_keys);
	let fake = fake.clone();
	let handle: WindowHandle<Screen> = cx
		.open_window(size(px(w), px(h)), move |window, cx| {
			cx.new(|cx| {
				let mut s = Screen::new(Controller::new(Box::new(fake)), chrome, false, window, cx);
				s.os_dark = Some(dark);
				s
			})
		})
		.expect("a window");
	let screen = cx.update(|cx| handle.entity(cx)).expect("the screen");
	let window: AnyWindowHandle = handle.into();
	// (1x: the goldens at the window's size in pixels)
	cx.simulate_window_scale_factor_change(window, 1.0);
	let mut s = Shot { cx, window, screen };
	s.draw();
	s
}

impl Shot {
	fn draw(&mut self) {
		for _ in 0..2 {
			self.cx
				.update_window(self.window, |_, window, cx| {
					window.refresh();
					window.draw(cx).clear(cx);
				})
				.expect("a draw");
			self.cx.run_until_parked();
		}
	}

	fn update(&mut self, f: impl FnOnce(&mut Screen)) {
		let screen = self.screen.clone();
		self.cx.update(|cx| screen.update(cx, |s, _| f(s)));
		self.draw();
	}

	fn read<R>(&mut self, f: impl FnOnce(&Screen) -> R) -> R {
		let screen = self.screen.clone();
		self.cx.update(|cx| f(screen.read(cx)))
	}

	fn key(&mut self, k: &'static str) {
		self.cx
			.update_window(self.window, |_, window, cx| {
				window.dispatch_keystroke(Keystroke::parse(k).expect("a key"), cx);
			})
			.expect("a key");
		self.cx.run_until_parked();
		self.draw();
	}

	fn input(&mut self, e: PlatformInput) {
		self.cx.update_window(self.window, |_, window, cx| window.dispatch_event(e, cx)).expect("an event");
		self.cx.run_until_parked();
		self.draw();
	}

	fn down(&mut self, x: f32, y: f32, clicks: usize) {
		let position = point(px(x), px(y));
		self.input(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
		self.input(PlatformInput::MouseDown(MouseDownEvent {
			button: MouseButton::Left,
			position,
			modifiers: Modifiers::default(),
			click_count: clicks,
			first_mouse: false,
		}));
	}

	fn drag(&mut self, x: f32, y: f32) {
		let position = point(px(x), px(y));
		self.input(PlatformInput::MouseMove(MouseMoveEvent {
			position,
			pressed_button: Some(MouseButton::Left),
			modifiers: Modifiers::default(),
		}));
	}

	fn up(&mut self, x: f32, y: f32, clicks: usize) {
		let position = point(px(x), px(y));
		self.input(PlatformInput::MouseUp(MouseUpEvent {
			button: MouseButton::Left,
			position,
			modifiers: Modifiers::default(),
			click_count: clicks,
		}));
	}

	fn click(&mut self, x: f32, y: f32) {
		self.down(x, y, 1);
		self.up(x, y, 1);
	}

	/// a wheel turn up (+1) or down (-1), a line
	fn wheel(&mut self, x: f32, y: f32, lines: f32) {
		let position = point(px(x), px(y));
		self.input(PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() }));
		self.input(PlatformInput::Scroll(ScrollEvent {
			position,
			delta: ScrollDelta::Lines(point(0.0, lines)),
			modifiers: Modifiers::default(),
			touch_phase: TouchPhase::Moved,
			source: Default::default(),
		}));
	}

	fn focused(&mut self) -> Option<String> {
		let screen = self.screen.clone();
		self.cx.update_window(self.window, |_, window, cx| screen.read(cx).focused(window).map(|s| s.to_string())).expect("the window")
	}

	fn image(&mut self) -> RgbaImage {
		let img = self.cx.capture_screenshot(self.window).expect("a screenshot");
		let size = img.size();
		let mut px = img.into_bytes();
		for p in px.as_chunks_mut::<4>().0 {
			p.swap(0, 2);
		}
		RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, px).expect("the screenshot's pixels")
	}
}

fn os() -> &'static str {
	if cfg!(windows) {
		"windows"
	} else if cfg!(target_os = "macos") {
		"macos"
	} else {
		"linux"
	}
}

fn crate_dir() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// the share of pixels that differ by more than 48 in a channel
fn differ(a: &RgbaImage, b: &RgbaImage) -> f64 {
	if a.dimensions() != b.dimensions() {
		return 1.0;
	}
	let n = a.pixels().zip(b.pixels()).filter(|(p, q)| p.0.iter().zip(q.0.iter()).any(|(x, y)| x.abs_diff(*y) > 48)).count();
	n as f64 / (a.width() * a.height()) as f64
}

/// the screenshot into the workspace's target/screens/<os>/<name>.png, against its golden
fn check(name: &str, img: &RgbaImage) {
	let out = crate_dir().join("../../target/screens").join(os());
	std::fs::create_dir_all(&out).expect("the screens folder");
	img.save(out.join(format!("{name}.png"))).expect("a screenshot written");
	let golden = crate_dir().join("tests/goldens").join(os()).join(format!("{name}.png"));
	if std::env::var_os("AWVA_UPDATE_GOLDENS").is_some() {
		std::fs::create_dir_all(golden.parent().expect("a folder")).expect("the goldens folder");
		img.save(&golden).expect("a golden written");
		return;
	}
	let want = image::open(&golden)
		.unwrap_or_else(|e| panic!("{}: no golden ({e}): AWVA_UPDATE_GOLDENS=1 writes it", golden.display()))
		.into_rgba8();
	let d = differ(img, &want);
	assert!(d < 0.002, "{name}: {:.3} % of the pixels differ from {} (see {})", d * 100.0, golden.display(), out.display());
}

fn rgb(argb: u32) -> [u8; 3] {
	[(argb >> 16) as u8, (argb >> 8) as u8, argb as u8]
}

fn near(p: &image::Rgba<u8>, c: [u8; 3], tol: u8) -> bool {
	p.0[..3].iter().zip(c).all(|(a, b)| a.abs_diff(b) <= tol)
}

/// what every screenshot must show: the window's colour in its corners, and some sage (a value)
fn sane(name: &str, img: &RgbaImage, dark: bool, sage: bool) {
	let k = theme::colors(dark);
	let (w, h) = img.dimensions();
	for (x, y) in [(2, h / 2), (2, theme::HEADER as u32 + 4), (w / 3, h - 4)] {
		assert!(near(img.get_pixel(x, y), rgb(k.bg0), 3), "{name}: ({x}, {y}) is not the window's colour: {:?}", img.get_pixel(x, y));
	}
	if sage {
		let n = img.pixels().filter(|p| near(p, rgb(k.sage), 6)).count();
		assert!(n > 200, "{name}: no values drawn (only {n} sage pixels)");
	}
	let text = img.pixels().filter(|p| near(p, rgb(k.text1), 24)).count();
	assert!(text > 100, "{name}: no text drawn ({text} pixels of text1)");
}

fn shot(name: &str, engine: &str, w: f32, h: f32, dark: bool, f: impl FnOnce(&mut Screen)) -> RgbaImage {
	let fake = FakeBackend::new(engine, true);
	let mut s = open(&fake, w, h, dark, CHROME);
	s.update(f);
	let img = s.image();
	check(name, &img);
	img
}

#[test]
fn screenshots() {
	for (theme_name, dark) in [("light", false), ("dark", true)] {
		let img = shot(&format!("main_{theme_name}"), "bowed", 1040.0, 640.0, dark, |_| {});
		sane("main", &img, dark, true);
		let img = shot(&format!("params_{theme_name}"), "va", 1040.0, 900.0, dark, |s| s.all = true);
		sane("params", &img, dark, true);
		let img = shot(&format!("settings_{theme_name}"), "bowed", 1040.0, 900.0, dark, |s| s.open_settings(true));
		sane("settings", &img, dark, true);
		let img = shot(&format!("engines_{theme_name}"), "bowed", 1040.0, 640.0, dark, |s| s.menu = Some(MenuKind::Engine));
		sane("engines", &img, dark, true);
		let img = shot(&format!("presets_{theme_name}"), "bowed", 1040.0, 640.0, dark, |s| s.menu = Some(MenuKind::Preset));
		sane("presets", &img, dark, true);
		let img = shot(&format!("output_{theme_name}"), "bowed", 1040.0, 900.0, dark, |s| {
			s.open_settings(true);
			s.menu = Some(MenuKind::Output);
		});
		sane("output", &img, dark, true);
		let img = shot(&format!("tip_{theme_name}"), "bowed", 1040.0, 640.0, dark, |s| {
			let i = s.k.sound.as_ref().expect("a sound").heroes[0];
			s.show_hover(&format!("knob-{i}"));
			s.show_tip(&format!("knob-{i}"));
		});
		sane("tip", &img, dark, true);
		let img = shot(&format!("compact_{theme_name}"), "bowed", 720.0, 440.0, dark, |_| {});
		sane("compact", &img, dark, true);
		// the effects: their heroes, every effect open (a window tall enough for the list), the
		// reverb's tooltip
		let img = shot(&format!("effects_{theme_name}"), "bowed", 1040.0, 1860.0, dark, |s| {
			s.effects = true;
			let i = s.k.sound.as_ref().expect("a sound").effect_heroes[0];
			s.show_hover(&format!("fx-knob-{i}"));
			s.show_tip(&format!("fx-knob-{i}"));
		});
		sane("effects", &img, dark, true);
	}
}

/// a long engine title with a long package label, and a long preset name
fn long_names(fake: &FakeBackend) {
	let mut st = fake.0.borrow_mut();
	st.sound.engine.title = "Bowed Strings, the long edition of the title".into();
	st.sound.engine.label = "strings v12 (fitted against the 2026 recordings)".into();
	st.sound.engine.builtin = false;
	let i = st.sound.preset as usize;
	st.sound.presets[i].name = "a preset with a very long name indeed, longer than the column".into();
}

#[test]
fn every_size_every_state() {
	for (w, h) in [(720.0, 440.0), (1040.0, 640.0), (1400.0, 900.0)] {
		for dark in [false, true] {
			let fake = FakeBackend::new("va", true);
			long_names(&fake);
			let mut s = open(&fake, w, h, dark, CHROME);
			let name = format!("{w}x{h} {}", if dark { "dark" } else { "light" });
			sane(&name, &s.image(), dark, true);
			for state in 0..7 {
				s.update(|s| {
					s.all = state == 1;
					s.effects = state == 6;
					s.open_settings(state == 2 || state == 3);
					s.menu = match state {
						3 => Some(MenuKind::Output),
						4 => Some(MenuKind::Engine),
						5 => Some(MenuKind::Preset),
						_ => None,
					};
				});
				let img = s.image();
				assert_eq!(img.dimensions(), (w as u32, h as u32), "{name} state {state}");
			}
			// the header keeps its buttons inside the window at every size: close's cross is drawn
			// in the last 48 px
			s.update(|s| {
				s.menu = None;
				s.open_settings(false);
			});
			let img = s.image();
			let k = theme::colors(dark);
			let ink = (img.width() - 48..img.width())
				.flat_map(|x| (8..48).map(move |y| (x, y)))
				.filter(|&(x, y)| near(img.get_pixel(x, y), rgb(k.text2), 40))
				.count();
			assert!(ink > 10, "{name}: the close button is not at the window's right edge");
		}
	}
	let _ = os();
}

#[test]
fn the_macos_bar_leaves_the_traffic_lights_room() {
	let fake = FakeBackend::new("bowed", true);
	for dark in [false, true] {
		let mut s = open(&fake, 1040.0, 640.0, dark, Chrome { draws_controls: false, traffic_lights: true, window_bar: true });
		let img = s.image();
		check(if dark { "main_dark_macos_bar" } else { "main_light_macos_bar" }, &img);
		// the logo starts MAC_LEADING_INSET (96) px in: nothing but the bar's colour before it (the
		// lights end at 80 on macOS 26 and later)
		let k = theme::colors(dark);
		for x in 0..awva_app::screen::MAC_LEADING_INSET as u32 - 4 {
			for y in 8..48 {
				assert!(near(img.get_pixel(x, y), rgb(k.bg0), 3), "the traffic lights' room is drawn on at ({x}, {y})");
			}
		}
	}
}

#[test]
fn tab_walks_the_controls_and_the_keys_work_them() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 640.0, false, CHROME);
	let mut stops = Vec::new();
	for _ in 0..12 {
		s.key("tab");
		stops.push(s.focused().unwrap_or_else(|| "?".into()));
	}
	for want in ["Bowed Strings", "previous preset", "cello", "next preset", "level", "light or dark", "settings"] {
		assert!(stops.iter().any(|x| x == want), "no Tab stop {want:?} in {stops:?}");
	}
	assert!(!stops.iter().any(|x| x == "?"), "every stop is a named control: {stops:?}");
	let tab_to = |s: &mut Shot, name: &str| {
		for _ in 0..40 {
			s.key("tab");
			if s.focused().as_deref() == Some(name) {
				return;
			}
		}
		panic!("no Tab stop {name:?} in 40 stops");
	};
	// the level: the arrow keys move it by 1 dB, Delete puts it back to -18
	tab_to(&mut s, "level");
	s.key("up");
	assert!(fake.calls().iter().any(|c| c == "master -17"), "{:?}", fake.calls());
	s.key("delete");
	assert_eq!(fake.calls().last().map(String::as_str), Some("master -18"));
	// the theme button: Enter presses it
	tab_to(&mut s, "light or dark");
	s.key("enter");
	assert_eq!(fake.0.borrow().theme, Theme::Dark);
	// a knob: the arrows, Home
	tab_to(&mut s, "knob force_hi");
	let before = fake.calls().len();
	s.key("right");
	assert_eq!(fake.calls().len(), before + 1);
	assert!(fake.calls().last().expect("a call").starts_with("param "));
	s.key("home");
	assert!(fake.calls().last().expect("a call").starts_with("param "));
	// settings: Enter opens it, Esc closes it
	tab_to(&mut s, "settings");
	s.key("enter");
	assert!(s.read(|x| x.settings));
	s.key("escape");
	assert!(!s.read(|x| x.settings));
	// Ctrl+R (Cmd+R) rescans the engines
	s.key(if cfg!(target_os = "macos") { "cmd-r" } else { "ctrl-r" });
	assert_eq!(fake.calls().last().map(String::as_str), Some("rescan"));
}

#[test]
fn the_effects_set_the_cores_effects() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 900.0, false, CHROME);
	let sound = s.read(|x| x.k.sound.clone().expect("a sound"));
	let named = |n: &str| sound.effects.iter().position(|p| p.name == n).expect("an effect");
	let (rv, dl, time, bypass) = (named("rvmix"), named("dlmix"), named("dltime"), named("bypass"));
	assert_eq!(sound.effect_heroes, [rv, dl], "the effects' heroes: the reverb's and the delay's levels");
	// every effect has its label and hover text, and an icon that is drawn or none
	for p in &sound.effects {
		assert!(!p.label.is_empty() && !p.hover.is_empty(), "{}: its words", p.name);
		assert!(p.icon.is_empty() || awva_icons::has_param_icon(&p.icon), "{}: no drawing for {:?}", p.name, p.icon);
	}
	let tab_to = |s: &mut Shot, name: &str| {
		for _ in 0..80 {
			s.key("tab");
			if s.focused().as_deref() == Some(name) {
				return;
			}
		}
		panic!("no Tab stop {name:?} in 80 stops");
	};
	// a hero: the arrows, Delete for the default
	tab_to(&mut s, "effect knob rvmix");
	s.key("right");
	let want = sound.effects[rv].value + (sound.effects[rv].max - sound.effects[rv].min) / 100.0;
	assert_eq!(fake.calls().last().cloned(), Some(format!("fx {rv} {want:.3}")));
	assert_eq!(s.read(|x| x.k.sound.as_ref().expect("a sound").effects[rv].value), want);
	s.key("delete");
	assert_eq!(fake.calls().last().cloned(), Some(format!("fx {rv} {:.3}", sound.effects[rv].def)));
	// the delay's knob: End, its maximum; never an engine parameter
	tab_to(&mut s, "effect knob dlmix");
	s.key("end");
	assert_eq!(fake.calls().last().cloned(), Some(format!("fx {dl} 1.000")));
	assert!(!fake.calls().iter().any(|c| c.starts_with("param ")), "no engine parameter changed: {:?}", fake.calls());
	// "Every effect": every effect as a row; a row's keys, bypass's switch
	tab_to(&mut s, "every effect");
	s.key("enter");
	assert!(s.read(|x| x.effects));
	tab_to(&mut s, "effect row dltime");
	s.key("home");
	assert_eq!(fake.calls().last().cloned(), Some(format!("fx {time} {:.3}", sound.effects[time].min)));
	tab_to(&mut s, "switch effect bypass");
	s.key("enter");
	assert_eq!(fake.calls().last().cloned(), Some(format!("fx {bypass} 1.000")));
	let img = s.image();
	sane("every effect", &img, false, true);
}

#[test]
fn a_midi_port_leaves_and_comes_back() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 900.0, false, CHROME);
	assert_eq!(s.read(|x| x.midi_line()), ("MIDI in: MPE controller".to_string(), false));
	s.update(|x| x.open_settings(true));
	// unplugged: the core lists it no more; the UI reads the ports again (its 2 s tick)
	let keyboard = fake.0.borrow().ports[1].clone();
	fake.0.borrow_mut().ports = vec![keyboard.clone()];
	s.update(|x| x.slow_tick());
	assert_eq!(s.read(|x| x.midi_line()).0, "No MIDI input");
	assert!(s.read(|x| x.k.ports.iter().all(|p| p.name != "MPE controller")), "the panel lists the ports that are there");
	// back, busy in another app first, then open
	let port = |state: PortState, message: &str| MidiPortInfo {
		id: "mpe".into(),
		name: "MPE controller".into(),
		enabled: true,
		state,
		message: message.into(),
	};
	fake.0.borrow_mut().ports = vec![port(PortState::Busy, "held by another app: close it, or turn the port off here"), keyboard.clone()];
	s.update(|x| x.slow_tick());
	let (line, busy) = s.read(|x| x.midi_line());
	assert!(busy && line.starts_with("MPE controller: held by another app"), "the footer says what to do: {line}");
	fake.0.borrow_mut().ports = vec![port(PortState::Open, ""), keyboard];
	s.update(|x| x.slow_tick());
	assert_eq!(s.read(|x| x.midi_line()), ("MIDI in: MPE controller".to_string(), false), "nothing stale once it is open");
}

#[test]
fn the_engine_menu_plays_an_engine_and_refuses_a_broken_package() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 640.0, false, CHROME);
	s.update(|x| x.k.select_engine("package:sax-old"));
	assert!(fake.calls().iter().any(|c| c == "engine package:sax-old"));
	assert!(s.read(|x| x.k.message.clone()).is_some_and(|m| !m.is_empty()), "a refused package says why");
	s.update(|x| x.k.select_engine("builtin:va"));
	assert!(fake.calls().iter().any(|c| c == "engine builtin:va"));
	s.update(|x| x.k.step(1));
	assert!(fake.calls().iter().any(|c| c.starts_with("preset ")));
}

// --- the pointer, on the 1040 x 640 screen of the bowed strings (main_light.png: the first knob
// at (322, 203), the level's ribbon from 673 to 785 at y 24, the pickers and buttons on y 28) ---------

fn param_calls(fake: &FakeBackend) -> Vec<String> {
	fake.calls().into_iter().filter(|c| c.starts_with("param ")).collect()
}

#[test]
fn a_knob_drag_sets_the_parameter_in_the_core() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 640.0, false, CHROME);
	let i = s.read(|x| x.k.sound.as_ref().expect("a sound").heroes[0]);
	let before = s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].value);
	s.down(322.0, 203.0, 1);
	s.drag(322.0, 183.0);
	s.drag(322.0, 163.0);
	s.up(322.0, 163.0, 1);
	let after = s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].value);
	assert!(after > before || after == s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].max), "{before} -> {after}");
	assert!(param_calls(&fake).iter().any(|c| c.starts_with(&format!("param {i} "))), "{:?}", fake.calls());
	// a double click: the default
	s.down(322.0, 203.0, 1);
	s.up(322.0, 203.0, 1);
	s.down(322.0, 203.0, 2);
	s.up(322.0, 203.0, 2);
	let def = s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].def);
	assert_eq!(s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].value), def);
}

#[test]
fn a_wheel_turn_over_a_knob_turns_the_knob_and_over_the_level_sets_the_level() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 640.0, false, CHROME);
	let i = s.read(|x| x.k.sound.as_ref().expect("a sound").heroes[1]);
	let before = s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].value);
	s.wheel(454.0, 203.0, 1.0);
	let after = s.read(|x| x.k.sound.as_ref().expect("a sound").params[i].value);
	assert!(after > before, "a wheel turn up turns it up: {before} -> {after}");
	s.wheel(730.0, 24.0, 1.0);
	assert!(fake.calls().iter().any(|c| c == "master -17"), "{:?}", fake.calls());
	// a click on the level's ribbon: the level under the pointer
	s.click(770.0, 24.0);
	let last = fake.calls().last().cloned().unwrap_or_default();
	let db: f64 = last.strip_prefix("master ").and_then(|v| v.parse().ok()).unwrap_or(-99.0);
	assert!(db > -5.0, "a click near the ribbon's end: {last}");
}

#[test]
fn the_header_buttons_and_the_engine_menu() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 640.0, false, CHROME);
	// the next preset
	s.click(411.0, 28.0);
	assert_eq!(fake.calls().last().map(String::as_str), Some("preset 3"));
	// the engine menu: a built-in plays; the menu closes
	s.click(199.0, 28.0);
	assert_eq!(s.read(|x| x.menu), Some(MenuKind::Engine));
	s.click(182.0, 160.0);
	assert!(fake.calls().iter().any(|c| c == "engine builtin:brass"), "{:?}", fake.calls());
	assert_eq!(s.read(|x| x.menu), None);
	// the settings button opens the panel; a press beside it closes it
	s.click(904.0, 28.0);
	assert!(s.read(|x| x.settings));
	s.click(100.0, 300.0);
	assert!(!s.read(|x| x.settings));
}

#[test]
fn exclusive_output_and_a_bluetooth_one() {
	let fake = FakeBackend::new("bowed", true);
	let mut s = open(&fake, 1040.0, 900.0, false, CHROME);
	s.update(|x| x.open_settings(true));
	// (Exclusive beside Shared, at y 316)
	s.click(797.0, 316.0);
	assert_eq!(fake.calls().last().map(String::as_str), Some("audio exclusive kept"));
	assert_eq!(s.read(|x| x.k.audio.wanted), AudioMode::Exclusive);
	// a Bluetooth output that plays shared: the reason in the footer, "Try exclusive again"
	{
		let mut st = fake.0.borrow_mut();
		st.bus = Bus::BLUETOOTH;
		st.plays = Some(AudioMode::Shared);
		st.audio_message = "Bluetooth glitched at every buffer: playing shared".into();
	}
	s.update(|x| x.slow_tick());
	let img = s.image();
	check("bluetooth_light", &img);
	assert_eq!(s.read(|x| x.k.audio.mode), AudioMode::Shared);
}
