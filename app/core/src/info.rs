// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What the core tells the UI: the catalog, the sound, the MIDI ports, the audio output, the delay,
// the status. Plain values; serde for the CLI's JSON (awva_app_cli list) and the screenshots'
// fixtures (app/awva-app/fixtures).
use awva_host::catalog::Entry;
use ioquay_sys as ioq;
use serde::{Deserialize, Serialize};

/// an engine of the catalog: a built-in or a package
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EngineInfo {
	/// "builtin:<file>" or "package:<file name without .awvapkg>"
	pub key: String,
	/// "built in", or the package's label
	pub label: String,
	/// the file or folder it came from
	pub source: String,
	pub builtin: bool,
	pub id: String,
	pub title: String,
	pub version: String,
	pub summary: String,
	/// "#rrggbb" ("" none)
	pub colour: String,
	pub ok: bool,
	/// why it was refused
	pub error: String,
	/// presets of a package that were refused (another engine's), and why
	pub refused: Vec<String>,
}

impl From<&Entry> for EngineInfo {
	fn from(e: &Entry) -> EngineInfo {
		let c = e.component.as_ref().ok();
		EngineInfo {
			key: e.key.clone(),
			label: e.label.clone(),
			source: e.source.clone(),
			builtin: e.is_builtin(),
			id: c.map_or("", |c| c.id()).into(),
			title: c.map_or_else(|| e.source.clone(), |c| c.name().to_string()),
			version: c.map_or("", |c| c.version()).into(),
			summary: c.map_or("", |c| c.summary()).into(),
			colour: c.map_or(String::new(), |c| colour(c.desc().colour)),
			ok: c.is_some(),
			error: e.component.as_ref().err().map_or(String::new(), ToString::to_string),
			refused: e.refused.iter().map(|(tag, why)| format!("{tag}: {why}")).collect(),
		}
	}
}

/// an engine's colour as "#rrggbb" ("" none: 0)
fn colour(rgb: u32) -> String {
	if rgb == 0 { String::new() } else { format!("#{:06X}", rgb & 0xff_ffff) }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PresetInfo {
	pub name: String,
	pub factory: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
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

/// the sound playing: its engine, presets, heroes (parameter indices) and parameters
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sound {
	pub engine: SoundEngine,
	pub presets: Vec<PresetInfo>,
	/// the preset chosen, -1 none
	pub preset: i32,
	pub heroes: Vec<usize>,
	pub params: Vec<ParamInfo>,
	pub mono: bool,
	/// the master effects after the engine (the board's, awva-host fx): their parameters and values
	pub effects: Vec<ParamInfo>,
	/// the effects shown first (indices in effects: the reverb's and the delay's levels)
	pub effect_heroes: Vec<usize>,
}

impl Sound {
	pub fn preset_name(&self) -> &str {
		usize::try_from(self.preset).ok().and_then(|i| self.presets.get(i)).map_or("Custom", |p| p.name.as_str())
	}
}

/// a MIDI port's state
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PortState {
	Open,
	#[default]
	Closed,
	/// another app holds it
	Busy,
	Failed,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MidiPortInfo {
	pub id: String,
	pub name: String,
	pub enabled: bool,
	pub state: PortState,
	pub message: String,
}

/// the output stream's state: off, running on a device, running on the null sink (no device), or
/// failed (the sound runs on without a device)
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamState {
	#[default]
	Off,
	Running,
	Null,
	Failed,
}

impl StreamState {
	pub fn name(self) -> &'static str {
		match self {
			StreamState::Off => "off",
			StreamState::Running => "running",
			StreamState::Null => "null",
			StreamState::Failed => "failed",
		}
	}
}

/// how the output plays: through the system's mixer (shared), or the device to this app alone
/// (exclusive: Windows)
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AudioMode {
	#[default]
	Shared,
	Exclusive,
}

impl AudioMode {
	pub fn name(self) -> &'static str {
		match self {
			AudioMode::Shared => "shared",
			AudioMode::Exclusive => "exclusive",
		}
	}
}

/// an output endpoint's bus: ioquay's number for it (IOQ_BUS_*), written as ioquay's key for it
/// ("usb", "bluetooth", "builtin", ...: ioq_bus_name), shown as its text (ioq_bus_label)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bus(i32);

impl Bus {
	pub const UNKNOWN: Bus = Bus(ioq::IOQ_BUS_UNKNOWN);
	pub const USB: Bus = Bus(ioq::IOQ_BUS_USB);
	pub const BLUETOOTH: Bus = Bus(ioq::IOQ_BUS_BLUETOOTH);
	pub const BUILTIN: Bus = Bus(ioq::IOQ_BUS_BUILTIN);

	/// ioquay's number (one that names no bus: unknown)
	pub fn of(b: i32) -> Bus {
		if bus_text(ioq::ioq_bus_name, b).is_some() { Bus(b) } else { Bus::UNKNOWN }
	}
	pub fn ioquay(self) -> i32 {
		self.0
	}
	/// the key ("unknown", "usb", "bluetooth", ...)
	pub fn name(self) -> &'static str {
		bus_text(ioq::ioq_bus_name, self.0).unwrap_or("unknown")
	}
	/// the text to show ("USB", "Bluetooth", "built-in", ...)
	pub fn label(self) -> &'static str {
		bus_text(ioq::ioq_bus_label, self.0).unwrap_or("unknown")
	}
	/// the bus of a key
	pub fn from_name(name: &str) -> Option<Bus> {
		(0..).map_while(|b| bus_text(ioq::ioq_bus_name, b).map(|n| (b, n))).find(|&(_, n)| n == name).map(|(b, _)| Bus(b))
	}
}

