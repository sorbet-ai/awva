// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Presets and state: a preset or a state loaded (now while inactive, else by the audio thread
//! before its next block), the state as the component's awva-preset/1 with the plugin's own key;
//! the state and preset-load extensions, and the preset-discovery factory that lists the factory
//! presets.
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use clack_extensions::preset_discovery::HostPresetLoad;
use clack_extensions::preset_discovery::prelude::*;
use clack_extensions::state::PluginStateImpl;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};

use awva_host::{Component, Instance, cstr, fx, text};

use crate::plugin::{MainThread, VENDOR};

/// the most a state or a preset file may be (anything bigger isn't ours)
const MAX_TEXT: usize = 1 << 20;
/// the plugin's own key in its state, beside the sound's (a preset reader skips it)
const PLUGIN_KEY: &str = "awva-plugin";

impl MainThread<'_> {
	/// a preset file's values (every parameter; output: keep_output), read into the scratch instance
	/// so the live one isn't touched: None if it isn't this engine's preset
	fn read_preset(&self, json: &[u8], keep_output: f32) -> Option<Vec<f32>> {
		let s = self.shared;
		let mut scratch = self.scratch.borrow_mut();
		let sx = scratch.get_or_insert_with(|| Instance::new(s.c()));
		if !sx.init(s.sr.load(Ordering::Acquire), s.nv) || sx.load_preset(json).is_err() {
			return None;
		}
		let mut values = sx.values();
		if let Some(o) = s.out_index {
			values[o] = keep_output;
		}
		Some(values)
	}
	/// a preset file into the plugin: exactly as the component reads it while inactive, else its
	/// values by the audio thread before its next block
	fn load_preset_text(&self, json: &[u8], output: f32, leg: i32) -> bool {
		let s = self.shared;
		let Some(values) = self.read_preset(json, output) else { return false };
		if !s.active.load(Ordering::Acquire) {
			let _ = s.inst.load_preset(json); // (read above: it loads)
			if let Some(o) = s.out_index {
				s.inst.set_param(o, output);
			}
			if leg >= 0 {
				s.mono.store(leg != 0, Ordering::Release);
				s.inst.set_mono(leg != 0);
			}
			self.rescan_values();
			return true;
		}
		self.load_values(-1, leg, &values);
		true
	}
	/// the state: the sound as the component writes it (awva-preset/1), with the plugin's own key
	pub fn save(&self) -> Vec<u8> {
		let s = self.shared;
		let f = s.factory.load(Ordering::Acquire);
		let title = usize::try_from(f).ok().and_then(|f| s.c().presets().get(f)).map_or(s.c().name(), |p| text(p.name));
		let Ok(Value::Object(mut sound)) = serde_json::from_slice(&s.inst.save_preset(title)) else { return Vec::new() };
		let output = s.out_index.map_or(1.0, |o| s.inst.param(o));
		// (the master effects by name, as the board's parameter target 1 has them)
		let effects: serde_json::Map<String, Value> =
			fx::params().iter().zip(s.fx_values()).map(|(p, v)| (text(p.name).to_string(), json!(v))).collect();
		sound.insert(
			PLUGIN_KEY.into(),
			json!({"output": output, "mono": s.mono.load(Ordering::Acquire), "factory_preset": f, "effects": effects}),
		);
		serde_json::to_vec_pretty(&sound).unwrap_or_default()
	}
	/// a state into the plugin: false if it isn't this engine's
	pub fn load(&self, st: &[u8]) -> bool {
		let s = self.shared;
		let Ok(Value::Object(sound)) = serde_json::from_slice(st) else { return false };
		let own = sound.get(PLUGIN_KEY);
		let field = |k: &str| own.and_then(|o| o.get(k));
		let output = field("output").and_then(Value::as_f64).map_or(1.0, |v| v as f32);
		let leg = field("mono").and_then(Value::as_bool).unwrap_or(false) as i32;
		let fac =
			field("factory_preset").and_then(Value::as_i64).filter(|&f| f >= 0 && f < s.d().num_presets as i64).map_or(-1, |f| f as i32);

		// (another engine's state, or not a preset: refused, nothing changed)
		if self.read_preset(st, output).is_none() {
			return false;
		}
		// the master effects first: the sound's load tells the host to read the values again
		self.load_effects(field("effects"));
		// a sound made from a factory preset: restored the way it was made, the preset by its index
		// (so the component has it as its preset again: its heroes, preset()) and then the values
		// that differ from it, as edits after it
		if fac >= 0 {
			let Some(mut values) = self.read_preset(st, output) else { return false }; // (another engine's, or not a preset)
			if let Some(sx) = self.scratch.borrow().as_ref() {
				sx.set_preset(fac);
				for (i, v) in values.iter_mut().enumerate() {
					if Some(i) != s.out_index && sx.param(i).to_bits() == v.to_bits() {
						*v = f32::NAN; // (the preset's own)
					}
				}
			}
			if !s.active.load(Ordering::Acquire) {
				s.apply(fac, leg, |i| values[i]);
				self.rescan_values();
			} else {
				self.load_values(fac, leg, &values);
			}
			s.factory.store(fac, Ordering::Release);
			return true;
		}
		if !self.load_preset_text(st, output, leg) {
			return false; // (another engine's, or not a preset)
		}
		s.factory.store(fac, Ordering::Release);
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
	/// a factory preset by index (preset-discovery lists them), or a preset file by its path
	fn load_from_location(&self, location: Location, key: Option<&CStr>) -> Result<(), PluginError> {
		let s = self.shared;
		let ok = match location {
			Location::Plugin => {
				let i = key.and_then(|k| k.to_str().ok()).and_then(|k| k.parse::<i64>().ok()).unwrap_or(-1);
				let ok = key.is_some_and(|k| !k.is_empty()) && i >= 0 && i < s.d().num_presets as i64;
				if ok {
					self.load_values(i as i32, -1, &[]);
					s.factory.store(i as i32, Ordering::Release);
				}
				ok
			}
			Location::File { path } => {
				let t = read_file(path);
				let ok = !t.is_empty() && self.load_preset_text(&t, s.output_now(), -1); // (the output level and mono kept)
				if ok {
					s.factory.store(-1, Ordering::Release);
				}
				ok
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
			// (the load key: the index, zero-padded, so a host or clap-wrapper that sorts the keys as
			// text lists the presets in their order: "007" before "010")
			let key = CString::new(format!("{i:03}")).unwrap_or_default();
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
