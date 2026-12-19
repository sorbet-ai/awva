// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The editor (editor/) as the CLAP gui extension: embedded in the host's window, resizable down to
//! the design's minimum; its theme choice in a file of the user's; its changes to the host as CLAP
//! gestures and values (the shared part's ring, which the audio thread or the params flush applies
//! and puts out), so a DAW records them as automation.
use std::sync::atomic::Ordering;

use clack_extensions::gui::AspectRatioStrategy;
use clack_extensions::gui::{GuiApiType, GuiConfiguration, GuiResizeHints, GuiSize, PluginGuiImpl, Window as ClapWindow};
use clack_plugin::prelude::*;
use clap_sys::events::{CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE};

use crate::component::{Component, NSC_PARAM_CONTINUOUS};
use crate::editor::tokens as t;
use crate::editor::window::{EditorWindow, PIXELS, Scale};
use crate::plugin::{MONO_ID, MainThread, Shared};

#[cfg(target_os = "windows")]
const API: GuiApiType<'static> = GuiApiType::WIN32;
#[cfg(target_os = "macos")]
const API: GuiApiType<'static> = GuiApiType::COCOA;
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const API: GuiApiType<'static> = GuiApiType::X11;

/// the editor's theme choice ("system", "light", "dark"), the user's for every awva plugin:
/// <app data>/awva/plugin-editor.json
fn theme_file() -> Option<std::path::PathBuf> {
	let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
	if cfg!(target_os = "windows") {
		env("APPDATA").map(|b| b.join("awva").join("plugin-editor.json"))
	} else if cfg!(target_os = "macos") {
		env("HOME").map(|h| h.join("Library/Application Support/awva/plugin-editor.json"))
	} else {
		env("XDG_CONFIG_HOME")
			.map(|c| c.join("awva/plugin-editor.json"))
			.or_else(|| env("HOME").map(|h| h.join(".config/awva/plugin-editor.json")))
	}
}
fn read_theme() -> String {
	let t = theme_file().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
	let t = String::from_utf8_lossy(&t[..t.len().min(255)]).into_owned();
	["light", "dark"].into_iter().find(|k| t.contains(&format!("\"{k}\""))).unwrap_or("system").to_string()
}
fn write_theme(theme: &str) {
	// (no awva folder yet: the choice lasts for this session)
	if let Some(f) = theme_file() {
		let _ = std::fs::write(f, format!("{{\"theme\": \"{theme}\"}}\n"));
	}
}

/// the OS's appearance: dark or not (Linux: light)
fn os_dark() -> bool {
	#[cfg(target_os = "windows")]
	{
		use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
		let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
		let val: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
		let (mut light, mut size) = (1u32, 4u32);
		// SAFETY: NUL-terminated names; a DWORD and its size
		let rc = unsafe {
			RegGetValueW(
				HKEY_CURRENT_USER,
				key.as_ptr(),
				val.as_ptr(),
				RRF_RT_REG_DWORD,
				std::ptr::null_mut(),
				(&raw mut light).cast(),
				&mut size,
			)
		};
		rc == 0 && light == 0
	}
	#[cfg(target_os = "macos")]
	{
		use objc2::MainThreadMarker;
		use objc2_app_kit::{NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication};
		use objc2_foundation::NSArray;
		let Some(mtm) = MainThreadMarker::new() else { return false };
		let a = NSApplication::sharedApplication(mtm).effectiveAppearance();
		// SAFETY: AppKit's constant appearance names
		let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
		let names = NSArray::from_slice(&[aqua, dark]);
		a.bestMatchFromAppearancesWithNames(&names).is_some_and(|n| n.isEqualToString(dark))
	}
	#[cfg(not(any(target_os = "windows", target_os = "macos")))]
	{
		false
	}
}

/// The editor's link to the plugin: the shared part, which lives as long as the plugin (the window,
/// and with it this link, is gone before the plugin: gui destroy, or the main thread's part dropped)
struct Link {
	s: *const Shared<'static>,
	theme: String,
}

// SAFETY: the shared part is Sync, and outlives the window (Link's comment)
unsafe impl Send for Link {}

impl Link {
	fn s(&self) -> &Shared<'static> {
		// SAFETY: Link's comment
		unsafe { &*self.s }
	}
	fn id(&self, i: i32) -> u32 {
		self.s().c().params()[i as usize].id
	}
}

impl crate::editor::Host for Link {
	fn component(&self) -> Component {
		self.s().c()
	}
	fn preset(&self) -> i32 {
		self.s().factory.load(Ordering::Acquire)
	}
	fn value(&self, i: i32) -> f32 {
		self.s().value(i) as f32
	}
	fn begin(&mut self, i: i32) {
		self.s().gui_push(CLAP_EVENT_PARAM_GESTURE_BEGIN, self.id(i), 0.0);
	}
	fn set(&mut self, i: i32, v: f32) {
		let p = &self.s().c().params()[i as usize];
		let mut v = v.clamp(p.min, p.max);
		if p.kind != NSC_PARAM_CONTINUOUS {
			v = v.round();
		}
		crate::plugin::store_f32(&self.s().gui_val[i as usize], v);
		self.s().gui_push(CLAP_EVENT_PARAM_VALUE, p.id, v as f64);
	}
	fn end(&mut self, i: i32) {
		self.s().gui_push(CLAP_EVENT_PARAM_GESTURE_END, self.id(i), 0.0);
	}
	fn select_preset(&mut self, i: i32) {
		let s = self.s();
		if cfg!(target_os = "linux") {
			// (the editor's thread is its own: the main thread loads it, at the host's callback)
			s.gui_preset.store(i, Ordering::Release);
			s.host.request_callback();
			return;
		}
		// (Windows, macOS: baseview runs the editor on the host's main thread)
		// SAFETY: this is the main thread
		let host = unsafe { s.host.as_main_thread_unchecked() };
		s.load_values(&host, i, -1, &[]);
		s.factory.store(i, Ordering::Release);
	}
	fn mono(&self) -> bool {
		self.s().mono.load(Ordering::Acquire)
	}
	fn set_mono(&mut self, on: bool) {
		let s = self.s();
		s.gui_push(CLAP_EVENT_PARAM_GESTURE_BEGIN, MONO_ID, 0.0);
		s.gui_push(CLAP_EVENT_PARAM_VALUE, MONO_ID, if on { 1.0 } else { 0.0 });
		s.gui_push(CLAP_EVENT_PARAM_GESTURE_END, MONO_ID, 0.0);
		if !s.active.load(Ordering::Acquire) {
			s.mono.store(on, Ordering::Release);
		}
	}
	fn voices(&self) -> i32 {
		let s = self.s();
		if s.active.load(Ordering::Acquire) { s.inst.active_voices() } else { 0 }
	}
	fn theme(&self) -> String {
		self.theme.clone()
	}
	fn set_theme(&mut self, th: &str) {
		self.theme = th.to_string();
		write_theme(th);
	}
	fn os_dark(&self) -> bool {
		os_dark()
	}
}

