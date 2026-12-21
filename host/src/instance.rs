// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An instance of a component: its three regions (nsc.h: hot, stream, bulk; 64-byte aligned,
//! zeroed), and the component's calls on them.
//!
//! Threads, as nsc.h has them, held by the types: the calls on a `void*` state (init, process,
//! set_param, load_preset ...) are one thread's at a time, so they take `&mut Instance`: its owner
//! plays it (it may move between threads, as a plugin's moves to its audio thread while active).
//! The calls on a `const void*` state (param, preset, active_voices, save_preset) are safe from any
//! thread at any time: `&Instance` makes them, and so does a View, which another thread keeps (it
//! shares the regions: they live until the instance and its last view are gone).
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::ffi::{CString, c_void};
use std::fmt;
use std::sync::Arc;

use awva_component::abi::{NSC_BLOCK, NSC_MODE_MONO, NscConfig, NscEvent, NscGlobals, NscPresetReport, NscVoice};
use awva_component::preset;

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

/// The component and its regions, shared by an instance and its views
struct Regions {
	c: Component,
	state: Region,
	stream: Region,
	bulk: Region,
}

// SAFETY: nothing of it is reached but through an Instance (the `void*` calls take `&mut`: one
// thread at a time) and the reads (`&Instance`, a View: the `const void*` calls, safe from any
// thread at any time: nsc.h)
unsafe impl Send for Regions {}
// SAFETY: as Send
unsafe impl Sync for Regions {}

/// Why a component refused an init
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitError {
	/// a sample rate outside the component's min_rate ..= max_rate
	Rate { rate: i32, min: i32, max: i32 },
	/// a voice count outside 1 ..= the component's max_voices
	Voices { voices: i32, max: i32 },
	/// a configuration the descriptor allows, refused by the component
	Refused,
}

impl fmt::Display for InitError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match *self {
			InitError::Rate { rate, min, max } => write!(f, "the engine runs at {min} to {max} Hz, not {rate} Hz"),
			InitError::Voices { voices, max } => write!(f, "the engine plays 1 to {max} voices, not {voices}"),
			InitError::Refused => f.write_str("the engine refused its configuration"),
		}
	}
}

impl std::error::Error for InitError {}

/// Why a component refused a preset file, in its report's words (nsc.h: the format error, or
/// another engine's preset)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetError {
	/// not an awva-preset/1 file (awva-component's reader's error)
	Format(preset::Error),
	/// a preset of another engine
	AnotherEngine,
	/// refused in other words (an embedded component takes no preset file), or none ("")
	Refused(&'static str),
}

impl PresetError {
	/// the report's error text
	fn of(text: &'static str) -> PresetError {
		use preset::Error as E;
		let errors = [E::Syntax, E::TooLong, E::NoFormat, E::NoEngine, E::BadHash, E::BadValue];
		let format = errors.into_iter().find(|&e| preset::error_name(e).to_bytes() == text.as_bytes());
		match format {
			Some(e) => PresetError::Format(e),
			None if text == "another engine's preset" => PresetError::AnotherEngine,
			None => PresetError::Refused(text),
		}
	}
}

impl fmt::Display for PresetError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match *self {
			PresetError::Format(e) => f.write_str(preset::error_name(e).to_str().unwrap_or("not a preset file")),
			PresetError::AnotherEngine => f.write_str("another engine's preset"),
			PresetError::Refused("") => f.write_str("not this engine's preset"),
			PresetError::Refused(why) => f.write_str(why),
		}
	}
}

impl std::error::Error for PresetError {}

