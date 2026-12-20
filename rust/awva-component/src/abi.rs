// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component ABI (component/include/nsc/nsc.h, NSC_ABI 8) as Rust types: the same layouts,
//! checked below against the sizes and offsets nsc.h asserts.
use core::ffi::{c_char, c_void};

pub use awva_dsp::{InstrumentControls as NscGlobals, NoteControls as NscVoice};

pub const NSC_ABI: u32 = 8;
pub const NSC_MAGIC: u32 = 0x3143_534e; // "NSC1"
pub const NSC_BLOCK: usize = 32;
pub const NSC_MAX_HEROES: usize = 8;
/// nsc_param_kind: a continuous value, a value of whole steps, an on/off one
pub const NSC_PARAM_CONTINUOUS: i32 = 0;
pub const NSC_PARAM_STEPS: i32 = 1;
pub const NSC_PARAM_TOGGLE: i32 = 2;
pub const NSC_MODE_MONO: i32 = 1;
pub const NSC_MODE_KEEP_DENORMALS: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscConfig {
	pub sample_rate: i32,
	pub control_hz: i32,
	pub voices: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscEvent {
	pub frame: i32,
	pub note_id: i32,
	pub words: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscParam {
	pub id: u32,
	pub name: *const c_char,
	pub group: *const c_char,
	pub min: f32,
	pub max: f32,
	pub kind: i32,
	pub def: f32,
	pub label: *const c_char,
	pub hover: *const c_char,
	pub icon: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscPreset {
	pub name: *const c_char,
	pub heroes: [*const c_char; NSC_MAX_HEROES],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscDesc {
	pub magic: u32,
	pub abi: u32,
	pub id: *const c_char,
	pub uid: *const c_char,
	pub name: *const c_char,
	pub short_name: *const c_char,
	pub summary: *const c_char,
	pub version: *const c_char,
	pub schema_hash: u32,
	pub inputs: u32,
	pub channels: i32,
	pub colour: u32,
	pub max_voices: i32,
	pub cost: f32,
	pub tail_seconds: f32,
	pub min_rate: i32,
	pub max_rate: i32,
	pub hot_bytes: u32,
	pub stream_bytes: u32,
	pub bulk_bytes: u32,
	pub num_params: i32,
	pub num_presets: i32,
	pub params: *const NscParam,
	pub presets: *const NscPreset,
	pub heroes: [*const c_char; NSC_MAX_HEROES],
	pub max_events: i32,
	pub max_note_ids: i32,
	pub max_notes: i32,
	pub mono: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NscPresetReport {
	pub loaded: i32,
	pub exact: i32,
	pub clamped: i32,
	pub skipped: i32,
	pub missing: i32,
	pub error: *const c_char,
}

#[repr(C)]
pub struct NscComponent {
	pub desc: *const NscDesc,
	pub init: unsafe extern "C" fn(state: *mut c_void, stream: *mut c_void, bulk: *mut c_void, config: *const NscConfig) -> i32,
	pub reset: unsafe extern "C" fn(state: *mut c_void),
	pub mode: unsafe extern "C" fn(state: *mut c_void, which: i32, value: i32) -> i32,
	pub process: unsafe extern "C" fn(state: *mut c_void, frames: i32, events: *const NscEvent, num_events: i32, out: *const *mut f32),
	pub process_voices: unsafe extern "C" fn(state: *mut c_void, voices: *const NscVoice, globals: *const NscGlobals, out: *const *mut f32),
	pub active_voices: unsafe extern "C" fn(state: *const c_void) -> i32,
	pub ended: unsafe extern "C" fn(state: *mut c_void, note_ids: *mut i32, max: i32) -> i32,
	pub voices: unsafe extern "C" fn(state: *const c_void) -> i32,
	pub preset: unsafe extern "C" fn(state: *const c_void) -> i32,
	pub set_preset: unsafe extern "C" fn(state: *mut c_void, index: i32),
	pub param: unsafe extern "C" fn(state: *const c_void, index: i32) -> f32,
	pub set_param: unsafe extern "C" fn(state: *mut c_void, index: i32, value: f32) -> i32,
	pub param_index: unsafe extern "C" fn(id: u32) -> i32,
	pub load_preset: unsafe extern "C" fn(state: *mut c_void, json: *const c_char, length: u32, report: *mut NscPresetReport) -> i32,
	pub save_preset: unsafe extern "C" fn(state: *const c_void, title: *const c_char, out: *mut c_char, capacity: u32) -> u32,
	pub load_values: unsafe extern "C" fn(state: *mut c_void, values: *const f32, count: i32) -> i32,
}

// the tables are constant data, shared by every instance and thread
unsafe impl Sync for NscComponent {}
unsafe impl Sync for NscDesc {}
unsafe impl Sync for NscParam {}
unsafe impl Sync for NscPreset {}

// the layouts nsc.h asserts (NSC_LAYOUT_ASSERT), with this target's pointer size
const P: usize = core::mem::size_of::<*const u8>();
const _: () = {
	use core::mem::{offset_of, size_of};
	assert!(size_of::<NscConfig>() == 12 && offset_of!(NscConfig, voices) == 8);
	assert!(offset_of!(NscParam, name) == P && offset_of!(NscParam, def) == offset_of!(NscParam, name) + 2 * P + 12);
	assert!(offset_of!(NscParam, label) == offset_of!(NscParam, def) + 4 && size_of::<NscParam>() == offset_of!(NscParam, icon) + P);
	assert!(offset_of!(NscDesc, short_name) == offset_of!(NscDesc, name) + P);
	assert!(offset_of!(NscDesc, max_events) == offset_of!(NscDesc, heroes) + NSC_MAX_HEROES * P);
	assert!(offset_of!(NscDesc, mono) == offset_of!(NscDesc, max_notes) + 4);
	assert!(offset_of!(NscDesc, cost) == offset_of!(NscDesc, max_voices) + 4);
	assert!(offset_of!(NscDesc, num_params) == offset_of!(NscDesc, bulk_bytes) + 4);
	assert!(size_of::<NscComponent>() == 17 * P);
	assert!(size_of::<NscEvent>() == 24);
};

/// FNV-1a 32 of a string (awva/preset.h fnv1a): a parameter's id is its name's
pub const fn fnv1a(s: &[u8]) -> u32 {
	let mut h: u32 = 2_166_136_261;
	let mut i = 0;
	while i < s.len() {
		h = (h ^ s[i] as u32).wrapping_mul(16_777_619);
		i += 1;
	}
	h
}

/// one 32-bit word into an FNV-1a hash, low byte first (awva/preset.h fnv1a_word)
pub const fn fnv1a_word(mut h: u32, w: u32) -> u32 {
	let mut b = 0;
	while b < 4 {
		h = (h ^ ((w >> (8 * b)) & 0xff)).wrapping_mul(16_777_619);
		b += 1;
	}
	h
}

/// the parameters' schema hash a preset carries (awva/preset.h schema_hash): FNV-1a over each
/// parameter's id, range and kind, in table order
pub const fn schema_hash(params: &[awva_dsp::ParamDesc]) -> u32 {
	let mut h: u32 = 2_166_136_261;
	let mut i = 0;
	while i < params.len() {
		let d = &params[i];
		h = fnv1a_word(h, fnv1a(d.name.to_bytes()));
		h = fnv1a_word(h, d.min.to_bits());
		h = fnv1a_word(h, d.max.to_bits());
		h = fnv1a_word(h, d.kind as u32);
		i += 1;
	}
	h
}
