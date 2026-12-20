// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A fixed core for the screen's tests and screenshots: the catalog and sounds the real core gave
// (fixtures/, written by tests/core.rs's write_fixtures), a package or two, two MIDI ports, an
// output. The state is shared, so a test can change it under the screen (a port unplugged) and read
// what the screen asked of it (calls).
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::core::*;

pub struct FakeState {
	pub catalog: Vec<EngineInfo>,
	pub sound: Sound,
	pub settings: HashMap<String, String>,
	/// what the screen asked, in order ("master -17", "param 3 0.250", ...)
	pub calls: Vec<String>,
	pub status: Status,
	pub ports: Vec<MidiPortInfo>,
	pub outputs: Vec<OutputDeviceInfo>,
	/// the output asked for ("" the system's default); notice: the chosen one is missing
	pub chosen: String,
	pub notice: String,
	pub device: String,
	pub bus: String,
	pub audio_message: String,
	/// what plays when it isn't what was asked for
	pub plays: Option<String>,
	pub buffer: i64,
	pub mode: String,
}

#[derive(Clone)]
pub struct FakeBackend(pub Rc<RefCell<FakeState>>);

const CATALOG: &str = include_str!("../fixtures/catalog.json");
const SOUND_BOWED: &str = include_str!("../fixtures/sound_bowed.json");
const SOUND_VA: &str = include_str!("../fixtures/sound_va.json");

fn port(name: &str, enabled: bool, state: &str, message: &str) -> MidiPortInfo {
	MidiPortInfo { name: name.into(), enabled, state: state.into(), message: message.into() }
}

fn output(id: &str, name: &str, bus: &str, is_default: bool) -> OutputDeviceInfo {
	OutputDeviceInfo { id: id.into(), name: name.into(), bus: bus.into(), is_default }
}

impl FakeBackend {
	/// engine: "bowed" or "va" (the fixtures' sounds); packages: a good one and a refused one
	pub fn new(engine: &str, packages: bool) -> Self {
		let mut catalog: Vec<EngineInfo> = serde_json::from_str(CATALOG).expect("the catalog fixture");
		if packages {
			catalog.push(EngineInfo {
				key: "package:brass-v3".into(),
				label: "brass v3".into(),
				source: "brass-v3".into(),
				builtin: false,
				id: "brass".into(),
				title: "Brass".into(),
				version: "da3ad97".into(),
				ok: true,
				..Default::default()
			});
			catalog.push(EngineInfo {
				key: "package:sax-old".into(),
				label: "sax v2".into(),
				source: "sax-old".into(),
				builtin: false,
				title: "sax-old".into(),
				ok: false,
				error: "built for a different awva (1726a05; this app needs da3ad97)".into(),
				..Default::default()
			});
		}
		let sound = serde_json::from_str(if engine == "va" { SOUND_VA } else { SOUND_BOWED }).expect("the sound fixture");
		Self(Rc::new(RefCell::new(FakeState {
			catalog,
			sound,
			settings: HashMap::new(),
			calls: Vec::new(),
			status: Status {
				master_db: -18.0,
				peak_l: 0.31,
				peak_r: 0.27,
				cpu: 0.04,
				voices: 3,
				audio_state: 1,
				sample_rate: 48000,
				buffer_frames: 144,
				..Default::default()
			},
			ports: vec![port("MPE controller", true, "open", ""), port("Keyboard", false, "closed", "")],
			outputs: vec![
				output("spk", "Speakers", "other", true),
				output("dac", "USB DAC", "usb", false),
				output("buds", "Buds", "bluetooth", false),
			],
			chosen: String::new(),
			notice: String::new(),
			device: "Speakers".into(),
			bus: "other".into(),
			audio_message: String::new(),
			plays: None,
			buffer: 144,
			mode: "shared".into(),
		})))
	}

	pub fn calls(&self) -> Vec<String> {
		self.0.borrow().calls.clone()
	}
}