/// An instance of the component, initialized. Two threads can't play it at once:
/// ```compile_fail,E0499
/// # use awva_host::{Component, Instance};
/// let c = Component::new(&awva_va::awva_va_full).unwrap();
/// let mut inst = Instance::new(c, 48000, 10).unwrap();
/// std::thread::scope(|s| {
///     s.spawn(|| inst.reset());
///     s.spawn(|| inst.reset());
/// });
/// ```
/// Another thread reads it through a View.
pub struct Instance {
	r: Arc<Regions>,
	mono: bool,
	control_hz: i32,
}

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
	/// an instance initialized at a rate with that many voices, MIDI taken every block
	pub fn new(c: Component, rate: i32, voices: i32) -> Result<Instance, InitError> {
		Instance::new_at(c, rate, voices, 0)
	}
	/// an instance initialized with MIDI taken at a control rate, Hz (init_at)
	pub fn new_at(c: Component, rate: i32, voices: i32, control_hz: i32) -> Result<Instance, InitError> {
		let d = c.desc();
		let r = Regions { c, state: Region::new(d.hot_bytes), stream: Region::new(d.stream_bytes), bulk: Region::new(d.bulk_bytes) };
		let mut inst = Instance { r: Arc::new(r), mono: false, control_hz };
		inst.init_at(rate, voices, control_hz)?;
		Ok(inst)
	}
	pub fn c(&self) -> Component {
		self.r.c
	}
	fn s(&mut self) -> *mut c_void {
		self.r.state.get()
	}
	/// the any-thread reads of the instance, for another thread (they keep its state alive)
	pub fn view(&self) -> View {
		View { r: self.r.clone() }
	}

	/// init() again, at a rate with that many voices: the instance as new (polyphonic). Refused:
	/// nothing changed
	pub fn init(&mut self, rate: i32, voices: i32) -> Result<(), InitError> {
		self.init_at(rate, voices, 0)
	}
	/// init() with MIDI taken at a control rate, Hz (nsc_config control_hz: an embedded host's scan,
	/// e.g. 500; 0 every block)
	pub fn init_at(&mut self, rate: i32, voices: i32, control_hz: i32) -> Result<(), InitError> {
		let d = self.c().desc();
		if rate < d.min_rate || rate > d.max_rate {
			return Err(InitError::Rate { rate, min: d.min_rate, max: d.max_rate });
		}
		if voices < 1 || voices > d.max_voices {
			return Err(InitError::Voices { voices, max: d.max_voices });
		}
		let cfg = NscConfig { sample_rate: rate, control_hz, voices };
		let (stream, bulk) = (self.r.stream.get(), self.r.bulk.get());
		// SAFETY: the instance's regions, sized by the descriptor
		if unsafe { (self.c().table().init)(self.s(), stream, bulk, &cfg) } != 0 {
			return Err(InitError::Refused);
		}
		self.mono = false;
		self.control_hz = control_hz;
		Ok(())
	}
	/// init() at another rate, the sound kept (nsc.h: init again at a new rate): the factory
	/// preset, else the preset file it is (its heroes with it), then every value, mono and the control rate
	pub fn reinit(&mut self, rate: i32, voices: i32) -> Result<(), InitError> {
		let (preset, values, mono) = (self.preset(), self.values(), self.mono);
		let file = (preset < 0).then(|| self.save_preset(""));
		self.init_at(rate, voices, self.control_hz)?;
		match file {
			Some(f) => {
				let _ = self.load_preset(&f); // (an embedded component takes none: the values below)
			}
			None => self.set_preset(preset),
		}
		self.set_mono(mono);
		for (i, v) in values.into_iter().enumerate() {
			self.set_param(i, v);
		}
		Ok(())
	}
	pub fn reset(&mut self) {
		// SAFETY: an initialized instance
		unsafe { (self.c().table().reset)(self.s()) }
	}
	/// nsc.h's mode(): 1 done, 0 not supported
	pub fn mode(&mut self, which: i32, value: i32) -> i32 {
		// SAFETY: an initialized instance
		let result = unsafe { (self.c().table().mode)(self.s(), which, value) };
		if result == 1 && which == NSC_MODE_MONO {
			self.mono = value != 0;
		}
		result
	}
	/// false: the component has no mono (NSC_MODE_MONO not taken)
	pub fn set_mono(&mut self, on: bool) -> bool {
		self.mode(NSC_MODE_MONO, on as i32) == 1
	}
	pub fn mono(&self) -> bool {
		self.mono
	}
	/// one block of NSC_BLOCK frames into out (a mono engine on both channels)
	pub fn process(&mut self, events: &[NscEvent], out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; events.len() events; two buffers of NSC_BLOCK
		unsafe { (self.c().table().process)(self.s(), NSC_BLOCK as i32, events.as_ptr(), events.len() as i32, ptrs.as_ptr()) }
		self.mono_to_both(out);
	}
	/// one block from the voices' controls (nsc.h's embedded profile; the instance's voices of them)
	pub fn process_voices(&mut self, voices: &[NscVoice], g: &NscGlobals, out: &mut [[f32; NSC_BLOCK]; 2]) {
		let [l, r] = out;
		let ptrs = [l.as_mut_ptr(), r.as_mut_ptr()];
		// SAFETY: an initialized instance; the voices it was initialized with
		unsafe { (self.c().table().process_voices)(self.s(), voices.as_ptr(), g, ptrs.as_ptr()) }
		self.mono_to_both(out);
	}
	fn mono_to_both(&self, out: &mut [[f32; NSC_BLOCK]; 2]) {
		if self.c().desc().channels < 2 {
			out[1] = out[0];
		}
	}
	/// the note ids the component handed back since the last call, into ids: how many (at most
	/// ids.len(), whatever the component answers)
	pub fn ended(&mut self, ids: &mut [i32]) -> usize {
		// SAFETY: an initialized instance; ids.len() places
		let n = unsafe { (self.c().table().ended)(self.s(), ids.as_mut_ptr(), ids.len() as i32) };
		(n.max(0) as usize).min(ids.len())
	}
	/// every note id the component hands back since the last process(), to each: ended() again
	/// while it fills the list (nsc.h), but no more ids than a process() can end (2 max_events +
	/// max_note_ids, the component's ENDED), so a component that always fills it can't hang the
	/// audio thread
	pub fn ended_all(&mut self, mut each: impl FnMut(i32)) {
		let d = self.c().desc();
		let most = 2 * d.max_events.max(0) as usize + d.max_note_ids.max(0) as usize;
		let mut ids = [0i32; 32];
		let mut seen = 0;
		loop {
			let got = self.ended(&mut ids);
			ids[..got].iter().for_each(|&id| each(id));
			seen += got;
			if got < ids.len() || seen >= most {
				return;
			}
		}
	}
	/// a factory preset (one out of range: refused by the component)
	pub fn set_preset(&mut self, i: i32) {
		// SAFETY: an initialized instance
		unsafe { (self.c().table().set_preset)(self.s(), i) }
	}
	/// false: not taken (NaN, or an index out of range)
	pub fn set_param(&mut self, i: usize, v: f32) -> bool {
		// SAFETY: an initialized instance (an index out of range is refused by the component)
		unsafe { (self.c().table().set_param)(self.s(), i as i32, v) == 1 }
	}
	/// a preset file (awva-preset/1) into the instance, by its parameters' names: what didn't apply
	/// as written; Err: why the component refused it (nothing changed)
	pub fn load_preset(&mut self, json: &[u8]) -> Result<PresetLoad, PresetError> {
		let mut rep = NscPresetReport { loaded: 0, exact: 0, clamped: 0, skipped: 0, missing: 0, error: std::ptr::null() };
		// SAFETY: an initialized instance; json.len() bytes; the report filled by the component
		let r = unsafe { (self.c().table().load_preset)(self.s(), json.as_ptr().cast(), json.len() as u32, &mut rep) };
		if r != 1 {
			return Err(PresetError::of(text(rep.error)));
		}
		Ok(PresetLoad { exact: rep.exact == 1, clamped: rep.clamped, skipped: rep.skipped, missing: rep.missing })
	}
	/// every engine parameter's value at once (output not among them), as a preset file's resolved
	/// values (nsc.h load_values: a host that reads preset files itself); false: a wrong count
	pub fn load_values(&mut self, values: &[f32]) -> bool {
		// SAFETY: an initialized instance; values.len() values
		unsafe { (self.c().table().load_values)(self.s(), values.as_ptr(), values.len() as i32) == 1 }
	}

	// the reads (a View's, made here too)
	fn read(&self) -> Read<'_> {
		Read(&self.r)
	}
	pub fn active_voices(&self) -> i32 {
		self.read().active_voices()
	}
	/// the voices init() set
	pub fn voices(&self) -> i32 {
		self.read().voices()
	}
	pub fn preset(&self) -> i32 {
		self.read().preset()
	}
	pub fn param(&self, i: usize) -> f32 {
		self.read().param(i)
	}
	/// every parameter's value, by index
	pub fn values(&self) -> Vec<f32> {
		self.read().values()
	}
	/// the sound as a preset file (awva-preset/1) titled title (NULs dropped)
	pub fn save_preset(&self, title: &str) -> Vec<u8> {
		self.read().save_preset(title)
	}
}

