// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What the screen shows, read from the core: the catalog, the sound, the status (30 times a
// second), the MIDI ports and the audio output (every two seconds). It decides nothing; every
// action goes straight to the core.
use std::time::{Duration, Instant};

use crate::core::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
	System,
	Light,
	Dark,
}

impl ThemeChoice {
	pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

	/// as the core keeps it
	pub fn name(self) -> &'static str {
		match self {
			ThemeChoice::System => "system",
			ThemeChoice::Light => "light",
			ThemeChoice::Dark => "dark",
		}
	}

	pub fn title(self) -> &'static str {
		match self {
			ThemeChoice::System => "System",
			ThemeChoice::Light => "Light",
			ThemeChoice::Dark => "Dark",
		}
	}

	fn parse(s: &str) -> Self {
		Self::ALL.into_iter().find(|t| t.name() == s).unwrap_or(ThemeChoice::System)
	}
}

pub struct Controller {
	pub core: Box<dyn Backend>,
	pub engines: Vec<EngineInfo>,
	pub sound: Option<Sound>,
	pub ports: Vec<MidiPortInfo>,
	pub audio: AudioInfo,
	pub latency: LatencyInfo,
	/// the output endpoints, read again when the output picker opens
	pub devices: Vec<OutputDeviceInfo>,
	pub engines_dir: String,
	pub theme: ThemeChoice,
	/// the last refusal, shown until the next action
	pub message: Option<String>,
	/// a brief note (the stream opened again by itself), until it times out
	pub note: Option<String>,
	note_at: Instant,
	pub status: Status,
	generation: Option<u32>,
	catalog_seen: Option<u32>,
	midi_seen: u32,
	midi_at: Option<Instant>,
	/// MIDI activity: a message seen in the last 150 ms
	pub midi_active: bool,
}

/// what a tick changed: the whole screen, or only the status's figures
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
	pub screen: bool,
	pub status: bool,
}

/// what the screen shows of a status (the meters to a half pixel, the figures as written): a tick
/// that changes none of it draws nothing
fn shown(s: &Status) -> [i32; 7] {
	let meter = |peak: f32| if peak <= 0.0 { 0 } else { (crate::widgets::level_pos(20.0 * peak.log10() as f64) * 216.0).round() as i32 };
	let limiting = if s.reduction_db > 0.5 { (s.reduction_db * 10.0).round() as i32 } else { 0 };
	[
		(s.cpu * 100.0).round() as i32,
		(s.master_db * 10.0).round() as i32,
		limiting,
		meter(s.peak_l),
		meter(s.peak_r),
		s.engine_stopped,
		s.audio_state,
	]
}

impl Controller {
	pub fn new(mut core: Box<dyn Backend>) -> Self {
		let theme = ThemeChoice::parse(&core.setting("theme"));
		let mut k = Self {
			core,
			engines: Vec::new(),
			sound: None,
			ports: Vec::new(),
			audio: AudioInfo::default(),
			latency: LatencyInfo::default(),
			devices: Vec::new(),
			engines_dir: String::new(),
			theme,
			message: None,
			note: None,
			note_at: Instant::now(),
			status: Status::default(),
			generation: None,
			catalog_seen: None,
			midi_seen: 0,
			midi_at: None,
			midi_active: false,
		};
		k.reload();
		k
	}

	fn reload(&mut self) {
		self.engines = self.core.catalog();
		self.sound = self.core.sound();
		self.ports = self.core.midi_ports();
		self.audio = self.core.audio();
		self.devices = self.core.audio_devices();
		self.latency = self.core.latency();
		self.engines_dir = self.core.engines_dir();
		self.status = self.core.status();
		self.generation = Some(self.status.generation);
		self.catalog_seen = Some(self.status.catalog);
		self.midi_seen = self.status.midi_events;
	}

