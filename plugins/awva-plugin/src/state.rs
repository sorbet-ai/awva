// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Presets and state: a preset or a state loaded (now while inactive, else by the audio thread
//! before its next block), the state as the component's awva-preset/1 with the plugin's own key;
//! the state and preset-load extensions, and the preset-discovery factory that lists the factory
//! presets.
use serde_json::{Value, json};
use std::ffi::{CStr, CString};
use std::io::{Read, Write};

use clack_extensions::preset_discovery::HostPresetLoad;
use clack_extensions::preset_discovery::prelude::*;
use clack_extensions::state::PluginStateImpl;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};

use awva_host::{Component, cstr, fx, text};

use crate::plugin::{Load, MainThread, VENDOR};

/// the most a state or a preset file may be (anything bigger isn't ours)
const MAX_TEXT: usize = 1 << 20;
/// the plugin's own key in its state, beside the sound's (a preset reader skips it)
const PLUGIN_KEY: &str = "awva-plugin";

impl MainThread<'_> {
	/// a preset file read in the scratch instance (so the one playing isn't touched): every
	/// parameter's value (output: keep_output), and the sound as the component writes it back (the
	/// file the audio thread loads: its values and heroes, a few KB whatever the text was); None if
	/// it isn't this engine's preset
	fn read_preset(&self, json: &[u8], keep_output: f32) -> Option<(Vec<f32>, Vec<u8>)> {
		let s = self.shared;
		let mut scratch = self.scratch.borrow_mut();
		let sx = s.scratch(&mut scratch)?;
		sx.load_preset(json).ok()?;
		let mut values = sx.values();
		if let Some(o) = s.out_index {
			values[o] = keep_output;
		}
		Some((values, sx.save_preset("")))
	}
	/// a preset file into the plugin, as the component reads it (its values, its heroes), with an
	/// output level and mono: false if it isn't this engine's preset
	fn load_preset_text(&self, json: &[u8], output: f32, mono: Option<bool>) -> bool {
		let Some((values, file)) = self.read_preset(json, output) else { return false };
		self.load_sound(Load::file(file, values, mono));
		true
	}
	/// the state: the sound as the component writes it (awva-preset/1), with the plugin's own key
	/// (a preset the editor chose is loaded first; a load waiting for the audio thread is the sound)
	pub fn save(&self) -> Vec<u8> {
		self.take_editor_preset();
		let s = self.shared;
		let Some((file, output, mono, f)) = s.sound(&mut self.scratch.borrow_mut()) else { return Vec::new() };
		let Ok(Value::Object(mut sound)) = serde_json::from_slice(&file) else { return Vec::new() };
		// (the master effects by name, as the board's parameter target 1 has them)
		let effects: serde_json::Map<String, Value> =
			fx::params().iter().zip(s.fx_values()).map(|(p, v)| (text(p.name).to_string(), json!(v))).collect();
		// (the factory preset by its name: its identity, which its index from one version of the engine
		// to the next is not)
		let f = usize::try_from(f).ok().and_then(|f| s.c().presets().get(f)).map(|p| text(p.name));
		sound.insert(PLUGIN_KEY.into(), json!({"output": output, "mono": mono, "factory_preset": f, "effects": effects}));
		serde_json::to_vec_pretty(&sound).unwrap_or_default()
	}
	/// a state into the plugin: false if it isn't this engine's
	pub fn load(&self, st: &[u8]) -> bool {
		let s = self.shared;
		s.forget_editor_preset(); // (the host's load comes after it)
		let Ok(Value::Object(sound)) = serde_json::from_slice(st) else { return false };
		let own = sound.get(PLUGIN_KEY);
		let field = |k: &str| own.and_then(|o| o.get(k));
		let output = field("output").and_then(Value::as_f64).map_or(1.0, |v| v as f32);
		let mono = Some(field("mono").and_then(Value::as_bool).unwrap_or(false));
		let fac = field("factory_preset").and_then(Value::as_str).and_then(|n| s.c().preset_named(n)).unwrap_or(-1);
		// (another engine's state, or not a preset: refused, nothing changed)
		let Some((values, file)) = self.read_preset(st, output) else { return false };
		// the master effects first: the sound's load tells the host to read the values again
		self.load_effects(field("effects"));
		// a sound made from a factory preset: restored the way it was made, the preset (so the
		// component has it as its preset again: its heroes, preset()) and then its values; else the
		// preset file it is
		if fac >= 0 {
			self.load_sound(Load::preset(fac, values, mono));
		} else {
			self.load_sound(Load::file(file, values, mono));
		}
		true
	}
	/// a state's master effects: each by name, one it doesn't name at its default
	fn load_effects(&self, effects: Option<&Value>) {
		for (i, p) in fx::params().iter().enumerate() {
			let v = effects.and_then(|e| e.get(text(p.name))).and_then(Value::as_f64).map_or(p.def, |v| v as f32);
			self.shared.set_fx(i, v);
		}
	}
}

