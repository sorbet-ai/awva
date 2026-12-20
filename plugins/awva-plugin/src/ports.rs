// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The descriptive extensions: the audio and note ports, the parameters (the component's by their
//! stable ids, mono, and the master effects': awva-host fx), the voice info, the tail, clap-wrapper's VST3 info, and the voice-controls
//! test extension (include/awva_plugin/voice_controls.h).
use std::ffi::{CStr, c_void};
use std::sync::atomic::Ordering;

use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPortsImpl};
use clack_extensions::clap_wrapper::vst3::{PluginAsVST3Impl, SupportedNoteExpressions};
use clack_extensions::note_ports::{NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePortsImpl};
use clack_extensions::params::{ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginMainThreadParams};
use clack_extensions::voice_info::{PluginVoiceInfoImpl, VoiceInfo, VoiceInfoFlags};
use clack_plugin::extensions::prelude::*;
use clack_plugin::prelude::*;
use clack_plugin::utils::Cookie;
use clap_sys::ext::tail::{CLAP_EXT_TAIL, clap_plugin_tail};

use awva_host::abi::{NSC_PARAM_CONTINUOUS, NscGlobals, NscVoice};
use awva_host::{fx, text};

use crate::AwvaPlugin;
use crate::plugin::{MONO_ID, MainThread};

impl PluginAudioPortsImpl for MainThread<'_> {
	fn count(&self, is_input: bool) -> u32 {
		if is_input { 0 } else { 1 }
	}
	fn get(&self, index: u32, is_input: bool, writer: &mut AudioPortInfoWriter) {
		if is_input || index != 0 {
			return;
		}
		writer.set(&AudioPortInfo {
			id: ClapId::new(0),
			name: b"Output",
			channel_count: 2,
			flags: AudioPortFlags::IS_MAIN,
			port_type: Some(AudioPortType::STEREO),
			in_place_pair: None,
		});
	}
}

impl PluginNotePortsImpl for MainThread<'_> {
	fn count(&self, is_input: bool) -> u32 {
		if is_input { 1 } else { 0 }
	}
	fn get(&self, index: u32, is_input: bool, writer: &mut NotePortInfoWriter) {
		if !is_input || index != 0 {
			return;
		}
		writer.set(&NotePortInfo {
			id: ClapId::new(0),
			name: b"Notes",
			supported_dialects: NoteDialects::CLAP | NoteDialects::MIDI | NoteDialects::MIDI_MPE | NoteDialects::MIDI2,
			preferred_dialect: Some(NoteDialect::Midi2),
		});
	}
}

/// C's "%.<prec>g"
fn gfmt(v: f64, prec: usize) -> String {
	if v == 0.0 || !v.is_finite() {
		return if v == 0.0 { if v.is_sign_negative() { "-0".into() } else { "0".into() } } else { format!("{v}") };
	}
	let p = prec.max(1);
	let e = format!("{v:.*e}", p - 1); // the significant digits, rounded, and their exponent
	let (m, x) = e.split_once('e').unwrap_or((&e, "0"));
	let x: i32 = x.parse().unwrap_or(0);
	let strip = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
	if x >= -4 && x < p as i32 {
		strip(format!("{v:.*}", (p as i32 - 1 - x) as usize))
	} else {
		format!("{}e{}{:02}", strip(m.to_string()), if x < 0 { '-' } else { '+' }, x.abs())
	}
}
/// C's "%.4g": a value as a host shows it (four digits: an automation lane's text reads back close)
fn g4(v: f64) -> String {
	gfmt(v, 4)
}

/// C's strtod on a parameter's text: the longest start that is a number
fn strtod(t: &str) -> Option<f64> {
	let t = t.trim_start();
	(1..=t.len()).rev().filter(|&n| t.is_char_boundary(n)).find_map(|n| t[..n].parse::<f64>().ok().filter(|v| v.is_finite()))
}