/// The any-thread reads of an instance (nsc.h's calls on a `const void*` state), for another thread
/// than the one playing it: it keeps the instance's state alive. It reads what the instance's calls
/// last published.
#[derive(Clone)]
pub struct View {
	r: Arc<Regions>,
}

impl View {
	pub fn c(&self) -> Component {
		self.r.c
	}
	fn read(&self) -> Read<'_> {
		Read(&self.r)
	}
	pub fn active_voices(&self) -> i32 {
		self.read().active_voices()
	}
	/// the voices init() set
	pub fn voices(&self) -> i32 {
		self.read().voices()
	}
	pub fn preset(&self) -> i32 {
		self.read().preset()
	}
	pub fn param(&self, i: usize) -> f32 {
		self.read().param(i)
	}
	/// every parameter's value, by index
	pub fn values(&self) -> Vec<f32> {
		self.read().values()
	}
	/// the sound as a preset file (awva-preset/1) titled title (NULs dropped)
	pub fn save_preset(&self, title: &str) -> Vec<u8> {
		self.read().save_preset(title)
	}
}

/// the `const void*` calls, on live regions
struct Read<'a>(&'a Regions);

impl Read<'_> {
	fn s(&self) -> *const c_void {
		self.0.state.get()
	}
	fn active_voices(&self) -> i32 {
		// SAFETY: an any-thread read of an initialized instance
		unsafe { (self.0.c.table().active_voices)(self.s()) }
	}
	fn voices(&self) -> i32 {
		// SAFETY: an any-thread read of an initialized instance
		unsafe { (self.0.c.table().voices)(self.s()) }
	}
	fn preset(&self) -> i32 {
		// SAFETY: an any-thread read of an initialized instance
		unsafe { (self.0.c.table().preset)(self.s()) }
	}
	fn param(&self, i: usize) -> f32 {
		// SAFETY: an any-thread read of an initialized instance (an index out of range reads 0)
		unsafe { (self.0.c.table().param)(self.s(), i as i32) }
	}
	fn values(&self) -> Vec<f32> {
		(0..self.0.c.params().len()).map(|i| self.param(i)).collect()
	}
	fn save_preset(&self, title: &str) -> Vec<u8> {
		let title = CString::new(title.replace('\0', "")).expect("no NUL");
		let mut out = vec![0u8; 16 << 10];
		loop {
			// SAFETY: an any-thread read of an initialized instance; out.len() bytes
			let n = unsafe { (self.0.c.table().save_preset)(self.s(), title.as_ptr(), out.as_mut_ptr().cast(), out.len() as u32) };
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

	fn va() -> Component {
		Component::new(&awva_va::awva_va_full).expect("va")
	}

	#[test]
	fn a_preset_file_saved_loads_back_and_another_is_refused() {
		let c = va();
		let (mut a, mut b) = (Instance::new(c, 48000, 10).expect("va"), Instance::new(c, 48000, 10).expect("va"));
		a.set_preset(c.presets().len() as i32 - 1);
		let file = a.save_preset("the last");
		assert!(file.starts_with(b"{") && file.ends_with(b"}\n") || file.ends_with(b"}"));
		assert_eq!(b.load_preset(&file), Ok(PresetLoad { exact: true, clamped: 0, skipped: 0, missing: 0 }));
		assert_eq!(a.values(), b.values());
		let other = b.load_preset(b"{\"format\": \"awva-preset/1\", \"engine\": {\"id\": \"another\"}, \"params\": {}}");
		assert_eq!(other, Err(PresetError::AnotherEngine));
		assert_eq!(b.load_preset(b"{\"format\": \"awva-preset/1\""), Err(PresetError::Format(preset::Error::Syntax)));
		assert_eq!(other.map_err(|e| e.to_string()), Err("another engine's preset".into()));
	}

	#[test]
	fn reinit_keeps_the_preset_the_values_and_mono() {
		let c = va();
		let mut a = Instance::new(c, 48000, 10).expect("va");
		a.set_preset(1);
		a.set_param(0, c.params()[0].min);
		a.set_mono(true);
		let before = a.values();
		a.reinit(44100, 10).expect("44.1 kHz");
		assert_eq!((a.preset(), a.values(), a.mono()), (1, before, true));
	}

	#[test]
	fn mono_tracks_the_accepted_mode_and_reinit_keeps_the_control_rate() {
		let mut a = Instance::new_at(va(), 48000, 10, 500).expect("va");
		assert_eq!(a.mode(NSC_MODE_MONO, 1), 1);
		assert!(a.mono());
		a.reinit(44100, 10).expect("44.1 kHz");
		assert!(a.mono());
		assert_eq!(a.control_hz, 500);
		assert_eq!(a.mode(NSC_MODE_MONO, 0), 1);
		assert!(!a.mono());
		let embedded = Component::new(&awva_va::awva_va_embedded).expect("embedded va");
		let mut e = Instance::new(embedded, 48000, 10).expect("48 kHz");
		assert!(!e.set_mono(true));
		assert!(!e.mono());
	}

	#[test]
	fn reinit_keeps_a_preset_files_heroes() {
		// (finding abi-2) a preset file's sound, heroes and all, through init at another rate
		let c = va();
		let mut a = Instance::new(c, 48000, 10).expect("va");
		let mut j: serde_json::Value = serde_json::from_slice(&a.save_preset("mine")).expect("a preset file");
		j["heroes"] = serde_json::json!(["drift", "sub"]);
		a.load_preset(&serde_json::to_vec(&j).expect("json")).expect("loads");
		let before = a.save_preset("mine");
		a.reinit(44100, 10).expect("44.1 kHz");
		assert_eq!(a.save_preset("mine"), before);
	}

	#[test]
	fn an_init_refused_says_why() {
		let c = va();
		let d = c.desc();
		let e = Instance::new(c, d.max_rate + 1, 10).err();
		assert_eq!(e, Some(InitError::Rate { rate: d.max_rate + 1, min: d.min_rate, max: d.max_rate }));
		assert_eq!(Instance::new(c, 48000, 0).err(), Some(InitError::Voices { voices: 0, max: d.max_voices }));
		let mut a = Instance::new(c, 48000, 10).expect("va");
		a.set_preset(2);
		assert!(a.reinit(1, 10).is_err());
		assert_eq!(a.preset(), 2, "refused: nothing changed");
		assert_eq!(
			e.map(|e| e.to_string()),
			Some(format!("the engine runs at {} to {} Hz, not {} Hz", d.min_rate, d.max_rate, d.max_rate + 1))
		);
	}

	#[test]
	fn a_view_reads_while_the_instance_plays_on_another_thread_and_outlives_it() {
		// (finding host-9) the instance moves to its thread; the view reads from this one
		let c = va();
		let mut inst = Instance::new(c, 48000, 10).expect("va");
		let v = inst.view();
		let played = std::thread::spawn(move || {
			let mut out = [[0.0; NSC_BLOCK]; 2];
			for _ in 0..100 {
				inst.process(&[], &mut out);
			}
			inst
		});
		for _ in 0..100 {
			let _ = (v.param(0), v.preset(), v.active_voices());
		}
		let inst = played.join().expect("played");
		inst.view().param(0);
		drop(inst);
		assert_eq!(v.values().len(), c.params().len(), "the state lives as long as a view");
	}
}
