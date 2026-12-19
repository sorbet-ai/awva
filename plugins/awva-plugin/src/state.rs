// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Presets and state: a preset or a state loaded (now while inactive, else by the audio thread
//! before its next block), the state as the component's awva-preset/1 with the plugin's own key;
//! the state and preset-load extensions, and the preset-discovery factory that lists the factory
//! presets.
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::sync::atomic::Ordering;

use clack_extensions::preset_discovery::HostPresetLoad;
use clack_extensions::preset_discovery::prelude::*;
use clack_extensions::state::PluginStateImpl;
use clack_plugin::prelude::*;
use clack_plugin::stream::{InputStream, OutputStream};

use crate::component::{Component, Instance, text};
use crate::plugin::{MainThread, VENDOR};
use crate::ports::gfmt;

/// the most a state or a preset file may be (anything bigger isn't ours)
const MAX_TEXT: usize = 1 << 20;

impl MainThread<'_> {
	/// a preset file's values (every parameter; output: keep_output), read into the scratch instance
	/// so the live one isn't touched: None if it isn't this engine's preset
	fn read_preset(&self, json: &[u8], keep_output: f32) -> Option<Vec<f32>> {
		let s = self.shared;
		let mut scratch = self.scratch.borrow_mut();
		let sx = scratch.get_or_insert_with(|| Instance::new(s.c()));
		if sx.init(s.sr.load(Ordering::Acquire), s.nv) != 0 || sx.load_preset(json) != 1 {
			return None;
		}
		let mut values: Vec<f32> = (0..s.num_params()).map(|i| sx.param(i)).collect();
		if s.out_index >= 0 {
			values[s.out_index as usize] = keep_output;
		}
		Some(values)
	}
	/// a preset file into the plugin: exactly as the component reads it while inactive, else its
	/// values by the audio thread before its next block
	fn load_preset_text(&self, json: &[u8], output: f32, leg: i32) -> bool {
		let s = self.shared;
		let Some(values) = self.read_preset(json, output) else { return false };
		if !s.active.load(Ordering::Acquire) {
			let _ = s.inst.load_preset(json);
			if s.out_index >= 0 {
				let _ = s.inst.set_param(s.out_index, output);
			}
			if leg >= 0 {
				s.mono.store(leg != 0, Ordering::Release);
				let _ = s.inst.mode(crate::component::NSC_MODE_MONO, leg);
			}
			self.rescan_values();
			return true;
		}
		self.load_values(-1, leg, &values);
		true
	}
	/// the state: the sound as the component writes it (awva-preset/1), and the plugin's own key
	pub fn save(&self) -> Vec<u8> {
		let s = self.shared;
		let mut out = vec![0u8; 16384];
		let f = s.factory.load(Ordering::Acquire);
		let title = if f >= 0 && f < s.d().num_presets { text(s.c().presets()[f as usize].name) } else { text(s.d().name) };
		let title = CString::new(title).unwrap_or_default();
		let n = s.inst.save_preset(&title, &mut out);
		out.truncate(n);
		let Some(close) = out.iter().rposition(|&b| b == b'}') else { return Vec::new() };
		if n == 0 {
			return Vec::new();
		}
		let output = if s.out_index >= 0 { s.inst.param(s.out_index) } else { 1.0 };
		let extra = format!(
			",\n  \"awva-plugin\": {{\"output\": {}, \"mono\": {}, \"factory_preset\": {}}}\n",
			gfmt(output as f64, 9),
			s.mono.load(Ordering::Acquire),
			f
		);
		let mut last = close; // (after the last value, before the closing brace)
		while last > 0 && matches!(out[last - 1], b'\n' | b' ' | b'\r') {
			last -= 1;
		}
		let mut r = out[..last].to_vec();
		r.extend_from_slice(extra.as_bytes());
		r.extend_from_slice(&out[close..]);
		r
	}
	/// a state into the plugin: false if it isn't this engine's
	pub fn load(&self, st: &[u8]) -> bool {
		let s = self.shared;
		let (mut output, mut leg, mut fac) = (1.0f32, 0, -1);
		if let Some(at) = find_last(st, b"\"awva-plugin\"") {
			let Some((o, l, f)) = plugin_key(&st[at..]) else { return false };
			(output, leg, fac) = (o, (l == "true") as i32, f);
		}
		if fac < 0 || fac >= s.d().num_presets {
			fac = -1;
		}
		// a sound made from a factory preset: restored the way it was made, the preset by its index
		// (so the component has it as its preset again: its heroes, preset()) and then the values
		// that differ from it, as edits after it
		if fac >= 0 {
			let Some(mut values) = self.read_preset(st, output) else { return false }; // (another engine's, or not a preset)
			if let Some(sx) = self.scratch.borrow().as_ref() {
				sx.set_preset(fac);
				for (i, v) in values.iter_mut().enumerate() {
					if i as i32 != s.out_index && sx.param(i as i32).to_bits() == v.to_bits() {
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
}

fn find_last(hay: &[u8], needle: &[u8]) -> Option<usize> {
	(0..=hay.len().saturating_sub(needle.len())).rev().find(|&i| hay[i..].starts_with(needle))
}

/// the plugin's own key, read as `sscanf("\"awva-plugin\": {\"output\": %f, \"mono\": %7[a-z],
/// \"factory_preset\": %d}")` reads it (a space: any whitespace, or none)
fn plugin_key(t: &[u8]) -> Option<(f32, String, i32)> {
	let t = std::str::from_utf8(t).ok()?;
	let mut r = t;
	let lit = |r: &mut &str, l: &str| -> Option<()> {
		*r = r.strip_prefix(l)?;
		Some(())
	};
	let ws = |r: &mut &str| *r = r.trim_start();
	lit(&mut r, "\"awva-plugin\":")?;
	ws(&mut r);
	lit(&mut r, "{\"output\":")?;
	ws(&mut r);
	let n = number_len(r, true);
	let output: f32 = r[..n].parse().ok()?;
	r = &r[n..];
	lit(&mut r, ",")?;
	ws(&mut r);
	lit(&mut r, "\"mono\":")?;
	ws(&mut r);
	let n = r.bytes().take(7).take_while(|b| b.is_ascii_lowercase()).count();
	if n == 0 {
		return None;
	}
	let mono = r[..n].to_string();
	r = &r[n..];
	lit(&mut r, ",")?;
	ws(&mut r);
	lit(&mut r, "\"factory_preset\":")?;
	ws(&mut r);
	let n = number_len(r, false);
	let fac: i32 = r[..n].parse().ok()?;
	Some((output, mono, fac))
}

/// the length of the number at the start of t (a float's, or an integer's)
fn number_len(t: &str, float: bool) -> usize {
	let b = t.as_bytes();
	let mut n = 0;
	if n < b.len() && (b[n] == b'-' || b[n] == b'+') {
		n += 1;
	}
	while n < b.len() && (b[n].is_ascii_digit() || (float && matches!(b[n], b'.' | b'e' | b'E'))) {
		if float && matches!(b[n], b'e' | b'E') && n + 1 < b.len() && matches!(b[n + 1], b'-' | b'+') {
			n += 1;
		}
		n += 1;
	}
	n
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
			let name = crate::component::cstr(p.name);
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

#[cfg(test)]
mod tests {
	use super::{find_last, plugin_key};

	#[test]
	fn the_plugin_key_reads_as_sscanf_does() {
		let t = b"{\n  \"x\": 1,\n  \"awva-plugin\": {\"output\": 0.800000012, \"mono\": true, \"factory_preset\": 3}\n}";
		let at = find_last(t, b"\"awva-plugin\"").expect("the key");
		assert_eq!(plugin_key(&t[at..]), Some((0.8, "true".to_string(), 3)));
		// (a space of the format: any whitespace, or none)
		assert_eq!(
			plugin_key(b"\"awva-plugin\":{\"output\":1,\"mono\":false,\"factory_preset\":-1}"),
			Some((1.0, "false".to_string(), -1))
		);
		assert_eq!(plugin_key(b"\"awva-plugin\": {\"output\": 1, \"mono\": 1, \"factory_preset\": 0}"), None);
		assert_eq!(
			plugin_key(b"\"awva-plugin\": {\"output\": 2e-1, \"mono\": false, \"factory_preset\": 0}"),
			Some((0.2, "false".to_string(), 0))
		);
	}
}
