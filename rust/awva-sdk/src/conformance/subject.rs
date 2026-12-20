// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component under test: an instance in the checks' own regions (regions.rs: each between
//! guards), and its calls, the raw table (nsc.h) on purpose.
use std::ffi::{CString, c_void};

use awva_component::abi::{NSC_BLOCK, NscConfig, NscEvent, NscGlobals, NscPresetReport, NscVoice};
use awva_host::Component;

use crate::regions::Guarded;

/// The output of one call: the component's channels, `frames` each, one after the other
pub struct Out {
	pub buf: Vec<f32>,
	frames: usize,
	ptrs: Vec<*mut f32>,
}

impl Out {
	pub fn new(channels: usize, frames: usize) -> Out {
		Out { buf: vec![0.0; channels * frames], frames, ptrs: vec![std::ptr::null_mut(); channels] }
	}
	/// the channels' pointers, as process() takes them
	fn channels(&mut self) -> *const *mut f32 {
		let base = self.buf.as_mut_ptr();
		for (c, p) in self.ptrs.iter_mut().enumerate() {
			// SAFETY: c < channels: inside buf
			*p = unsafe { base.add(c * self.frames) };
		}
		self.ptrs.as_ptr()
	}
	/// channel c's first n frames
	pub fn channel(&self, c: usize, n: usize) -> &[f32] {
		&self.buf[c * self.frames..c * self.frames + n]
	}
}

/// An instance of the component in guarded regions, and the configuration it was last initialised with
pub struct Subject {
	pub c: Component,
	regions: [Guarded; 3],
	pub config: NscConfig,
}

impl Subject {
	pub fn new(c: Component) -> Subject {
		let d = c.desc();
		Subject {
			c,
			regions: [Guarded::new(d.hot_bytes), Guarded::new(d.stream_bytes), Guarded::new(d.bulk_bytes)],
			config: NscConfig { sample_rate: 0, control_hz: 0, voices: 0 },
		}
	}
	/// the output's channels (at least one)
	pub fn channels(&self) -> usize {
		self.c.desc().channels.max(1) as usize
	}
	fn state(&mut self) -> *mut c_void {
		self.regions[0].ptr()
	}
	fn read(&self) -> *const c_void {
		self.regions[0].ptr()
	}
	pub fn guards_intact(&self) -> bool {
		self.regions.iter().all(Guarded::intact)
	}

	/// init(): 0, or -1 for a configuration it can't run
	pub fn init(&mut self, sample_rate: i32, voices: i32, control_hz: i32) -> i32 {
		self.config = NscConfig { sample_rate, control_hz, voices };
		let [s, t, b] = &self.regions;
		// SAFETY: the regions the descriptor asks for, the configuration for the call
		unsafe { (self.c.table().init)(s.ptr(), t.ptr(), b.ptr(), &self.config) }
	}
	pub fn reset(&mut self) {
		// SAFETY: the instance's state
		unsafe { (self.c.table().reset)(self.state()) }
	}
	pub fn mode(&mut self, which: i32, value: i32) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.table().mode)(self.state(), which, value) }
	}
	/// frames of output into out (at most its frames), with events at their frames in the call
	pub fn process(&mut self, frames: usize, events: &[NscEvent], out: &mut Out) {
		assert!(frames <= out.frames, "a call's frames fit its output");
		let o = out.channels();
		// SAFETY: the instance's state; events.len() events; the component's channels of `frames`
		unsafe { (self.c.table().process)(self.state(), frames as i32, events.as_ptr(), events.len() as i32, o) }
	}
	/// one block (NSC_BLOCK frames) from the voices' controls (its voices of them)
	pub fn process_voices(&mut self, voices: &[NscVoice], g: &NscGlobals, out: &mut Out) {
		assert!(out.frames == NSC_BLOCK && voices.len() >= self.config.voices as usize, "a block, a control for every voice");
		let o = out.channels();
		// SAFETY: the instance's state; its voices' controls; the component's channels of a block
		unsafe { (self.c.table().process_voices)(self.state(), voices.as_ptr(), g, o) }
	}
	pub fn active_voices(&self) -> i32 {
		// SAFETY: a read of the instance's state
		unsafe { (self.c.table().active_voices)(self.read()) }
	}
	/// ended() into ids: how many it wrote
	pub fn ended(&mut self, ids: &mut [i32]) -> usize {
		// SAFETY: the instance's state; ids.len() places
		let n = unsafe { (self.c.table().ended)(self.state(), ids.as_mut_ptr(), ids.len() as i32) };
		n.clamp(0, ids.len() as i32) as usize
	}
	pub fn preset(&self) -> i32 {
		// SAFETY: a read of the instance's state
		unsafe { (self.c.table().preset)(self.read()) }
	}
	pub fn set_preset(&mut self, i: i32) {
		// SAFETY: the instance's state
		unsafe { (self.c.table().set_preset)(self.state(), i) }
	}
	pub fn param(&self, i: i32) -> f32 {
		// SAFETY: a read of the instance's state
		unsafe { (self.c.table().param)(self.read(), i) }
	}
	/// set_param(): 1 taken, 0 refused
	pub fn set_param(&mut self, i: i32, v: f32) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.table().set_param)(self.state(), i, v) }
	}
	/// every parameter's value, by index
	pub fn values(&self) -> Vec<f32> {
		(0..self.c.desc().num_params).map(|i| self.param(i)).collect()
	}
	/// load_preset() of text (None: a NULL text of length 0), its report
	pub fn load_preset(&mut self, json: Option<&[u8]>) -> (i32, NscPresetReport) {
		let mut rep = NscPresetReport { loaded: 0, exact: 0, clamped: 0, skipped: 0, missing: 0, error: std::ptr::null() };
		let (p, n) = json.map_or((std::ptr::null(), 0), |j| (j.as_ptr(), j.len() as u32));
		// SAFETY: the instance's state; n bytes of text (or NULL, 0); the report
		let r = unsafe { (self.c.table().load_preset)(self.state(), p.cast(), n, &mut rep) };
		(r, rep)
	}
	/// save_preset() into capacity bytes: its length and the bytes written up to it
	pub fn save_preset(&self, title: &str, capacity: usize) -> (u32, Vec<u8>) {
		let title = CString::new(title).expect("a title without NUL");
		let mut out = vec![0u8; capacity];
		// SAFETY: a read of the instance's state; capacity bytes
		let n = unsafe { (self.c.table().save_preset)(self.read(), title.as_ptr(), out.as_mut_ptr().cast(), capacity as u32) };
		out.truncate(capacity.min(n as usize + 1)); // (its NUL kept, for the check of it)
		(n, out)
	}
	/// load_values() of values, said to be count of them
	pub fn load_values(&mut self, values: &[f32], count: i32) -> i32 {
		assert!(count as usize <= values.len(), "count values given");
		// SAFETY: the instance's state; count values
		unsafe { (self.c.table().load_values)(self.state(), values.as_ptr(), count) }
	}
}
