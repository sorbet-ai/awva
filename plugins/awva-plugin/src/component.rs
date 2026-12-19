// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engine's component (nsc.h, through awva-component's ABI types): its descriptor read as Rust,
//! and an instance (its three regions) with the component's calls.
//!
//! The instance's state is the component's, and the plugin calls it from two threads, as nsc.h
//! allows: the audio thread renders and applies values while the plugin is active; the main thread
//! applies them while it is inactive, and reads values (param(), preset(), active_voices()) at any
//! time. The calls take `&self`: the plugin keeps to those rules (plugin.rs).
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::{CStr, c_char, c_void};

pub use awva_component::abi::{
	NSC_ABI, NSC_BLOCK, NSC_MAGIC, NSC_MAX_HEROES, NSC_MODE_MONO, NSC_PARAM_CONTINUOUS, NscComponent, NscConfig, NscDesc, NscEvent,
	NscGlobals, NscParam, NscPreset, NscVoice,
};

/// NSC_PARAM_TOGGLE (nsc.h nsc_param_kind)
pub const NSC_PARAM_TOGGLE: i32 = 2;

/// a C string of the descriptor as text ("" for none)
#[allow(clippy::not_unsafe_ptr_arg_deref, reason = "the descriptor's strings: constant, or NULL")]
pub fn text(s: *const c_char) -> &'static str {
	if s.is_null() {
		return "";
	}
	// SAFETY: the descriptor's strings are constant, NUL-terminated and live as long as the module
	unsafe { CStr::from_ptr(s) }.to_str().unwrap_or("")
}

/// a C string of the descriptor (None for none)
#[allow(clippy::not_unsafe_ptr_arg_deref, reason = "the descriptor's strings: constant, or NULL")]
pub fn cstr(s: *const c_char) -> Option<&'static CStr> {
	// SAFETY: as text()
	(!s.is_null()).then(|| unsafe { CStr::from_ptr(s) })
}

/// The engine's component: its calls and its descriptor
#[derive(Clone, Copy)]
pub struct Component(pub &'static NscComponent);

impl Component {
	pub fn desc(&self) -> &'static NscDesc {
		// SAFETY: a component's descriptor is constant data of the module (nsc.h)
		unsafe { &*self.0.desc }
	}
	/// whether the descriptor is one this plugin reads (nsc.h's magic and ABI)
	pub fn valid(&self) -> bool {
		!self.0.desc.is_null() && self.desc().magic == NSC_MAGIC && self.desc().abi == NSC_ABI
	}
	pub fn params(&self) -> &'static [NscParam] {
		let d = self.desc();
		if d.num_params <= 0 || d.params.is_null() {
			return &[];
		}
		// SAFETY: num_params entries (nsc.h)
		unsafe { std::slice::from_raw_parts(d.params, d.num_params as usize) }
	}
	pub fn presets(&self) -> &'static [NscPreset] {
		let d = self.desc();
		if d.num_presets <= 0 || d.presets.is_null() {
			return &[];
		}
		// SAFETY: num_presets entries (nsc.h)
		unsafe { std::slice::from_raw_parts(d.presets, d.num_presets as usize) }
	}
	/// a parameter's index by its stable id; -1 for none
	pub fn param_index(&self, id: u32) -> i32 {
		// SAFETY: the component's call, no state
		unsafe { (self.0.param_index)(id) }
	}
}

/// One 64-byte aligned, zeroed region of an instance (nsc.h: hot, stream, bulk)
struct Region {
	ptr: *mut u8,
	layout: Layout,
}

impl Region {
	fn new(bytes: u32) -> Region {
		let n = (bytes as usize).div_ceil(64).max(1) * 64;
		let layout = Layout::from_size_align(n, 64).expect("a region's size");
		// SAFETY: a non-zero size
		let ptr = unsafe { alloc_zeroed(layout) };
		assert!(!ptr.is_null(), "out of memory");
		Region { ptr, layout }
	}
	fn get(&self) -> *mut c_void {
		self.ptr.cast()
	}
}

impl Drop for Region {
	fn drop(&mut self) {
		// SAFETY: allocated with this layout
		unsafe { dealloc(self.ptr, self.layout) }
	}
}