impl Backend for FakeBackend {
	fn catalog(&mut self) -> Vec<EngineInfo> {
		self.0.borrow().catalog.clone()
	}
	fn engines_dir(&mut self) -> String {
		r"C:\Users\you\AppData\Roaming\awva\engines".into()
	}
	fn rescan(&mut self) -> i32 {
		let mut s = self.0.borrow_mut();
		s.calls.push("rescan".into());
		s.catalog.len() as i32
	}
	fn select_engine(&mut self, key: &str) -> Result<(), String> {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("engine {key}"));
		match s.catalog.iter().find(|e| e.key == key) {
			Some(e) if e.ok => Ok(()),
			Some(e) => Err(e.error.clone()),
			None => Err(format!("no such engine: {key}")),
		}
	}
	fn sound(&mut self) -> Option<Sound> {
		Some(self.0.borrow().sound.clone())
	}
	fn select_preset(&mut self, index: i32) -> Result<(), String> {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("preset {index}"));
		s.sound.preset = index;
		Ok(())
	}
	fn set_param(&mut self, index: usize, value: f64) {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("param {index} {value:.3}"));
		if let Some(p) = s.sound.params.get_mut(index) {
			p.value = value;
		}
	}
	fn set_mono(&mut self, on: bool) {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("mono {on}"));
		s.sound.mono = on;
	}
	fn panic(&mut self) {
		self.0.borrow_mut().calls.push("panic".into());
	}
	fn set_master_db(&mut self, db: f64) {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("master {db:.0}"));
		s.status.master_db = db as f32;
	}
	fn status(&mut self) -> Status {
		self.0.borrow().status
	}
	fn midi_ports(&mut self) -> Vec<MidiPortInfo> {
		self.0.borrow().ports.clone()
	}
	fn midi_refresh(&mut self) {}
	fn midi_enable(&mut self, name: &str, on: bool) {
		self.0.borrow_mut().calls.push(format!("midi {name} {on}"));
	}
	fn audio(&mut self) -> AudioInfo {
		let s = self.0.borrow();
		let plays = s.plays.clone().unwrap_or_else(|| s.mode.clone());
		AudioInfo {
			backend: "WASAPI".into(),
			device: s.device.clone(),
			state: "running".into(),
			message: s.audio_message.clone(),
			rate: 48000,
			buffer: s.buffer,
			volume: if plays == "exclusive" { 0.3 } else { -1.0 },
			mode: plays,
			wanted: s.mode.clone(),
			frames: 256,
			exclusive_available: true,
			bus: s.bus.clone(),
			chosen: s.chosen.clone(),
			notice: s.notice.clone(),
			..Default::default()
		}
	}
	fn audio_restart(&mut self) -> Result<(), String> {
		Ok(())
	}
	fn set_audio_mode(&mut self, mode: &str, frames: i32) -> Result<(), String> {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("audio {mode} {frames}"));
		s.mode = mode.into();
		Ok(())
	}
	fn audio_devices(&mut self) -> Vec<OutputDeviceInfo> {
		self.0.borrow().outputs.clone()
	}
	fn set_audio_device(&mut self, id: &str) -> Result<(), String> {
		let mut s = self.0.borrow_mut();
		s.calls.push(format!("output {id}"));
		s.chosen = id.into();
		s.device = s.outputs.iter().find(|d| d.id == id).unwrap_or(&s.outputs[0]).name.clone();
		Ok(())
	}
	fn latency(&mut self) -> LatencyInfo {
		LatencyInfo {
			buffer_frames: 144,
			buffer_ms: 3.0,
			stream_ms: 4.2,
			block_frames: 32,
			block_ms: 0.67,
			step_ms: 2.0,
			midi_count: 412,
			midi_min_ms: 2.1,
			midi_mean_ms: 3.0,
			midi_max_ms: 3.9,
			total_ms: 10.2,
			glitches: 0,
			recoveries: 0,
			..Default::default()
		}
	}
	fn setting(&mut self, key: &str) -> String {
		self.0.borrow().settings.get(key).cloned().unwrap_or_default()
	}
	fn set_setting(&mut self, key: &str, value: &str) {
		self.0.borrow_mut().settings.insert(key.into(), value.into());
	}
	fn stop(&mut self) {}
}