/// one of ioquay's texts of a bus (its static strings), None for no such bus
fn bus_text(f: unsafe extern "C" fn(i32) -> *const std::ffi::c_char, bus: i32) -> Option<&'static str> {
	// SAFETY: ioquay returns one of its static NUL-terminated strings, or NULL
	let p = unsafe { f(bus) };
	if p.is_null() { None } else { unsafe { std::ffi::CStr::from_ptr(p) }.to_str().ok() }
}

impl Serialize for Bus {
	fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
		s.serialize_str(self.name())
	}
}

impl<'de> Deserialize<'de> for Bus {
	fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
		let name = String::deserialize(d)?;
		Bus::from_name(&name).ok_or_else(|| serde::de::Error::custom(format!("no bus \"{name}\"")))
	}
}

/// the UI's look: the system's, or light or dark
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
	#[default]
	System,
	Light,
	Dark,
}

/// what streams learned about an endpoint: the exclusive buffer it sustains, or that it plays
/// shared only (a Bluetooth endpoint, ioquay's policy)
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Learned {
	#[default]
	Nothing,
	Frames(u32),
	SharedOnly,
}

/// the audio output
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AudioInfo {
	pub backend: String,
	pub device: String,
	pub state: StreamState,
	pub message: String,
	pub rate: i64,
	pub buffer: i64,
	/// what plays (the null sink: its state says so), and what was asked for
	pub mode: AudioMode,
	pub wanted: AudioMode,
	/// the exclusive buffer asked for (0 the device's smallest)
	pub frames: i64,
	pub exclusive_available: bool,
	/// exclusive: the Windows volume the app applies (linear); -1 none
	pub volume: f64,
	/// the endpoint's bus
	pub bus: Bus,
	/// what the stream learned about its endpoint
	pub learned: Learned,
	/// the output asked for ("" the system's default); missing: it isn't there (the default plays);
	/// notice: the line that says so
	pub chosen: String,
	pub missing: bool,
	pub notice: String,
}

impl Default for AudioInfo {
	fn default() -> Self {
		Self {
			backend: String::new(),
			device: String::new(),
			state: StreamState::Off,
			message: String::new(),
			rate: 0,
			buffer: 0,
			mode: AudioMode::Shared,
			wanted: AudioMode::Shared,
			frames: 128,
			exclusive_available: false,
			volume: -1.0,
			bus: Bus::UNKNOWN,
			learned: Learned::Nothing,
			chosen: String::new(),
			missing: false,
			notice: String::new(),
		}
	}
}

/// an output endpoint, read without opening one
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OutputDeviceInfo {
	pub id: String,
	pub name: String,
	pub bus: Bus,
	#[serde(rename = "default")]
	pub is_default: bool,
}

/// the delay from a key to the output, part by part (each figure measured or as the driver reports
/// it); the MIDI figures over the messages since the last call
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LatencyInfo {
	pub mode: AudioMode,
	pub rate: i64,
	pub period_frames: i64,
	pub period_ms: f64,
	pub buffer_frames: i64,
	pub buffer_ms: f64,
	pub queued_frames: i64,
	pub queued_ms: f64,
	pub stream_ms: f64,
	pub block_frames: i64,
	pub block_ms: f64,
	pub step_ms: f64,
	pub midi_count: i64,
	pub midi_min_ms: f64,
	pub midi_mean_ms: f64,
	pub midi_max_ms: f64,
	pub total_ms: f64,
	pub volume: f64,
	/// glitches the audio thread saw (late wake-ups, slow renders, stalls) and the streams it opened
	/// again by itself
	pub glitches: i64,
	pub recoveries: i64,
}

impl Default for LatencyInfo {
	fn default() -> Self {
		Self {
			mode: AudioMode::Shared,
			rate: 0,
			period_frames: 0,
			period_ms: 0.0,
			buffer_frames: 0,
			buffer_ms: 0.0,
			queued_frames: 0,
			queued_ms: 0.0,
			stream_ms: -1.0,
			block_frames: 32,
			block_ms: 0.0,
			step_ms: 0.0,
			midi_count: 0,
			midi_min_ms: 0.0,
			midi_mean_ms: 0.0,
			midi_max_ms: 0.0,
			total_ms: 0.0,
			volume: -1.0,
			glitches: 0,
			recoveries: 0,
		}
	}
}

/// the figures any thread may read
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
	/// the output's peaks since the last call, 0 .. 1 (post safety)
	pub peak_l: f32,
	pub peak_r: f32,
	/// the limiter's largest gain reduction since the last call, dB (>= 0)
	pub reduction_db: f32,
	/// the master level now
	pub master_db: f32,
	/// render time / buffer time, the last second's peak, 0 .. 1+
	pub cpu: f32,
	/// the engine's active voices
	pub voices: i32,
	pub audio_state: StreamState,
	pub sample_rate: i32,
	pub buffer_frames: i32,
	/// MIDI messages received, ever
	pub midi_events: u32,
	/// changes when the sound's values changed (a preset, a load): read them again
	pub generation: u32,
	/// buffers the audio thread was late for
	pub xruns: u32,
	/// blocks muted for a broken engine output (non-finite, or past the awva contract's bound): the
	/// engine was reset
	pub faults: u32,
	/// 1: the package's engine broke the bound and is stopped (choose another)
	pub engine_stopped: i32,
	/// changes when the engines were scanned again (a package came or went): read the catalog again
	pub catalog: u32,
	/// the settings couldn't be written (tried again at the next refresh)
	pub settings_unsaved: bool,
}
