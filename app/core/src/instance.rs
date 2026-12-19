// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// One engine instance, driven exactly as the plugins drive theirs: UMP events queued at absolute
// frames, a 32-frame block rendered when its first frame is due with every event of its frames (an
// event whose block was already rendered goes to the next block at its negative frame: a late event,
// nsc.h), at unity (awva's output is nominal +-1), subnormals flushed. So the app plays what the
// plugins play, sample for sample (render_equal checks it).
//
// Threads: made, initialised and set up on the UI thread; then push(), render() and the setters on
// the audio thread only (the component's audio-thread calls); param() on any thread (View).
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::c_void;

use crate::nsc::{Component, Config, Event, NSC_BLOCK, NSC_MODE_MONO, PresetReport, cstr};

/// the plugins' voices
pub const MAX_VOICES: i32 = 10;

/// a subnormal to zero (its sign kept)
#[inline]
pub fn flush(x: f32) -> f32 {
	if x != 0.0 && x.abs() < f32::MIN_POSITIVE { 0.0f32.copysign(x) } else { x }
}

/// a region: 64-byte aligned, zero-filled, at least 64 bytes
struct Region {
	p: *mut u8,
	layout: Layout,
}

impl Region {
	fn new(n: usize) -> Self {
		let n = ((n + 63) & !63).max(64);
		let layout = Layout::from_size_align(n, 64).expect("a region's layout");
		// SAFETY: a non-zero size
		let p = unsafe { alloc_zeroed(layout) };
		assert!(!p.is_null(), "out of memory");
		Self { p, layout }
	}
}

impl Drop for Region {
	fn drop(&mut self) {
		// SAFETY: allocated with this layout
		unsafe { dealloc(self.p, self.layout) }
	}
}

const QUEUE: usize = 4096;
const BLOCK_EVENTS: usize = 1024;

#[derive(Clone, Copy, Default)]
struct Ev {
	frame: u64,
	w: [u32; 4],
}

pub struct Instance {
	pub c: &'static Component,
	state: Region,
	stream: Region,
	bulk: Region,
	pub sr: i32,
	pub nv: i32,
	pub mono: bool,
	blocks: u64,
	pos: usize,
	buf: [[f32; NSC_BLOCK]; 2],
	queue: Vec<Ev>,
	head: usize,
	count: usize,
	block_ev: Vec<Event>,
}

// SAFETY: an instance moves from the UI thread to the audio thread whole (its regions with it)
unsafe impl Send for Instance {}

/// what the UI thread keeps of an instance the audio thread plays: the component and its state,
/// for the any-thread calls (param(), save_preset())
#[derive(Clone, Copy)]
pub struct View {
	pub c: &'static Component,
	state: *const c_void,
}

// SAFETY: param() and save_preset() are any-thread calls of the component (nsc.h)
unsafe impl Send for View {}

impl View {
	pub fn param(&self, i: i32) -> f32 {
		// SAFETY: an any-thread call on a live instance (the UI drops the view before the instance)
		unsafe { (self.c.param)(self.state, i) }
	}
	pub fn param_index(&self, name: &str) -> Option<i32> {
		self.c.params().iter().position(|p| cstr(p.name) == name).map(|i| i as i32)
	}
}

impl Instance {
	pub fn new(c: &'static Component) -> Box<Self> {
		let d = c.desc();
		Box::new(Self {
			c,
			state: Region::new(d.hot_bytes as usize),
			stream: Region::new(d.stream_bytes as usize),
			bulk: Region::new(d.bulk_bytes as usize),
			sr: 48000,
			nv: MAX_VOICES.min(d.max_voices),
			mono: false,
			blocks: 0,
			pos: NSC_BLOCK,
			buf: [[0.0; NSC_BLOCK]; 2],
			queue: vec![Ev::default(); QUEUE],
			head: 0,
			count: 0,
			block_ev: vec![Event::default(); BLOCK_EVENTS],
		})
	}

	pub fn state(&self) -> *mut c_void {
		self.state.p.cast()
	}
	pub fn view(&self) -> View {
		View { c: self.c, state: self.state.p.cast() }
	}

	/// the configuration the plugins run at: MIDI taken every block, nv voices
	fn init_at(&mut self, rate: i32) -> i32 {
		let cfg = Config { sample_rate: rate, control_hz: 0, voices: self.nv };
		// SAFETY: the instance's own regions, sized by its descriptor
		unsafe { (self.c.init)(self.state.p.cast(), self.stream.p.cast(), self.bulk.p.cast(), &cfg) }
	}
	/// (before any audio-thread call) false for a rate the engine doesn't take
	pub fn init(&mut self, rate: i32) -> bool {
		if self.init_at(rate) != 0 {
			return false;
		}
		self.sr = rate;
		self.clear();
		true
	}
	/// init at another rate, the preset, values and mono kept (as the plugin's activate())
	pub fn reinit(&mut self, rate: i32) -> bool {
		let preset = self.preset();
		let n = self.c.num_params();
		let values: Vec<f32> = (0..n).map(|i| self.param(i)).collect();
		if self.init_at(rate) != 0 {
			return false;
		}
		self.sr = rate;
		if preset >= 0 && preset < self.c.desc().num_presets {
			self.set_preset(preset);
		}
		if self.mono {
			self.mode(NSC_MODE_MONO, 1);
		}
		for (i, v) in values.iter().enumerate() {
			self.set_param(i as i32, *v);
		}
		self.clear();
		true
	}
	pub fn clear(&mut self) {
		self.blocks = 0;
		self.pos = NSC_BLOCK;
		self.head = 0;
		self.count = 0;
	}
	/// the queue emptied (panic)
	pub fn drop_events(&mut self) {
		self.count = 0;
	}
	/// the absolute frame the next sample out has
	pub fn frame(&self) -> u64 {
		self.blocks * NSC_BLOCK as u64 - (NSC_BLOCK - self.pos) as u64
	}