/// An instance of the component: its regions, and the component's calls on them
pub struct Instance {
	pub c: Component,
	state: Region,
	stream: Region,
	bulk: Region,
}

// SAFETY: the regions are the component's state, which the plugin calls from its threads by nsc.h's
// rules (the module's comment)
unsafe impl Send for Instance {}
// SAFETY: as Send
unsafe impl Sync for Instance {}

impl Instance {
	pub fn new(c: Component) -> Instance {
		let d = c.desc();
		Instance { c, state: Region::new(d.hot_bytes), stream: Region::new(d.stream_bytes), bulk: Region::new(d.bulk_bytes) }
	}
	fn s(&self) -> *mut c_void {
		self.state.get()
	}
	/// init() at a rate with nv voices: 0, or -1 for a configuration it can't run
	pub fn init(&self, rate: i32, voices: i32) -> i32 {
		let cfg = NscConfig { sample_rate: rate, control_hz: 0, voices };
		// SAFETY: the instance's regions, sized by the descriptor
		unsafe { (self.c.0.init)(self.s(), self.stream.get(), self.bulk.get(), &cfg) }
	}
	pub fn reset(&self) {
		// SAFETY: an initialized instance
		unsafe { (self.c.0.reset)(self.s()) }
	}
	pub fn mode(&self, which: i32, value: i32) -> i32 {
		// SAFETY: an initialized instance
		unsafe { (self.c.0.mode)(self.s(), which, value) }
	}
	/// one block of NSC_BLOCK frames into out (two channels; a mono engine fills the first)
	pub fn process(&self, events: &[NscEvent], out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; events.len() events; two buffers of NSC_BLOCK
		unsafe { (self.c.0.process)(self.s(), NSC_BLOCK as i32, events.as_ptr(), events.len() as i32, ptrs.as_ptr()) }
	}
	pub fn process_voices(&self, voices: &[NscVoice], g: &NscGlobals, out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; the voices the instance was initialized with
		unsafe { (self.c.0.process_voices)(self.s(), voices.as_ptr(), g, ptrs.as_ptr()) }
	}
	pub fn active_voices(&self) -> i32 {
		// SAFETY: an initialized instance (a read)
		unsafe { (self.c.0.active_voices)(self.s()) }
	}
	/// the note ids the component handed back since the last call, into ids: how many
	pub fn ended(&self, ids: &mut [i32]) -> i32 {
		// SAFETY: an initialized instance; ids.len() places
		unsafe { (self.c.0.ended)(self.s(), ids.as_mut_ptr(), ids.len() as i32) }
	}
	pub fn preset(&self) -> i32 {
		// SAFETY: an initialized instance (a read)
		unsafe { (self.c.0.preset)(self.s()) }
	}
	pub fn set_preset(&self, i: i32) {
		// SAFETY: an initialized instance
		unsafe { (self.c.0.set_preset)(self.s(), i) }
	}
	pub fn param(&self, i: i32) -> f32 {
		// SAFETY: an initialized instance (a read)
		unsafe { (self.c.0.param)(self.s(), i) }
	}
	pub fn set_param(&self, i: i32, v: f32) -> i32 {
		// SAFETY: an initialized instance
		unsafe { (self.c.0.set_param)(self.s(), i, v) }
	}
	/// a preset file (awva-preset/1) into the instance: 1 loaded, else not this engine's (nsc.h)
	pub fn load_preset(&self, json: &[u8]) -> i32 {
		// SAFETY: an initialized instance; json.len() bytes; no report
		unsafe { (self.c.0.load_preset)(self.s(), json.as_ptr().cast(), json.len() as u32, std::ptr::null_mut()) }
	}
	/// the sound as a preset file titled title: the bytes written into out (0: it didn't fit)
	pub fn save_preset(&self, title: &CStr, out: &mut [u8]) -> usize {
		// SAFETY: an initialized instance (a read); out.len() bytes
		unsafe { (self.c.0.save_preset)(self.s(), title.as_ptr(), out.as_mut_ptr().cast(), out.len() as u32) as usize }
	}
}