impl PluginMainThreadParams for MainThread<'_> {
	fn count(&self) -> u32 {
		(self.shared.num_params() + 1 + fx::COUNT) as u32
	}
	fn get_info(&self, index: u32, info: &mut ParamInfoWriter) {
		let s = self.shared;
		let i = index as usize;
		let params = s.c().params();
		if i == params.len() {
			// the last: mono
			info.set(&ParamInfo {
				id: ClapId::new(MONO_ID),
				flags: ParamInfoFlags::IS_AUTOMATABLE | ParamInfoFlags::IS_STEPPED,
				cookie: Cookie::empty(),
				name: b"mono",
				module: b"play",
				min_value: 0.0,
				max_value: 1.0,
				default_value: 0.0,
			});
			return;
		}
		// after mono: the master effects', their module "effects/<group>"
		let module;
		let (p, id) = match params.get(i) {
			Some(p) => {
				module = text(p.group).to_string();
				(p, p.id)
			}
			None => {
				let Some(p) = fx::params().get(i - params.len() - 1) else { return };
				module = format!("effects/{}", text(p.group));
				(p, fx::id(i - params.len() - 1))
			}
		};
		let stepped = if p.kind != NSC_PARAM_CONTINUOUS { ParamInfoFlags::IS_STEPPED } else { ParamInfoFlags::empty() };
		// the label for people where the engine has one (its text; CLAP, VST3 and AU have no field
		// for the hover text: the editor shows it), the name otherwise; the id stays the host's key
		let label = text(p.label);
		info.set(&ParamInfo {
			id: ClapId::new(id),
			flags: ParamInfoFlags::IS_AUTOMATABLE | stepped,
			cookie: Cookie::empty(),
			name: if label.is_empty() { text(p.name).as_bytes() } else { label.as_bytes() },
			module: module.as_bytes(),
			min_value: p.min as f64,
			max_value: p.max as f64,
			default_value: p.def as f64,
		});
	}
	fn get_value(&self, id: ClapId) -> Option<f64> {
		let s = self.shared;
		if id.get() == MONO_ID {
			return Some(s.mono_value());
		}
		if let Some(k) = fx::index_of(id.get()) {
			return Some(crate::plugin::load_f32(&s.fx[k]) as f64);
		}
		s.index_of(id.get()).map(|i| s.value(i))
	}
	fn value_to_text(&self, id: ClapId, v: f64, w: &mut ParamDisplayWriter) -> std::fmt::Result {
		use std::fmt::Write;
		let s = self.shared;
		if id.get() == MONO_ID {
			return w.write_str(if v >= 0.5 { "on" } else { "off" });
		}
		let kind = match fx::index_of(id.get()) {
			Some(k) => fx::params()[k].kind,
			None => s.c().params()[s.index_of(id.get()).ok_or(std::fmt::Error)?].kind,
		};
		if kind != NSC_PARAM_CONTINUOUS { write!(w, "{}", v.round() as i64) } else { w.write_str(&g4(v)) }
	}
	fn text_to_value(&self, id: ClapId, t: &CStr) -> Option<f64> {
		let t = t.to_str().ok()?;
		if id.get() == MONO_ID {
			if t == "on" || t == "off" {
				return Some(if t == "on" { 1.0 } else { 0.0 });
			}
		} else if self.shared.index_of(id.get()).is_none() && fx::index_of(id.get()).is_none() {
			return None;
		}
		strtod(t)
	}
	fn flush(&self, input: &InputEvents, output: &mut OutputEvents) {
		// (inactive: the main thread, which has what plays)
		if let Some(live) = self.shared.home().as_mut() {
			let _ = self.shared.gui_drain(live, output);
			let _ = crate::audio::params_in(self.shared, &mut live.inst, input);
		}
	}
}

impl PluginVoiceInfoImpl for MainThread<'_> {
	fn get(&self) -> Option<VoiceInfo> {
		let n = self.shared.nv as u32;
		Some(VoiceInfo { voice_count: n, voice_capacity: n, flags: VoiceInfoFlags::empty() })
	}
}

/// clap-wrapper's VST3: the MIDI controllers of all 16 channels (IMidiMapping), and the note
/// expressions the engines take: poly pressure, tuning and brightness
impl PluginAsVST3Impl for MainThread<'_> {
	fn num_midi_channels(&self, _note_port: u32) -> u32 {
		16
	}
	fn supported_note_expressions(&self) -> SupportedNoteExpressions {
		SupportedNoteExpressions::AS_VST3_NOTE_EXPRESSION_PRESSURE
			| SupportedNoteExpressions::AS_VST3_NOTE_EXPRESSION_TUNING
			| SupportedNoteExpressions::AS_VST3_NOTE_EXPRESSION_BRIGHTNESS
	}
}

// --- the tail, on any thread and active or not (clack's is the audio thread's) ----------------------

/// CLAP's tail extension, answered from the shared part
#[derive(Clone, Copy)]
pub struct Tail(#[allow(dead_code)] RawExtension<PluginExtensionSide, clap_plugin_tail>);

// SAFETY: the extension's identifier and its C struct
unsafe impl Extension for Tail {
	const IDENTIFIERS: &'static [&'static CStr] = &[CLAP_EXT_TAIL];
	type ExtensionSide = PluginExtensionSide;
	unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
		// SAFETY: the raw extension is this one's C struct (its identifier matched)
		Self(unsafe { raw.cast() })
	}
}

