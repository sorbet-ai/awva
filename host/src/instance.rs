// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An instance of a component: its three regions (nsc.h: hot, stream, bulk; 64-byte aligned,
//! zeroed), and the component's calls on them.
//!
//! Threads, as nsc.h has them: the audio thread renders and applies values (the component's calls
//! on a `void*` state); any thread reads them at any time (its calls on a `const void*` state:
//! param(), preset(), active_voices(), save_preset(), which the component makes safe), and applies
//! them while no audio thread plays the instance. The calls take `&self`: the host keeps to those
//! rules.
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::{CString, c_void};

use awva_component::abi::{NSC_BLOCK, NSC_MODE_MONO, NscConfig, NscEvent, NscGlobals, NscPresetReport, NscVoice};

use crate::component::{Component, text};

/// One 64-byte aligned, zeroed region (at least 64 bytes)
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

// SAFETY: the regions are the component's state, called from the host's threads by nsc.h's rules
// (the module's comment)
unsafe impl Send for Instance {}
// SAFETY: as Send
unsafe impl Sync for Instance {}

/// the most a preset file of an instance may be
const MAX_PRESET: usize = 1 << 20;

/// What loading a preset file did (nsc_preset_report), its values set
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetLoad {
	/// its schema hash the engine's, every value as it has it, nothing skipped or missing
	pub exact: bool,
	/// values out of their range, clamped (steps rounded)
	pub clamped: i32,
	/// parameters the engine doesn't have, ignored
	pub skipped: i32,
	/// parameters the file doesn't name: their values after init()
	pub missing: i32,
}

impl Instance {
	pub fn new(c: Component) -> Instance {
		let d = c.desc();
		Instance { c, state: Region::new(d.hot_bytes), stream: Region::new(d.stream_bytes), bulk: Region::new(d.bulk_bytes) }
	}
	fn s(&self) -> *mut c_void {
		self.state.get()
	}
	/// what another thread keeps of the instance, for its any-thread reads
	pub fn view(&self) -> View {
		View { c: self.c, state: self.s() }
	}

	/// init() at a rate with that many voices, MIDI taken every block: false for a configuration it
	/// doesn't run
	pub fn init(&self, rate: i32, voices: i32) -> bool {
		self.init_at(rate, voices, 0)
	}
	/// init() with MIDI taken at a control rate, Hz (nsc_config control_hz: an embedded host's scan,
	/// e.g. 500; 0 every block)
	pub fn init_at(&self, rate: i32, voices: i32, control_hz: i32) -> bool {
		let cfg = NscConfig { sample_rate: rate, control_hz, voices };
		// SAFETY: the instance's regions, sized by the descriptor
		unsafe { (self.c.table().init)(self.s(), self.stream.get(), self.bulk.get(), &cfg) == 0 }
	}
	/// init() at another rate, the preset, the values and mono kept (nsc.h: init again at a new rate)
	pub fn reinit(&self, rate: i32, voices: i32, mono: bool) -> bool {
		let preset = self.preset();
		let values = self.values();
		if !self.init(rate, voices) {
			return false;
		}
		if preset >= 0 && preset < self.c.desc().num_presets {
			self.set_preset(preset);
		}
		self.set_mono(mono);
		for (i, v) in values.into_iter().enumerate() {
			self.set_param(i, v);
		}
		true
	}
	pub fn reset(&self) {
		// SAFETY: an initialized instance
		unsafe { (self.c.table().reset)(self.s()) }
	}
	pub fn mode(&self, which: i32, value: i32) -> i32 {
		// SAFETY: an initialized instance
		unsafe { (self.c.table().mode)(self.s(), which, value) }
	}
	pub fn set_mono(&self, on: bool) {
		self.mode(NSC_MODE_MONO, on as i32);
	}
	/// one block of NSC_BLOCK frames into out (a mono engine on both channels)
	pub fn process(&self, events: &[NscEvent], out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; events.len() events; two buffers of NSC_BLOCK
		unsafe { (self.c.table().process)(self.s(), NSC_BLOCK as i32, events.as_ptr(), events.len() as i32, ptrs.as_ptr()) }
		self.mono_to_both(out);
	}
	/// one block from the voices' controls (nsc.h's embedded profile; the instance's voices of them)
	pub fn process_voices(&self, voices: &[NscVoice], g: &NscGlobals, out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; the voices it was initialized with
		unsafe { (self.c.table().process_voices)(self.s(), voices.as_ptr(), g, ptrs.as_ptr()) }
		self.mono_to_both(out);
	}
	fn mono_to_both(&self, out: &mut [[f32; NSC_BLOCK]; 2]) {
		if self.c.desc().channels < 2 {
			out[1] = out[0];
		}
	}
	pub fn active_voices(&self) -> i32 {
		self.view().active_voices()
	}
	/// the voices init() set
	pub fn voices(&self) -> i32 {
		self.view().voices()
	}
	/// the note ids the component handed back since the last call, into ids: how many
	pub fn ended(&self, ids: &mut [i32]) -> usize {
		// SAFETY: an initialized instance; ids.len() places
		unsafe { (self.c.table().ended)(self.s(), ids.as_mut_ptr(), ids.len() as i32) }.max(0) as usize
	}
	pub fn preset(&self) -> i32 {
		self.view().preset()
	}
	pub fn set_preset(&self, i: i32) {
		// SAFETY: an initialized instance
		unsafe { (self.c.table().set_preset)(self.s(), i) }
	}
	pub fn param(&self, i: usize) -> f32 {
		self.view().param(i)
	}
	/// false: not taken (NaN, or an index out of range)
	pub fn set_param(&self, i: usize, v: f32) -> bool {
		// SAFETY: an initialized instance (an index out of range is refused by the component)
		unsafe { (self.c.table().set_param)(self.s(), i as i32, v) == 1 }
	}
	/// every parameter's value, by index
	pub fn values(&self) -> Vec<f32> {
		(0..self.c.params().len()).map(|i| self.param(i)).collect()
	}
	/// a preset file (awva-preset/1) into the instance, by its parameters' names: what didn't apply
	/// as written; Err: why the component refused it (nothing changed)
	pub fn load_preset(&self, json: &[u8]) -> Result<PresetLoad, String> {
		let mut rep = NscPresetReport { loaded: 0, exact: 0, clamped: 0, skipped: 0, missing: 0, error: std::ptr::null() };
		// SAFETY: an initialized instance; json.len() bytes; the report filled by the component
		let r = unsafe { (self.c.table().load_preset)(self.s(), json.as_ptr().cast(), json.len() as u32, &mut rep) };
		if r != 1 {
			return Err(Some(text(rep.error)).filter(|e| !e.is_empty()).unwrap_or("not this engine's preset").into());
		}
		Ok(PresetLoad { exact: rep.exact == 1, clamped: rep.clamped, skipped: rep.skipped, missing: rep.missing })
	}
	/// every engine parameter's value at once (output not among them), as a preset file's resolved
	/// values (nsc.h load_values: a host that reads preset files itself); false: a wrong count
	pub fn load_values(&self, values: &[f32]) -> bool {
		// SAFETY: an initialized instance; values.len() values
		unsafe { (self.c.table().load_values)(self.s(), values.as_ptr(), values.len() as i32) == 1 }
	}
	/// the sound as a preset file (awva-preset/1) titled title
	pub fn save_preset(&self, title: &str) -> Vec<u8> {
		self.view().save_preset(title)
	}
}