/// The editor while the host has one: its window once the host gives it a parent
pub struct Gui {
	window: Option<EditorWindow>,
	scale: Scale,
}

impl MainThread<'_> {
	/// the editor's size in CLAP's units
	fn gui_units(&self) -> f64 {
		if PIXELS { self.gui_scale.get() } else { 1.0 }
	}
}

impl PluginGuiImpl for MainThread<'_> {
	fn is_api_supported(&self, c: GuiConfiguration) -> bool {
		!c.is_floating && c.api_type == API
	}
	fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
		Some(GuiConfiguration { api_type: API, is_floating: false })
	}
	fn create(&self, c: GuiConfiguration) -> Result<(), PluginError> {
		if !self.is_api_supported(c) || self.gui.borrow().is_some() {
			return Err(PluginError::Message("not an editor this plugin makes"));
		}
		*self.gui.borrow_mut() = Some(Gui { window: None, scale: Scale::new(self.gui_scale.get()) });
		Ok(())
	}
	fn destroy(&self) {
		let g = self.gui.borrow_mut().take();
		drop(g); // (the window closes: its thread ends on Linux)
	}
	fn set_scale(&self, scale: f64) -> Result<(), PluginError> {
		if !PIXELS {
			return Err(PluginError::Message("macOS: points"));
		}
		let k = if scale > 0.0 { scale } else { 1.0 };
		self.gui_scale.set(k);
		if let Some(g) = self.gui.borrow().as_ref() {
			g.scale.set(k);
		}
		Ok(())
	}
	fn get_size(&self) -> Option<GuiSize> {
		let k = self.gui_units();
		let (w, h) = self.gui_size.get();
		Some(GuiSize { width: (w as f64 * k).round() as u32, height: (h as f64 * k).round() as u32 })
	}
	fn can_resize(&self) -> bool {
		true
	}
	fn get_resize_hints(&self) -> Option<GuiResizeHints> {
		Some(GuiResizeHints { can_resize_horizontally: true, can_resize_vertically: true, strategy: AspectRatioStrategy::Disregard })
	}
	fn adjust_size(&self, s: GuiSize) -> Option<GuiSize> {
		let k = self.gui_units();
		Some(GuiSize {
			width: s.width.max((t::EDITOR_MIN_WIDTH as f64 * k).round() as u32),
			height: s.height.max((t::EDITOR_MIN_HEIGHT as f64 * k).round() as u32),
		})
	}
	fn set_size(&self, s: GuiSize) -> Result<(), PluginError> {
		let k = self.gui_units();
		self.gui_size.set(((s.width as f64 / k) as f32, (s.height as f64 / k) as f32));
		if let Some(w) = self.gui.borrow().as_ref().and_then(|g| g.window.as_ref()) {
			w.resize(s.width, s.height);
		}
		Ok(())
	}
	fn set_parent(&self, parent: ClapWindow) -> Result<(), PluginError> {
		let mut gui = self.gui.borrow_mut();
		let Some(g) = gui.as_mut() else { return Err(PluginError::Message("no editor")) };
		if let Some(w) = &g.window {
			return if w.set_parent(&parent) { Ok(()) } else { Err(PluginError::Message("the host's window refused the editor")) };
		}
		g.scale.set(self.gui_scale.get());
		let size = self.get_size().unwrap_or(GuiSize { width: t::EDITOR_WIDTH as u32, height: t::EDITOR_HEIGHT as u32 });
		// SAFETY: the shared part outlives the window (Link)
		let s: *const Shared<'static> = unsafe { std::mem::transmute::<*const Shared<'_>, *const Shared<'static>>(self.shared) };
		let link = Box::new(Link { s, theme: read_theme() });
		g.window = EditorWindow::open(&parent, link, g.scale.clone(), size.width, size.height);
		if g.window.is_some() { Ok(()) } else { Err(PluginError::Message("no window")) }
	}
	fn set_transient(&self, _: ClapWindow) -> Result<(), PluginError> {
		Err(PluginError::Message("embedded only"))
	}
	fn show(&self) -> Result<(), PluginError> {
		if let Some(w) = self.gui.borrow().as_ref().and_then(|g| g.window.as_ref()) {
			w.show(true);
		}
		Ok(())
	}
	fn hide(&self) -> Result<(), PluginError> {
		if let Some(w) = self.gui.borrow().as_ref().and_then(|g| g.window.as_ref()) {
			w.show(false);
		}
		Ok(())
	}
}