unsafe extern "C" fn tail_get(plugin: *const clap_plugin) -> u32 {
	// SAFETY: the host's plugin pointer
	unsafe {
		PluginWrapper::<AwvaPlugin>::handle(plugin, |p| {
			let s = p.shared();
			// the engine's, then the master effects' at their values now
			let t = s.d().tail_seconds as f64 + fx::tail_seconds(&s.fx_values()) as f64;
			Ok((t * s.sr.load(Ordering::Acquire) as f64).ceil() as u32)
		})
	}
	.unwrap_or(0)
}

// SAFETY: the C struct of the extension, its function this module's
unsafe impl ExtensionImplementation<AwvaPlugin> for Tail {
	const IMPLEMENTATION: RawExtensionImplementation = RawExtensionImplementation::new(&clap_plugin_tail { get: Some(tail_get) });
}

// --- the voice-controls test extension (voice_controls.h) ----------------------------------------

/// awva_voice_source: the voices' controls of every block, from a test host
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VoiceSource {
	pub ctx: *mut c_void,
	pub block: unsafe extern "C" fn(ctx: *mut c_void, block: u64, voices: *mut NscVoice, num_voices: i32, globals: *mut NscGlobals),
}
// SAFETY: the test host's context, used on the audio thread as voice_controls.h says
unsafe impl Send for VoiceSource {}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VoiceControlsRaw {
	set_source: Option<unsafe extern "C" fn(plugin: *const clap_plugin, source: *const VoiceSource) -> bool>,
}

/// AWVA_EXT_VOICE_CONTROLS
#[derive(Clone, Copy)]
pub struct VoiceControls(#[allow(dead_code)] RawExtension<PluginExtensionSide, VoiceControlsRaw>);

// SAFETY: the extension's identifier (voice_controls.h) and its C struct
unsafe impl Extension for VoiceControls {
	const IDENTIFIERS: &'static [&'static CStr] = &[c"com.sorbet-ai.awva.voice-controls/1"];
	type ExtensionSide = PluginExtensionSide;
	unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
		// SAFETY: the raw extension is this one's C struct (its identifier matched)
		Self(unsafe { raw.cast() })
	}
}

/// main thread, the plugin inactive: the blocks' controls from source from now on (copied); NULL:
/// from the notes again
unsafe extern "C" fn set_source(plugin: *const clap_plugin, src: *const VoiceSource) -> bool {
	// SAFETY: the host's plugin pointer, and its source (or NULL)
	unsafe {
		PluginWrapper::<AwvaPlugin>::handle(plugin, |p| {
			let s = p.shared();
			if s.active.load(Ordering::Acquire) {
				return Ok(false);
			}
			// (a source without its function: refused)
			let src = src.as_ref().map(|r| std::ptr::read(r as *const VoiceSource as *const VoiceSourceRaw));
			if let Some(r) = src {
				let Some(block) = r.block else { return Ok(false) };
				*s.source.lock().unwrap_or_else(|e| e.into_inner()) = Some(VoiceSource { ctx: r.ctx, block });
			} else {
				*s.source.lock().unwrap_or_else(|e| e.into_inner()) = None;
			}
			Ok(true)
		})
	}
	.unwrap_or(false)
}

/// awva_voice_source as a host may give it (its function possibly NULL)
#[repr(C)]
#[derive(Clone, Copy)]
struct VoiceSourceRaw {
	ctx: *mut c_void,
	block: Option<unsafe extern "C" fn(*mut c_void, u64, *mut NscVoice, i32, *mut NscGlobals)>,
}

// SAFETY: the C struct of the extension, its function this module's
unsafe impl ExtensionImplementation<AwvaPlugin> for VoiceControls {
	const IMPLEMENTATION: RawExtensionImplementation = RawExtensionImplementation::new(&VoiceControlsRaw { set_source: Some(set_source) });
}

#[cfg(test)]
mod tests {
	use super::g4;

	#[test]
	fn g4_is_cs_percent_point_4g() {
		for (v, s) in [
			(0.0, "0"),
			(1.0, "1"),
			(0.5, "0.5"),
			(0.123456, "0.1235"),
			(12.5, "12.5"),
			(1234.5, "1234"),
			(12345.0, "1.234e+04"),
			(99999.0, "1e+05"),
			(0.0001, "0.0001"),
			(0.00001234, "1.234e-05"),
			(-2.5, "-2.5"),
			(9.99995, "10"),
			(120.0, "120"),
		] {
			assert_eq!(g4(v), s, "{v}");
		}
	}
}
