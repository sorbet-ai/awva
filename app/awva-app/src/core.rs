// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core (app/core: the crate awva-core), as the screen sees it. The UI holds no logic: it shows
// what the core gives and calls the core when the user acts. [`Backend`] is the interface; the real
// core is awva_core::Core, called directly; the tests also give the screen a fixed one (fake.rs).
pub use awva_core::{
	AudioInfo, AudioMode, Bus, Core, EngineInfo, LatencyInfo, MidiPortInfo, Options, OutputDeviceInfo, ParamInfo, PortState, PresetInfo,
	Sound, SoundEngine, Status, StreamState, Theme,
};

/// The core, as the screen sees it (a refusal as the text the screen shows).
pub trait Backend {
	fn catalog(&mut self) -> Vec<EngineInfo>;
	fn engines_dir(&mut self) -> String;
	/// the packages folder scanned again (off the UI thread: the status's catalog changes when done)
	fn rescan(&mut self);
	/// Err: why it was refused (each action that can be)
	fn select_engine(&mut self, key: &str) -> Result<(), String>;
	fn sound(&mut self) -> Option<Sound>;
	fn select_preset(&mut self, index: i32) -> Result<(), String>;
	fn set_param(&mut self, index: usize, value: f64) -> Result<(), String>;
	/// a master effect's value (its index in Sound::effects), kept in the settings
	fn set_fx(&mut self, index: usize, value: f64) -> Result<(), String>;
	fn set_mono(&mut self, on: bool) -> Result<(), String>;
	fn panic(&mut self) -> Result<(), String>;
	fn set_master_db(&mut self, db: f64) -> Result<(), String>;
	fn status(&mut self) -> Status;
	fn midi_ports(&mut self) -> Vec<MidiPortInfo>;
	fn midi_refresh(&mut self);
	fn midi_enable(&mut self, name: &str, on: bool);
	fn audio(&mut self) -> AudioInfo;
	fn audio_restart(&mut self) -> Result<(), String>;
	/// frames: the exclusive buffer asked for (None keeps it)
	fn set_audio_mode(&mut self, mode: AudioMode, frames: Option<i32>) -> Result<(), String>;
	fn audio_devices(&mut self) -> Vec<OutputDeviceInfo>;
	fn set_audio_device(&mut self, id: &str) -> Result<(), String>;
	fn latency(&mut self) -> LatencyInfo;
	fn theme(&mut self) -> Theme;
	fn set_theme(&mut self, t: Theme);
	fn stop(&mut self);
}

impl Backend for Core {
	fn catalog(&mut self) -> Vec<EngineInfo> {
		Core::catalog(self)
	}
	fn engines_dir(&mut self) -> String {
		Core::engines_dir(self).to_string_lossy().into_owned()
	}
	fn rescan(&mut self) {
		Core::rescan(self)
	}
	fn select_engine(&mut self, key: &str) -> Result<(), String> {
		Core::select_engine(self, key).map_err(|e| e.to_string())
	}
	fn sound(&mut self) -> Option<Sound> {
		Core::sound(self)
	}
	fn select_preset(&mut self, index: i32) -> Result<(), String> {
		Core::select_preset(self, index).map_err(|e| e.to_string())
	}
	fn set_param(&mut self, index: usize, value: f64) -> Result<(), String> {
		Core::set_param(self, index, value as f32).map_err(|e| e.to_string())
	}
	fn set_fx(&mut self, index: usize, value: f64) -> Result<(), String> {
		Core::set_fx(self, index, value as f32).map_err(|e| e.to_string())
	}
	fn set_mono(&mut self, on: bool) -> Result<(), String> {
		Core::set_mono(self, on).map_err(|e| e.to_string())
	}
	fn panic(&mut self) -> Result<(), String> {
		Core::panic(self).map_err(|e| e.to_string())
	}
	fn set_master_db(&mut self, db: f64) -> Result<(), String> {
		Core::set_master_db(self, db as f32).map_err(|e| e.to_string())
	}
	fn status(&mut self) -> Status {
		Core::status(self)
	}
	fn midi_ports(&mut self) -> Vec<MidiPortInfo> {
		Core::midi_ports(self)
	}
	fn midi_refresh(&mut self) {
		Core::midi_refresh(self)
	}
	fn midi_enable(&mut self, name: &str, on: bool) {
		Core::midi_enable(self, name, on)
	}
	fn audio(&mut self) -> AudioInfo {
		Core::audio(self)
	}
	fn audio_restart(&mut self) -> Result<(), String> {
		Core::restart_audio(self, false).map_err(|e| e.to_string())
	}
	fn set_audio_mode(&mut self, mode: AudioMode, frames: Option<i32>) -> Result<(), String> {
		Core::set_audio_mode(self, mode, frames).map_err(|e| e.to_string())
	}
	fn audio_devices(&mut self) -> Vec<OutputDeviceInfo> {
		Core::audio_devices(self)
	}
	fn set_audio_device(&mut self, id: &str) -> Result<(), String> {
		Core::set_audio_device(self, id).map_err(|e| e.to_string())
	}
	fn latency(&mut self) -> LatencyInfo {
		Core::latency(self)
	}
	fn theme(&mut self) -> Theme {
		Core::theme(self)
	}
	fn set_theme(&mut self, t: Theme) {
		Core::set_theme(self, t)
	}
	/// the core stopped: its threads joined, the probe file finished
	fn stop(&mut self) {
		Core::stop(self)
	}
}
