// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What the app keeps between starts (<app data>/awva/settings.json): one typed record, each field's
// default its value when the file doesn't say it. A file that isn't one (unreadable, or another
// format) is read as the defaults, and written again at the next change.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::info::{AudioMode, Learned, Theme};
use crate::platform::{read_file, write_file};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
	/// the last engine chosen (its catalog key) and its preset, by name ("" none)
	pub engine: String,
	pub preset: String,
	/// the master level, dB
	pub master_db: Option<f32>,
	/// the MIDI ports turned off, by name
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
	/// the file's settings (none, or not one: the defaults)
	pub fn read(path: &Path) -> Settings {
		read_file(path, 1 << 22).and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
	}
	pub fn write(&self, path: &Path) {
		write_file(path, &serde_json::to_vec_pretty(self).unwrap_or_default());
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn written_and_read_back_and_a_file_that_isnt_one_is_the_defaults() {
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
		s.write(&path);
		assert_eq!(Settings::read(&path), s);
		let text = String::from_utf8(std::fs::read(&path).expect("the file")).expect("text");
		assert!(
			text.contains("\"audio_mode\": \"exclusive\"") && text.contains("\"frames\": 960") && text.contains("\"shared_only\""),
			"{text}"
		);
		std::fs::write(&path, b"{\"preset\": 3}").expect("written");
		assert_eq!(Settings::read(&path), Settings::default(), "a value of the wrong type: not this format");
		assert_eq!(Settings::read(&dir.join("none.json")), Settings::default());
		let _ = std::fs::remove_dir_all(&dir);
	}
}
