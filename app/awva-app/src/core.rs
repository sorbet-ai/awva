// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core (app/core, awva_app.h) through its C ABI. The UI holds no logic: it shows what these
// return and calls these when the user acts. [`Backend`] is the interface; [`FfiCore`] is the real
// core, loaded from its shared library; the tests also give the screen a fixed one (fake.rs).
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct EngineInfo {
	pub key: String,
	pub label: String,
	pub source: String,
	pub builtin: bool,
	pub id: String,
	pub title: String,
	pub version: String,
	pub ok: bool,
	pub error: String,
	/// presets of a package that were refused (another engine's)
	pub refused: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ParamInfo {
	pub name: String,
	pub group: String,
	pub min: f64,
	pub max: f64,
	/// 0 continuous, 1 steps, 2 toggle
	pub kind: i32,
	pub def: f64,
	pub value: f64,
	/// for people (the engine's ParamDesc): a label, what it does, its icon ("concept+modifier");
	/// empty from an engine built without its text
	pub label: String,
	pub hover: String,
	pub icon: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PresetInfo {
	pub name: String,
	pub factory: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SoundEngine {
	pub key: String,
	pub label: String,
	pub id: String,
	pub title: String,
	pub version: String,
	pub summary: String,
	pub builtin: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Sound {
	pub engine: SoundEngine,
	pub presets: Vec<PresetInfo>,
	pub preset: i32,
	pub heroes: Vec<usize>,
	pub params: Vec<ParamInfo>,
	pub mono: bool,
}

impl Sound {
	pub fn preset_name(&self) -> &str {
		usize::try_from(self.preset).ok().and_then(|i| self.presets.get(i)).map_or("Custom", |p| p.name.as_str())
	}
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct MidiPortInfo {
	pub name: String,
	pub enabled: bool,
	/// "open", "closed", "busy", "failed"
	pub state: String,
	pub message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AudioInfo {
	pub backend: String,
	pub device: String,
	/// "off", "running", "null", "failed"
	pub state: String,
	pub message: String,
	pub rate: i64,
	pub buffer: i64,
	/// what plays ("shared", "exclusive", "null") and what was asked for
	pub mode: String,
	pub wanted: String,
	pub frames: i64,
	pub exclusive_available: bool,
	/// exclusive: the Windows volume the app applies (linear); -1 none
	pub volume: f64,
	/// the endpoint's bus ("bluetooth", "usb", "other")
	pub bus: String,
	/// the output asked for ("" the system's default); notice: the line that says it isn't there
	pub chosen: String,
	pub notice: String,
}

impl Default for AudioInfo {
	fn default() -> Self {
		Self {
			backend: String::new(),
			device: String::new(),
			state: "off".into(),
			message: String::new(),
			rate: 0,
			buffer: 0,
			mode: "shared".into(),
			wanted: "shared".into(),
			frames: 128,
			exclusive_available: false,
			volume: -1.0,
			bus: "other".into(),
			chosen: String::new(),
			notice: String::new(),
		}
	}
}

/// an output endpoint (awva_audio_devices)
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OutputDeviceInfo {
	pub id: String,
	pub name: String,
	/// "bluetooth", "usb", "other"
	pub bus: String,
	#[serde(rename = "default")]
	pub is_default: bool,
}

/// the delay from a key to the output, part by part (awva_latency)
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct LatencyInfo {
	pub buffer_frames: i64,
	pub buffer_ms: f64,
	pub stream_ms: f64,
	pub block_frames: i64,
	pub block_ms: f64,
	pub step_ms: f64,
	pub midi_count: i64,
	pub midi_min_ms: f64,
	pub midi_mean_ms: f64,
	pub midi_max_ms: f64,
	pub total_ms: f64,
	/// glitches the audio thread saw (late wake-ups, slow renders, stalls) and the streams it opened
	/// again by itself
	pub glitches: i64,
	pub recoveries: i64,
}

impl Default for LatencyInfo {
	fn default() -> Self {
		Self {
			buffer_frames: 0,
			buffer_ms: 0.0,
			stream_ms: -1.0,
			block_frames: 32,
			block_ms: 0.0,
			step_ms: 0.0,
			midi_count: 0,
			midi_min_ms: 0.0,
			midi_mean_ms: 0.0,
			midi_max_ms: 0.0,
			total_ms: 0.0,
			glitches: 0,
			recoveries: 0,
		}
	}
}

/// awva_status, as the C ABI has it
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
	/// the output's peaks since the last call, 0 .. 1 (post safety)
	pub peak_l: f32,
	pub peak_r: f32,
	/// the limiter's largest gain reduction since the last call, dB (>= 0)
	pub reduction_db: f32,
	pub master_db: f32,
	/// render time / buffer time, the last second's peak
	pub cpu: f32,
	pub voices: i32,
	pub audio_state: i32,
	pub sample_rate: i32,
	pub buffer_frames: i32,
	/// MIDI messages received, ever
	pub midi_events: u32,
	/// changes when the sound's values changed (a preset, a load)
	pub generation: u32,
	pub xruns: u32,
	pub faults: u32,
	/// 1: the package's engine broke the bound and is stopped
	pub engine_stopped: i32,
	/// changes when the engines were scanned again (a package came or went)
	pub catalog: u32,
}

/// The core, as the screen sees it.
pub trait Backend {
	fn catalog(&mut self) -> Vec<EngineInfo>;
	fn engines_dir(&mut self) -> String;
	fn rescan(&mut self) -> i32;
	fn select_engine(&mut self, key: &str) -> bool;
	fn sound(&mut self) -> Option<Sound>;
	fn select_preset(&mut self, index: i32) -> bool;
	fn set_param(&mut self, index: usize, value: f64);
	fn set_mono(&mut self, on: bool);
	fn panic(&mut self);
	fn set_master_db(&mut self, db: f64);
	fn status(&mut self) -> Status;
	fn midi_ports(&mut self) -> Vec<MidiPortInfo>;
	fn midi_refresh(&mut self);
	fn midi_enable(&mut self, name: &str, on: bool);
	fn audio(&mut self) -> AudioInfo;
	fn audio_restart(&mut self) -> bool;
	fn set_audio_mode(&mut self, mode: &str, frames: i32) -> bool;
	fn audio_devices(&mut self) -> Vec<OutputDeviceInfo>;
	fn set_audio_device(&mut self, id: &str) -> bool;
	fn latency(&mut self) -> LatencyInfo;
	fn setting(&mut self, key: &str) -> String;
	fn set_setting(&mut self, key: &str, value: &str);
	fn last_error(&mut self) -> String;
	fn stop(&mut self);
}

// --- the real core ---------------------------------------------------------------------------------

type Str = unsafe extern "C" fn() -> *const c_char;

/// The core's functions, from its shared library (kept loaded as long as this lives).
pub struct FfiCore {
	_lib: libloading::Library,
	catalog: Str,
	engines_dir: Str,
	sound: Str,
	midi_ports: Str,
	audio: Str,
	last_error: Str,
	latency: Str,
	audio_devices: Str,
	rescan: unsafe extern "C" fn() -> i32,
	select_engine: unsafe extern "C" fn(*const c_char) -> i32,
	select_preset: unsafe extern "C" fn(i32) -> i32,
	set_param: unsafe extern "C" fn(i32, f32) -> i32,
	set_mono: unsafe extern "C" fn(i32),
	panic: unsafe extern "C" fn(),
	set_master: unsafe extern "C" fn(f32),
	status: unsafe extern "C" fn(*mut Status),
	midi_refresh: unsafe extern "C" fn(),
	midi_enable: unsafe extern "C" fn(*const c_char, i32),
	audio_restart: unsafe extern "C" fn() -> i32,
	set_audio_mode: unsafe extern "C" fn(*const c_char, i32) -> i32,
	set_audio_device: unsafe extern "C" fn(*const c_char) -> i32,
	setting: unsafe extern "C" fn(*const c_char) -> *const c_char,
	set_setting: unsafe extern "C" fn(*const c_char, *const c_char),
	ump: unsafe extern "C" fn(*const u32, i32),
	stop_fn: unsafe extern "C" fn(),
	stopped: bool,
}

/// the C ABI this UI is written against (awva_app.h's AWVA_APP_ABI)
pub const ABI: i32 = 1;

fn cstr(s: &str) -> CString {
	CString::new(s.replace('\0', "")).expect("no NUL")
}

impl FfiCore {
	/// the core library beside the app (Windows, Linux: the executable's folder; macOS: the bundle's
	/// Frameworks)
	pub fn default_path() -> PathBuf {
		let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
		if cfg!(windows) {
			exe.join("awva_app_core.dll")
		} else if cfg!(target_os = "macos") {
			exe.join("../Frameworks/libawva_app_core.dylib")
		} else {
			exe.join("libawva_app_core.so")
		}
	}

	/// loads and starts the core; options as awva_start() takes them (a JSON object)
	pub fn start(path: &Path, options: &serde_json::Value) -> Result<Self, String> {
		// SAFETY: the core is our own library, its functions as awva_app.h declares them
		unsafe {
			let lib = libloading::Library::new(path).map_err(|e| format!("{}: {e}", path.display()))?;
			macro_rules! f {
				($name:literal) => {
					*lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
				};
			}
			let abi: unsafe extern "C" fn() -> i32 = f!("awva_abi");
			if abi() != ABI {
				return Err(format!("{}: the core's ABI is {}, this app's {ABI}", path.display(), abi()));
			}
			let start: unsafe extern "C" fn(*const c_char) -> i32 = f!("awva_start");
			let core = Self {
				catalog: f!("awva_catalog"),
				engines_dir: f!("awva_engines_dir"),
				sound: f!("awva_sound"),
				midi_ports: f!("awva_midi_ports"),
				audio: f!("awva_audio"),
				last_error: f!("awva_last_error"),
				latency: f!("awva_latency"),
				audio_devices: f!("awva_audio_devices"),
				rescan: f!("awva_rescan"),
				select_engine: f!("awva_select_engine"),
				select_preset: f!("awva_select_preset"),
				set_param: f!("awva_set_param"),
				set_mono: f!("awva_set_mono"),
				panic: f!("awva_panic"),
				set_master: f!("awva_set_master_db"),
				status: f!("awva_status_get"),
				midi_refresh: f!("awva_midi_refresh"),
				midi_enable: f!("awva_midi_enable"),
				audio_restart: f!("awva_audio_restart"),
				set_audio_mode: f!("awva_set_audio_mode"),
				set_audio_device: f!("awva_set_audio_device"),
				setting: f!("awva_setting"),
				set_setting: f!("awva_set_setting"),
				ump: f!("awva_ump"),
				stop_fn: f!("awva_stop"),
				stopped: false,
				_lib: lib,
			};
			let o = cstr(&options.to_string());
			let r = start(o.as_ptr());
			if r != 0 {
				return Err(format!("the core did not start ({r})"));
			}
			Ok(core)
		}
	}

	fn text(&self, f: Str) -> String {
		// SAFETY: the core returns a NUL-terminated UTF-8 string, valid until the next call
		unsafe {
			let p = f();
			if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
		}
	}

	fn json<T: serde::de::DeserializeOwned + Default>(&self, f: Str) -> T {
		serde_json::from_str(&self.text(f)).unwrap_or_default()
	}

	/// the sound as the core gives it (the fixtures)
	pub fn sound_json(&mut self) -> String {
		self.text(self.sound)
	}

	/// the catalog as the core gives it (the fixtures)
	pub fn catalog_json(&mut self) -> String {
		self.text(self.catalog)
	}

	/// UMP words into the sound, as from a port (tests)
	pub fn ump(&mut self, words: &[u32]) {
		// SAFETY: a valid slice
		unsafe { (self.ump)(words.as_ptr(), words.len() as i32) }
	}
}

impl Backend for FfiCore {
	fn catalog(&mut self) -> Vec<EngineInfo> {
		self.json(self.catalog)
	}
	fn engines_dir(&mut self) -> String {
		self.text(self.engines_dir)
	}
	fn rescan(&mut self) -> i32 {
		unsafe { (self.rescan)() }
	}
	fn select_engine(&mut self, key: &str) -> bool {
		let k = cstr(key);
		unsafe { (self.select_engine)(k.as_ptr()) == 0 }
	}
	fn sound(&mut self) -> Option<Sound> {
		let text = self.text(self.sound);
		match serde_json::from_str::<serde_json::Value>(&text) {
			Ok(serde_json::Value::Object(m)) if !m.is_empty() => serde_json::from_value(serde_json::Value::Object(m)).ok(),
			_ => None,
		}
	}
	fn select_preset(&mut self, index: i32) -> bool {
		unsafe { (self.select_preset)(index) == 0 }
	}
	fn set_param(&mut self, index: usize, value: f64) {
		unsafe { (self.set_param)(index as i32, value as f32) };
	}
	fn set_mono(&mut self, on: bool) {
		unsafe { (self.set_mono)(on as i32) }
	}
	fn panic(&mut self) {
		unsafe { (self.panic)() }
	}
	fn set_master_db(&mut self, db: f64) {
		unsafe { (self.set_master)(db as f32) }
	}
	fn status(&mut self) -> Status {
		let mut s = Status::default();
		unsafe { (self.status)(&mut s) };
		s
	}
	fn midi_ports(&mut self) -> Vec<MidiPortInfo> {
		self.json(self.midi_ports)
	}
	fn midi_refresh(&mut self) {
		unsafe { (self.midi_refresh)() }
	}
	fn midi_enable(&mut self, name: &str, on: bool) {
		let n = cstr(name);
		unsafe { (self.midi_enable)(n.as_ptr(), on as i32) }
	}
	fn audio(&mut self) -> AudioInfo {
		self.json(self.audio)
	}
	fn audio_restart(&mut self) -> bool {
		unsafe { (self.audio_restart)() == 0 }
	}
	fn set_audio_mode(&mut self, mode: &str, frames: i32) -> bool {
		let m = cstr(mode);
		unsafe { (self.set_audio_mode)(m.as_ptr(), frames) == 0 }
	}
	fn audio_devices(&mut self) -> Vec<OutputDeviceInfo> {
		self.json(self.audio_devices)
	}
	fn set_audio_device(&mut self, id: &str) -> bool {
		let i = cstr(id);
		unsafe { (self.set_audio_device)(i.as_ptr()) == 0 }
	}
	fn latency(&mut self) -> LatencyInfo {
		self.json(self.latency)
	}
	fn setting(&mut self, key: &str) -> String {
		let k = cstr(key);
		// SAFETY: as text()
		unsafe {
			let p = (self.setting)(k.as_ptr());
			if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
		}
	}
	fn set_setting(&mut self, key: &str, value: &str) {
		let (k, v) = (cstr(key), cstr(value));
		unsafe { (self.set_setting)(k.as_ptr(), v.as_ptr()) }
	}
	fn last_error(&mut self) -> String {
		self.text(self.last_error)
	}
	/// the core stopped: its threads joined, the probe file finished
	fn stop(&mut self) {
		if !self.stopped {
			self.stopped = true;
			unsafe { (self.stop_fn)() }
		}
	}
}

impl Drop for FfiCore {
	fn drop(&mut self) {
		self.stop();
	}
}