	/// an event at an absolute frame (events in time order); 4096 ahead of the audio: dropped
	pub fn push(&mut self, f: u64, w: &[u32; 4]) {
		if self.count == QUEUE {
			return;
		}
		let e = &mut self.queue[(self.head + self.count) % QUEUE];
		e.frame = f;
		e.w = *w;
		self.count += 1;
	}

	fn render_block(&mut self) {
		let b0 = self.blocks * NSC_BLOCK as u64;
		let mut n = 0;
		while self.count > 0 && n < BLOCK_EVENTS {
			let e = self.queue[self.head];
			if e.frame >= b0 + NSC_BLOCK as u64 {
				break;
			}
			self.block_ev[n] = Event { frame: (e.frame as i64 - b0 as i64) as i32, note_id: -1, words: e.w };
			n += 1;
			self.head = (self.head + 1) % QUEUE;
			self.count -= 1;
		}
		let out: [*mut f32; 2] = [self.buf[0].as_mut_ptr(), self.buf[1].as_mut_ptr()];
		// SAFETY: a block a call (as the plugins do), into the instance's own buffers
		unsafe { (self.c.process)(self.state.p.cast(), NSC_BLOCK as i32, self.block_ev.as_ptr(), n as i32, out.as_ptr()) };
		let mut ids = [0i32; 32];
		// SAFETY: the ended ids into a buffer of 32
		while unsafe { (self.c.ended)(self.state.p.cast(), ids.as_mut_ptr(), 32) } == 32 {}
		if self.c.desc().channels < 2 {
			self.buf[1] = self.buf[0];
		}
		self.blocks += 1;
		self.pos = 0;
	}

	pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) {
		for i in 0..l.len() {
			if self.pos == NSC_BLOCK {
				self.render_block();
			}
			l[i] = flush(self.buf[0][self.pos]);
			r[i] = flush(self.buf[1][self.pos]);
			self.pos += 1;
		}
	}

	// --- the component's calls on this instance --------------------------------------------------
	pub fn set_mono(&mut self, on: bool) {
		self.mono = on;
		self.mode(NSC_MODE_MONO, on as i32);
	}
	pub fn mode(&mut self, which: i32, value: i32) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.mode)(self.state.p.cast(), which, value) }
	}
	pub fn param(&self, i: i32) -> f32 {
		// SAFETY: the instance's state
		unsafe { (self.c.param)(self.state.p.cast(), i) }
	}
	pub fn set_param(&mut self, i: i32, v: f32) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.set_param)(self.state.p.cast(), i, v) }
	}
	pub fn preset(&self) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.preset)(self.state.p.cast()) }
	}
	pub fn set_preset(&mut self, i: i32) {
		// SAFETY: the instance's state
		unsafe { (self.c.set_preset)(self.state.p.cast(), i) }
	}
	pub fn reset(&mut self) {
		// SAFETY: the instance's state
		unsafe { (self.c.reset)(self.state.p.cast()) }
	}
	pub fn active_voices(&self) -> i32 {
		// SAFETY: the instance's state
		unsafe { (self.c.active_voices)(self.state.p.cast()) }
	}
	/// a preset's text loaded (awva-preset/1); Err(the component's reason) when refused
	pub fn load_preset(&mut self, text: &[u8]) -> Result<(), String> {
		let mut rep = PresetReport::default();
		// SAFETY: the text's bytes and length; the report filled by the component
		let r = unsafe { (self.c.load_preset)(self.state.p.cast(), text.as_ptr().cast(), text.len() as u32, &mut rep) };
		if r == 1 { Ok(()) } else { Err(if rep.error.is_null() { "refused".into() } else { cstr(rep.error).to_string() }) }
	}
	/// the current values as a preset titled title (awva-preset/1)
	pub fn save_preset(&self, title: &str) -> String {
		let t = std::ffi::CString::new(title.replace('\0', "")).expect("no NUL");
		let mut buf = vec![0u8; 16384];
		// SAFETY: the buffer and its capacity
		let n = unsafe { (self.c.save_preset)(self.state.p.cast(), t.as_ptr(), buf.as_mut_ptr().cast(), buf.len() as u32) };
		buf.truncate(n as usize);
		String::from_utf8_lossy(&buf).into_owned()
	}
	pub fn param_index(&self, name: &str) -> Option<i32> {
		self.view().param_index(name)
	}
}