impl PluginStateImpl for MainThread<'_> {
	fn save(&self, output: &mut OutputStream) -> Result<(), PluginError> {
		let s = MainThread::save(self);
		if s.is_empty() {
			return Err(PluginError::Message("the sound doesn't fit a preset file"));
		}
		output.write_all(&s)?;
		Ok(())
	}
	fn load(&self, input: &mut InputStream) -> Result<(), PluginError> {
		let mut s = Vec::new();
		let mut buf = [0u8; 4096];
		loop {
			let r = input.read(&mut buf)?;
			if r == 0 {
				break;
			}
			s.extend_from_slice(&buf[..r]);
			if s.len() > MAX_TEXT {
				return Err(PluginError::Message("not an awva state")); // (not ours)
			}
		}
		if MainThread::load(self, &s) { Ok(()) } else { Err(PluginError::Message("not this engine's state")) }
	}
}

/// a preset file's text (at most 1 MB): empty if it can't be read
fn read_file(path: &CStr) -> Vec<u8> {
	let Ok(p) = path.to_str() else { return Vec::new() };
	let Ok(f) = std::fs::File::open(p) else { return Vec::new() };
	let mut t = Vec::new();
	let _ = f.take(MAX_TEXT as u64 + 4096).read_to_end(&mut t);
	t
}

impl PluginPresetLoadImpl for MainThread<'_> {
	/// a factory preset by its load key (preset-discovery lists them: load_key), or a preset file by
	/// its path
	fn load_from_location(&self, location: Location, key: Option<&CStr>) -> Result<(), PluginError> {
		self.shared.forget_editor_preset(); // (the host's load comes after it)
		let ok = match location {
			Location::Plugin => {
				let i = key.and_then(|k| k.to_str().ok()).and_then(|k| preset_of_key(self.shared.c(), k));
				i.is_some_and(|i| self.load_factory(i))
			}
			Location::File { path } => {
				let t = read_file(path);
				!t.is_empty() && self.load_preset_text(&t, self.shared.output_now(), None) // (the output level and mono kept)
			}
		};
		if let Some(hl) = self.host.get_extension::<HostPresetLoad>() {
			if ok {
				hl.loaded(&self.host, location, key);
			} else {
				hl.on_error(&self.host, location, key, -1, Some(c"not one of this engine's presets"));
			}
		}
		if ok { Ok(()) } else { Err(PluginError::Message("not one of this engine's presets")) }
	}
}

// --- preset discovery: the factory presets, inside the plugin ----------------------------------------

/// a factory preset's load key: its place in the list, zero-padded (so a host or clap-wrapper that
/// sorts the keys as text lists the presets in their order: "007" before "010"), and its name, which
/// is what the key names (a host keeps the key in a project or its browser: the index of a preset
/// may change from one version of the engine to the next, its name doesn't)
pub(crate) fn load_key(i: usize, name: &str) -> String {
	format!("{i:03} {name}")
}
/// the factory preset a load key names (by its name: load_key)
fn preset_of_key(c: Component, key: &str) -> Option<i32> {
	c.preset_named(key.split_once(' ')?.1)
}

/// The preset-discovery factory: one provider, of the factory presets, when the engine has some
pub struct Presets {
	c: Component,
	descriptor: ProviderDescriptor,
	plugin_id: CString,
}

impl Presets {
	pub fn new(c: Component, plugin_id: &CStr) -> Presets {
		let d = c.desc();
		let id = format!("{}.presets", plugin_id.to_str().unwrap_or(""));
		let descriptor = ProviderDescriptor::new(&id, &format!("{} factory presets", text(d.name))).with_vendor(VENDOR);
		Presets { c, descriptor, plugin_id: plugin_id.to_owned() }
	}
}

struct Provider<'a> {
	c: Component,
	plugin_id: &'a CStr,
}

impl<'a> ProviderImpl<'a> for Provider<'a> {
	fn get_metadata(&mut self, location: Location, r: &mut MetadataReceiver) -> Result<(), PluginError> {
		if location != Location::Plugin {
			return Err(PluginError::Message("no presets there"));
		}
		for (i, p) in self.c.presets().iter().enumerate() {
			let key = CString::new(load_key(i, text(p.name))).unwrap_or_default();
			let name = cstr(p.name);
			if r.begin_preset(name, Some(&key)).is_err() {
				break;
			}
			r.add_plugin_id(UniversalPluginId { abi: c"clap", id: self.plugin_id });
			r.set_flags(Flags::IS_FACTORY_CONTENT);
			r.add_creator(c"Sorbet AI");
		}
		Ok(())
	}
}

impl PresetDiscoveryFactoryImpl for Presets {
	fn provider_count(&self) -> u32 {
		if self.c.desc().num_presets > 0 { 1 } else { 0 }
	}
	fn provider_descriptor(&self, index: u32) -> Option<&ProviderDescriptor> {
		(index < self.provider_count()).then_some(&self.descriptor)
	}
	fn create_provider<'a>(&'a self, indexer: IndexerInfo<'a>, id: &CStr) -> Option<ProviderInstance<'a>> {
		if Some(id) != self.descriptor.id() {
			return None;
		}
		let (c, plugin_id) = (self.c, self.plugin_id.as_c_str());
		Some(ProviderInstance::new(indexer, &self.descriptor, move |mut ix| {
			ix.declare_location(LocationInfo { name: c"Factory presets", flags: Flags::IS_FACTORY_CONTENT, location: Location::Plugin })
				.map_err(|_| PluginError::Message("the host refused the location"))?;
			Ok(Provider { c, plugin_id })
		}))
	}
}