/// What another thread keeps of an instance an audio thread plays: the component and the state, for
/// the any-thread reads (nsc.h). The host drops it before the instance.
#[derive(Clone, Copy)]
pub struct View {
	pub c: Component,
	state: *const c_void,
}

// SAFETY: the component's any-thread calls (nsc.h) on an instance that outlives the view
unsafe impl Send for View {}

impl View {
	pub fn param(&self, i: usize) -> f32 {
		// SAFETY: an any-thread read of a live instance (an index out of range reads 0)
		unsafe { (self.c.table().param)(self.state, i as i32) }
	}
	pub fn preset(&self) -> i32 {
		// SAFETY: an any-thread read of a live instance
		unsafe { (self.c.table().preset)(self.state) }
	}
	pub fn active_voices(&self) -> i32 {
		// SAFETY: an any-thread read of a live instance
		unsafe { (self.c.table().active_voices)(self.state) }
	}
	pub fn voices(&self) -> i32 {
		// SAFETY: an any-thread read of a live instance
		unsafe { (self.c.table().voices)(self.state) }
	}
	/// the sound as a preset file (awva-preset/1) titled title (NULs dropped)
	pub fn save_preset(&self, title: &str) -> Vec<u8> {
		let title = CString::new(title.replace('\0', "")).expect("no NUL");
		let mut out = vec![0u8; 16 << 10];
		loop {
			// SAFETY: an any-thread read of a live instance; out.len() bytes
			let n = unsafe { (self.c.table().save_preset)(self.state, title.as_ptr(), out.as_mut_ptr().cast(), out.len() as u32) };
			if n > 0 || out.len() >= MAX_PRESET {
				out.truncate(n as usize);
				return out;
			}
			out.resize(out.len() * 2, 0); // (0: it didn't fit)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_preset_file_saved_loads_back_and_another_is_refused() {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		let (a, b) = (Instance::new(c), Instance::new(c));
		assert!(a.init(48000, 10) && b.init(48000, 10));
		a.set_preset(c.presets().len() as i32 - 1);
		let file = a.save_preset("the last");
		assert!(file.starts_with(b"{") && file.ends_with(b"}\n") || file.ends_with(b"}"));
		assert_eq!(b.load_preset(&file), Ok(PresetLoad { exact: true, clamped: 0, skipped: 0, missing: 0 }));
		assert_eq!(a.values(), b.values());
		assert!(b.load_preset(b"{\"format\": \"awva-preset/1\", \"engine\": \"another\"}").is_err());
	}

	#[test]
	fn reinit_keeps_the_preset_and_the_values() {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		let a = Instance::new(c);
		assert!(a.init(48000, 10));
		a.set_preset(1);
		a.set_param(0, c.params()[0].min);
		let before = a.values();
		assert!(a.reinit(44100, 10, false));
		assert_eq!((a.preset(), a.values()), (1, before));
	}
}