	/// the fast tick (30 a second): the status, and what it says changed
	pub fn tick(&mut self) -> Changed {
		let s = self.core.status();
		let mut c = Changed { screen: false, status: shown(&s) != shown(&self.status) };
		self.status = s;
		if Some(s.generation) != self.generation {
			self.generation = Some(s.generation);
			self.sound = self.core.sound();
			c.screen = true;
		}
		if Some(s.catalog) != self.catalog_seen {
			// (a package came, went or changed: the core scanned again)
			self.catalog_seen = Some(s.catalog);
			self.engines = self.core.catalog();
			self.sound = self.core.sound();
			c.screen = true;
		}
		let now = Instant::now();
		if s.midi_events != self.midi_seen {
			self.midi_seen = s.midi_events;
			self.midi_at = Some(now);
		}
		let on = self.midi_at.is_some_and(|t| now.duration_since(t) < Duration::from_millis(150));
		if on != self.midi_active {
			self.midi_active = on;
			c.status = true;
		}
		c
	}

	/// the two-second tick: the ports and the output read again
	pub fn slow_tick(&mut self) {
		self.core.midi_refresh();
		self.ports = self.core.midi_ports();
		self.audio = self.core.audio();
		let before = self.latency.recoveries;
		self.latency = self.core.latency();
		if self.latency.recoveries > before {
			self.note = Some("Audio glitched and was re-opened".into());
			self.note_at = Instant::now();
		} else if self.note.is_some() && self.note_at.elapsed() > Duration::from_secs(6) {
			self.note = None;
		}
	}

	/// an action's outcome: why it was refused, shown, or nothing
	fn refused(&mut self, r: Result<(), String>) {
		self.message = r.err();
	}

	pub fn select_engine(&mut self, key: &str) {
		let r = self.core.select_engine(key);
		self.refused(r);
		self.sound = self.core.sound();
	}

	pub fn select_preset(&mut self, i: i32) {
		let r = self.core.select_preset(i);
		self.refused(r);
		// (the fixed core of the tests has no generation to follow)
		self.sound = self.core.sound();
	}

	/// the previous (-1) or next (+1) preset, round the list
	pub fn step(&mut self, d: i32) {
		let Some(s) = &self.sound else { return };
		let n = s.presets.len() as i32;
		if n == 0 {
			return;
		}
		let at = if s.preset < 0 { 0 } else { s.preset + d };
		self.select_preset(at.rem_euclid(n));
	}

	pub fn set_param(&mut self, i: usize, v: f64) {
		self.core.set_param(i, v);
		if let Some(p) = self.sound.as_mut().and_then(|s| s.params.get_mut(i)) {
			p.value = v;
		}
	}

	pub fn set_mono(&mut self, on: bool) {
		self.core.set_mono(on);
		self.sound = self.core.sound();
	}

	pub fn set_master(&mut self, db: f64) {
		self.core.set_master_db(db);
		self.status = self.core.status();
	}

	pub fn panic(&mut self) {
		self.core.panic();
	}

	pub fn rescan(&mut self) {
		self.core.rescan();
		self.reload();
	}

	pub fn set_theme(&mut self, t: ThemeChoice) {
		self.theme = t;
		self.core.set_setting("theme", t.name());
	}

	pub fn enable_port(&mut self, name: &str, on: bool) {
		self.core.midi_enable(name, on);
		self.ports = self.core.midi_ports();
	}

	/// shared (the default) or exclusive, with its buffer (-1 keeps it)
	pub fn set_audio_mode(&mut self, mode: &str, frames: i32) {
		let r = self.core.set_audio_mode(mode, frames);
		self.refused(r);
		self.audio = self.core.audio();
		self.latency = self.core.latency();
	}

	pub fn refresh_devices(&mut self) {
		self.devices = self.core.audio_devices();
	}

	/// the output: a device's id, or "" the system's default
	pub fn set_audio_device(&mut self, id: &str) {
		let r = self.core.set_audio_device(id);
		self.refused(r);
		self.audio = self.core.audio();
		self.latency = self.core.latency();
		self.status = self.core.status();
	}

	pub fn restart_audio(&mut self) {
		let r = self.core.audio_restart();
		self.refused(r);
		self.audio = self.core.audio();
	}
}
