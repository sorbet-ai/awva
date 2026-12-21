// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What the app keeps between starts (<data folder>/settings.json): one typed record, each field's
// default its value when the file doesn't say it, or says it as something else (one field of the
// wrong type never costs the others). A file that isn't one (unreadable, not JSON) is read as the
// defaults, and written again at the next change.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use awva_host::files;

use crate::info::{AudioMode, Learned, Theme};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
	/// the last engine chosen (its catalog key) and its preset, by name ("" none)
	pub engine: String,
	pub preset: String,
	/// Section tag within the selected package. A factory preset uses its name.
	pub preset_tag: Option<String>,
	/// the master level, dB
	pub master_db: Option<f32>,
	/// MIDI ports turned off by ioquay ID. Old settings have only names,
	/// which are migrated as those ports appear.
	pub midi_off_ids: BTreeSet<String>,
	pub midi_off: BTreeSet<String>,
	/// the output chosen (an output's id; "" the system's default), and its name (for the line that
	/// says it isn't connected)
	pub output_device: String,
	pub output_device_name: String,
	/// shared or exclusive, and the exclusive buffer asked for (frames; 0 the device's smallest)
	pub audio_mode: AudioMode,
	pub exclusive_buffer: Option<i32>,
	/// what streams learned per endpoint (its id)
	pub learned: BTreeMap<String, Learned>,
	/// the UI's theme
	pub theme: Theme,
	/// the master effects' values, by name (one not there: its default)
	pub effects: BTreeMap<String, f32>,
}

impl Settings {
	/// the file's settings: each field it has that reads as that field (none, or not JSON: the
	/// defaults)
	pub fn read(path: &Path) -> Settings {
		let Some(Value::Object(file)) = files::read(path, 1 << 22).ok().and_then(|t| serde_json::from_slice(&t).ok()) else {
			return Settings::default();
		};
		let field =
			|k: &String, v: &Value| serde_json::from_value::<Settings>(Value::Object(Map::from_iter([(k.clone(), v.clone())]))).is_ok();
		let good: Map<String, Value> = file.into_iter().filter(|(k, v)| field(k, v)).collect();
		serde_json::from_value(Value::Object(good)).unwrap_or_default()
	}
	/// written whole and durably (files::write); Err: not written
	pub fn write(&self, path: &Path) -> std::io::Result<()> {
		files::write(path, &serde_json::to_vec_pretty(self)?)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn written_and_read_back_a_field_at_a_time() {
		let dir = std::env::temp_dir().join(format!("awva-settings-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("a temporary folder");
		let path = dir.join("settings.json");
		let mut s = Settings { engine: "builtin:va".into(), preset: "Cello".into(), master_db: Some(-12.0), ..Default::default() };
		s.midi_off.insert("Keyboard".into());
		s.audio_mode = AudioMode::Exclusive;
		s.learned.insert("fake-endpoint".into(), Learned::Frames(960));
		s.learned.insert("buds".into(), Learned::SharedOnly);
		s.theme = Theme::Dark;
		s.effects.insert("rvmix".into(), 0.4);
		assert!(s.write(&path).is_ok());
		assert_eq!(Settings::read(&path), s);
		let text = String::from_utf8(std::fs::read(&path).expect("the file")).expect("text");
		assert!(
			text.contains("\"audio_mode\": \"exclusive\"") && text.contains("\"frames\": 960") && text.contains("\"shared_only\""),
			"{text}"
		);
		std::fs::write(&path, b"{\"preset\": 3, \"master_db\": -20, \"theme\": \"dark\", \"learned\": [1]}").expect("written");
		assert_eq!(
			Settings::read(&path),
			Settings { master_db: Some(-20.0), theme: Theme::Dark, ..Default::default() },
			"a field of the wrong type is its default, the others as written"
		);
		std::fs::write(&path, b"{\"preset\": \"Ce").expect("written");
		assert_eq!(Settings::read(&path), Settings::default(), "a file cut short: the defaults");
		assert_eq!(Settings::read(&dir.join("none.json")), Settings::default());
		assert!(s.write(&path.join("under-a-file.json")).is_err(), "a write that fails says so");
		let names: Vec<String> =
			std::fs::read_dir(&dir).expect("the folder").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
		assert_eq!(names, ["settings.json"], "no temporary file left");
		let _ = std::fs::remove_dir_all(&dir);
	}
}
