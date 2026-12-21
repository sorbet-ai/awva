// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugin through its C ABI, as a CLAP host has it: a host made here (one thread plays both the
//! main and the audio thread's part, in the order a host makes the calls), over the va engine's
//! entry. The tests below are the plugin's behaviour a host sees: notes and their NOTE_ENDs, values,
//! state, presets.
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};

use clack_plugin::entry::EntryDescriptor;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::ext::params::{CLAP_EXT_PARAMS, clap_host_params, clap_param_clear_flags, clap_param_rescan_flags, clap_plugin_params};
use clap_sys::ext::preset_load::{CLAP_EXT_PRESET_LOAD, clap_plugin_preset_load};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::ext::voice_info::{CLAP_EXT_VOICE_INFO, clap_plugin_voice_info, clap_voice_info};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::factory::preset_discovery::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN;
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_SLEEP, clap_process, clap_process_status};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

use awva_host::Component;
use awva_host::abi::{NscComponent, NscConfig, NscDesc, NscEvent};

use crate::Entry;

pub static VA: EntryDescriptor = clack_plugin::clack_entry!(Entry, |_| Entry::new(&awva_va::awva_va_full));
pub fn va() -> Component {
	Component::new(&awva_va::awva_va_full).expect("va")
}

/// an event a test sends
#[derive(Clone, Copy)]
pub enum Ev {
	Pressure { key: i16, id: i32, v: f64 },
	On { t: u32, key: i16, id: i32 },
	Off { t: u32, key: i16, id: i32 },
	Param { t: u32, id: u32, v: f64 },
	Midi { t: u32, data: [u8; 3] },
}

/// an event the plugin sent
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Out {
	End { t: u32, key: i16, id: i32 },
	Value { id: u32, v: f64 },
	Other(u16),
}

#[repr(C)]
#[derive(Clone, Copy)]
union Raw {
	expression: clap_event_note_expression,
	h: clap_event_header,
	note: clap_event_note,
	param: clap_event_param_value,
	midi: clap_event_midi,
}

fn header<T>(t: u32, type_: u16) -> clap_event_header {
	clap_event_header { size: std::mem::size_of::<T>() as u32, time: t, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 }
}

fn raw(e: &Ev) -> Raw {
	let note = |t, type_, key, id| Raw {
		note: clap_event_note { header: header::<clap_event_note>(t, type_), note_id: id, port_index: 0, channel: 0, key, velocity: 0.8 },
	};
	match *e {
		Ev::Pressure { key, id, v } => Raw {
			expression: clap_event_note_expression {
				header: header::<clap_event_note_expression>(0, CLAP_EVENT_NOTE_EXPRESSION),
				expression_id: CLAP_NOTE_EXPRESSION_PRESSURE,
				note_id: id,
				port_index: 0,
				channel: 0,
				key,
				value: v,
			},
		},
		Ev::On { t, key, id } => note(t, CLAP_EVENT_NOTE_ON, key, id),
		Ev::Off { t, key, id } => note(t, CLAP_EVENT_NOTE_OFF, key, id),
		Ev::Param { t, id, v } => Raw {
			param: clap_event_param_value {
				header: header::<clap_event_param_value>(t, CLAP_EVENT_PARAM_VALUE),
				param_id: id,
				cookie: std::ptr::null_mut(),
				note_id: -1,
				port_index: -1,
				channel: -1,
				key: -1,
				value: v,
			},
		},
		Ev::Midi { t, data } => {
			Raw { midi: clap_event_midi { header: header::<clap_event_midi>(t, CLAP_EVENT_MIDI), port_index: 0, data } }
		}
	}
}

unsafe extern "C" fn in_size(l: *const clap_input_events) -> u32 {
	// SAFETY: ctx is the events' Vec (Plug::process, events())
	unsafe { (*((*l).ctx as *const Vec<Raw>)).len() as u32 }
}
unsafe extern "C" fn in_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
	// SAFETY: as in_size (an index past the end: the plugin broke CLAP's contract)
	unsafe { &(&*((*l).ctx as *const Vec<Raw>))[i as usize].h }
}
thread_local! {
	static REJECT_ONCE: Cell<Option<u16>> = const { Cell::new(None) };
	/// the time of the plugin's last output event in the call, and whether they came in time order
	/// (CLAP's rule)
	static OUT_ORDER: Cell<(u32, bool)> = const { Cell::new((0, true)) };
}
unsafe extern "C" fn out_push(l: *const clap_output_events, e: *const clap_event_header) -> bool {
	// SAFETY: ctx is the Vec<Out> (Plug::process); e the plugin's event, its type read first
	unsafe {
		let out = &mut *((*l).ctx as *mut Vec<Out>);
		let h = &*e;
		if REJECT_ONCE.get() == Some(h.type_) {
			REJECT_ONCE.set(None);
			return false;
		}
		OUT_ORDER.set((h.time, OUT_ORDER.get().1 && h.time >= OUT_ORDER.get().0));
		out.push(match h.type_ {
			CLAP_EVENT_NOTE_END => {
				let n = &*e.cast::<clap_event_note>();
				Out::End { t: h.time, key: n.key, id: n.note_id }
			}
			CLAP_EVENT_PARAM_VALUE => {
				let p = &*e.cast::<clap_event_param_value>();
				Out::Value { id: p.param_id, v: p.value }
			}
			t => Out::Other(t),
		});
	}
	true
}

/// what the host was asked
#[derive(Default)]
struct Asked {
	callbacks: Cell<u32>,
	flushes: Cell<u32>,
	rescans: Cell<u32>,
}

unsafe extern "C" fn asked(h: *const clap_host) -> &'static Asked {
	// SAFETY: host_data is the Plug's Asked, which outlives the plugin
	unsafe { &*((*h).host_data as *const Asked) }
}
unsafe extern "C" fn request_restart(_: *const clap_host) {}
unsafe extern "C" fn request_process(_: *const clap_host) {}
unsafe extern "C" fn request_callback(h: *const clap_host) {
	// SAFETY: the plugin's host
	let a = unsafe { asked(h) };
	a.callbacks.set(a.callbacks.get() + 1);
}
unsafe extern "C" fn rescan(h: *const clap_host, _: clap_param_rescan_flags) {
	// SAFETY: the plugin's host
	let a = unsafe { asked(h) };
	a.rescans.set(a.rescans.get() + 1);
}
unsafe extern "C" fn clear(_: *const clap_host, _: clap_id, _: clap_param_clear_flags) {}
unsafe extern "C" fn request_flush(h: *const clap_host) {
	// SAFETY: the plugin's host
	let a = unsafe { asked(h) };
	a.flushes.set(a.flushes.get() + 1);
}
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(rescan), clear: Some(clear), request_flush: Some(request_flush) };
unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
	// SAFETY: the plugin's NUL-terminated id
	if unsafe { CStr::from_ptr(id) } == CLAP_EXT_PARAMS { (&raw const HOST_PARAMS).cast() } else { std::ptr::null() }
}

unsafe extern "C" fn read(s: *const clap_istream, buf: *mut c_void, size: u64) -> i64 {
	// SAFETY: ctx is a (bytes, position) of the test's; buf has size bytes
	unsafe {
		let (b, at) = &mut *((*s).ctx as *mut (&[u8], usize));
		let n = (b.len() - *at).min(size as usize);
		std::ptr::copy_nonoverlapping(b[*at..].as_ptr(), buf.cast(), n);
		*at += n;
		n as i64
	}
}
unsafe extern "C" fn write(s: *const clap_ostream, buf: *const c_void, size: u64) -> i64 {
	// SAFETY: ctx is a Vec<u8> of the test's; buf has size bytes
	unsafe {
		(*((*s).ctx as *mut Vec<u8>)).extend_from_slice(std::slice::from_raw_parts(buf.cast::<u8>(), size as usize));
	}
	size as i64
}

/// what a process call gave
pub struct Processed {
	pub l: Vec<f32>,
	pub out: Vec<Out>,
	pub status: clap_process_status,
}

/// One plugin, as a host has it: made, initialized, and torn down when dropped
pub struct Plug {
	entry: &'static EntryDescriptor,
	/// (the plugin keeps a pointer to it)
	_host: Box<clap_host>,
	asked: Box<Asked>,
	p: *const clap_plugin,
	active: bool,
	steady: Cell<i64>,
	/// the frames played since activation
	pub frames: Cell<u64>,
}

impl Plug {
	/// the va plugin, its effects dry (no chorus, no plate: it sleeps soon after its last note)
	pub fn new() -> Plug {
		let p = Plug::of(&VA).expect("the va plugin");
		let dry = |n: &str| Ev::Param { t: 0, id: awva_host::fx::id(awva_host::fx::named(n).expect("an effect")), v: 0.0 };
		p.flush(&[dry("chmix"), dry("rvmix")]);
		p
	}
	/// a plugin of an entry; None when the plugin refuses to be made or initialized
	pub fn of(entry: &'static EntryDescriptor) -> Option<Plug> {
		let asked = Box::new(Asked::default());
		let host = Box::new(clap_host {
			clap_version: CLAP_VERSION,
			host_data: (&*asked as *const Asked).cast_mut().cast(),
			name: c"awva-plugin tests".as_ptr(),
			vendor: c"".as_ptr(),
			url: c"".as_ptr(),
			version: c"1".as_ptr(),
			get_extension: Some(host_extension),
			request_restart: Some(request_restart),
			request_process: Some(request_process),
			request_callback: Some(request_callback),
		});
		// SAFETY: the entry's calls, as a host makes them; the host outlives the plugin (Drop)
		unsafe {
			assert!((entry.init.expect("init"))(c"".as_ptr()));
			let f = (entry.get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
			let d = ((*f).get_plugin_descriptor.expect("descriptor"))(f, 0);
			let p = ((*f).create_plugin.expect("create"))(f, &*host, (*d).id);
			let mut me = Plug { entry, _host: host, asked, p, active: false, steady: Cell::new(0), frames: Cell::new(0) };
			if p.is_null() || !((*p).init.expect("init"))(p) {
				if !p.is_null() {
					((*p).destroy.expect("destroy"))(p);
				}
				me.p = std::ptr::null();
				return None;
			}
			Some(me)
		}
	}
	fn ext<T>(&self, id: &CStr) -> &T {
		// SAFETY: the plugin's extension by its id (the type the test names for it)
		unsafe {
			let e = ((*self.p).get_extension.expect("get_extension"))(self.p, id.as_ptr());
			assert!(!e.is_null(), "the plugin has {id:?}");
			&*e.cast::<T>()
		}
	}
	pub fn activate(&mut self, rate: f64) -> bool {
		// SAFETY: the plugin's calls, main thread then audio thread
		unsafe {
			if !((*self.p).activate.expect("activate"))(self.p, rate, 1, 4096) {
				return false;
			}
			assert!(((*self.p).start_processing.expect("start"))(self.p));
		}
		self.active = true;
		self.frames.set(0);
		true
	}
	pub fn deactivate(&mut self) {
		// SAFETY: the plugin's calls
		unsafe {
			((*self.p).stop_processing.expect("stop"))(self.p);
			((*self.p).deactivate.expect("deactivate"))(self.p);
		}
		self.active = false;
	}
	/// one process call of n frames with these events (in time order)
	pub fn process(&self, n: u32, events: &[Ev]) -> Processed {
		let raws: Vec<Raw> = events.iter().map(raw).collect();
		let mut out: Vec<Out> = Vec::new();
		let ins = clap_input_events { ctx: (&raws as *const Vec<Raw>).cast_mut().cast(), size: Some(in_size), get: Some(in_get) };
		let outs = clap_output_events { ctx: (&mut out as *mut Vec<Out>).cast(), try_push: Some(out_push) };
		let (mut l, mut r) = (vec![0.0f32; n as usize], vec![0.0f32; n as usize]);
		let mut chans = [l.as_mut_ptr(), r.as_mut_ptr()];
		let mut buf =
			clap_audio_buffer { data32: chans.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
		let pr = clap_process {
			steady_time: self.steady.get(),
			frames_count: n,
			transport: std::ptr::null(),
			audio_inputs: std::ptr::null(),
			audio_outputs: &mut buf,
			audio_inputs_count: 0,
			audio_outputs_count: 1,
			in_events: &ins,
			out_events: &outs,
		};
		OUT_ORDER.set((0, true));
		// SAFETY: the audio thread's call, everything it points at alive until it returns
		let status = unsafe { ((*self.p).process.expect("process"))(self.p, &pr) };
		assert!(OUT_ORDER.get().1, "the plugin's events in time order");
		self.steady.set(self.steady.get() + n as i64);
		self.frames.set(self.frames.get() + n as u64);
		drop(raws);
		Processed { l, out, status }
	}
	/// silent calls of 256 frames for this long: every event the plugin sent, and whether it slept
	pub fn play_out(&self, seconds: f64, rate: f64) -> (Vec<Out>, bool) {
		let mut all = Vec::new();
		let mut slept = false;
		for _ in 0..(seconds * rate / 256.0).ceil() as usize {
			let p = self.process(256, &[]);
			all.extend(p.out);
			slept |= p.status == CLAP_PROCESS_SLEEP;
		}
		(all, slept)
	}
	/// the params flush (the audio thread's while active, else the main thread's)
	pub fn flush(&self, events: &[Ev]) -> Vec<Out> {
		let raws: Vec<Raw> = events.iter().map(raw).collect();
		let mut out: Vec<Out> = Vec::new();
		let ins = clap_input_events { ctx: (&raws as *const Vec<Raw>).cast_mut().cast(), size: Some(in_size), get: Some(in_get) };
		let outs = clap_output_events { ctx: (&mut out as *mut Vec<Out>).cast(), try_push: Some(out_push) };
		let params: &clap_plugin_params = self.ext(CLAP_EXT_PARAMS);
		// SAFETY: the extension's call
		unsafe { (params.flush.expect("flush"))(self.p, &ins, &outs) };
		out
	}
	pub fn value(&self, id: u32) -> f64 {
		let params: &clap_plugin_params = self.ext(CLAP_EXT_PARAMS);
		let mut v = f64::NAN;
		// SAFETY: the extension's call
		assert!(unsafe { (params.get_value.expect("get_value"))(self.p, id, &mut v) }, "a value for {id}");
		v
	}
	/// a value as the plugin writes it for the host (value_to_text); None: refused
	pub fn text(&self, id: u32, v: f64) -> Option<String> {
		let params: &clap_plugin_params = self.ext(CLAP_EXT_PARAMS);
		let mut buf = [0 as c_char; 64];
		// SAFETY: the extension's call, into a buffer of its size
		let ok = unsafe { (params.value_to_text.expect("value_to_text"))(self.p, id, v, buf.as_mut_ptr(), buf.len() as u32) };
		// SAFETY: the plugin wrote a C string into it
		ok.then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().expect("UTF-8").to_string())
	}
	/// a value from its text (text_to_value); None: refused
	pub fn value_of(&self, id: u32, t: &str) -> Option<f64> {
		let params: &clap_plugin_params = self.ext(CLAP_EXT_PARAMS);
		let t = std::ffi::CString::new(t).expect("a C string");
		let mut v = f64::NAN;
		// SAFETY: the extension's call
		unsafe { (params.text_to_value.expect("text_to_value"))(self.p, id, t.as_ptr(), &mut v) }.then_some(v)
	}
	pub fn save(&self) -> Vec<u8> {
		let st: &clap_plugin_state = self.ext(CLAP_EXT_STATE);
		let mut bytes: Vec<u8> = Vec::new();
		let os = clap_ostream { ctx: (&mut bytes as *mut Vec<u8>).cast(), write: Some(write) };
		// SAFETY: the extension's call
		assert!(unsafe { (st.save.expect("save"))(self.p, &os) });
		bytes
	}
	pub fn load(&self, bytes: &[u8]) -> bool {
		let st: &clap_plugin_state = self.ext(CLAP_EXT_STATE);
		let mut ctx: (&[u8], usize) = (bytes, 0);
		let is = clap_istream { ctx: (&mut ctx as *mut (&[u8], usize)).cast(), read: Some(read) };
		// SAFETY: the extension's call
		unsafe { (st.load.expect("load"))(self.p, &is) }
	}
	/// preset-load from the plugin's own location (a factory preset by its load key)
	pub fn load_factory(&self, key: &CStr) -> bool {
		let pl: &clap_plugin_preset_load = self.ext(CLAP_EXT_PRESET_LOAD);
		// SAFETY: the extension's call
		unsafe { (pl.from_location.expect("from_location"))(self.p, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key.as_ptr()) }
	}
	/// the host's main-thread callback, if the plugin asked for one
	pub fn callback(&self) {
		if self.asked.callbacks.replace(0) > 0 {
			// SAFETY: the plugin's call, on the main thread
			unsafe { ((*self.p).on_main_thread.expect("on_main_thread"))(self.p) };
		}
	}
	/// the shared part, as the editor has it (the plugin's own Rust side)
	pub fn shared(&self) -> &crate::plugin::Shared<'static> {
		// SAFETY: plugin_data is clack's PluginWrapper; its shared part lives as long as the plugin
		unsafe {
			clack_plugin::extensions::prelude::PluginWrapper::<crate::AwvaPlugin>::handle(self.p, |w| {
				let s: *const crate::plugin::Shared<'_> = w.shared();
				Ok(&*s.cast::<crate::plugin::Shared<'static>>())
			})
			.expect("the plugin's shared part")
		}
	}
	pub fn voice_info(&self) -> clap_voice_info {
		let vi: &clap_plugin_voice_info = self.ext(CLAP_EXT_VOICE_INFO);
		let mut info = clap_voice_info { voice_count: 0, voice_capacity: 0, flags: 0 };
		// SAFETY: the extension's call
		assert!(unsafe { (vi.get.expect("get"))(self.p, &mut info) });
		info
	}
}

impl Drop for Plug {
	fn drop(&mut self) {
		// SAFETY: the plugin's teardown, then the entry's
		unsafe {
			if !self.p.is_null() {
				if self.active {
					self.deactivate();
				}
				((*self.p).destroy.expect("destroy"))(self.p);
			}
			(self.entry.deinit.expect("deinit"))();
		}
	}
}

/// a va parameter's index and id by its name
pub fn param(name: &str) -> (usize, u32) {
	let c = va();
	let k = c.param_named(name).expect("a va parameter");
	(k, c.params()[k].id)
}

/// a host's text for a value is awva-host's (param::format_value), and reads back
#[test]
fn values_as_text_are_the_hosts() {
	use awva_host::abi::NSC_PARAM_TOGGLE;
	use awva_param::format_value;
	let p = Plug::new();
	let mono = crate::plugin::MONO_ID;
	assert_eq!((p.text(mono, 1.0).as_deref(), p.text(mono, 0.0).as_deref()), (Some("on"), Some("off")));
	assert_eq!((p.value_of(mono, "on"), p.value_of(mono, "off")), (Some(1.0), Some(0.0)));
	let fx = awva_host::fx::params().iter().enumerate().map(|(k, q)| (awva_host::fx::id(k), q));
	for (id, q) in va().params().iter().map(|q| (q.id, q)).chain(fx) {
		let (min, max) = (q.min as f64, q.max as f64);
		for v in [min, q.def as f64, max, -0.0001] {
			let t = p.text(id, v).expect("a text");
			assert_eq!(t, format_value(v, min, max, q.kind), "parameter {id} at {v}");
			let back = p.value_of(id, &t).expect("read back");
			assert_eq!(format_value(back, min, max, q.kind), t, "parameter {id}: {t} reads back as {back}");
			assert!(q.kind != NSC_PARAM_TOGGLE || t == "on" || t == "off");
		}
	}
	assert_eq!((p.text(999_999, 0.5), p.value_of(999_999, "0.5")), (None, None), "no such parameter");
}

#[test]
fn a_note_plays_and_ends() {
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let a = p.process(256, &[Ev::On { t: 0, key: 60, id: 7 }, Ev::Off { t: 100, key: 60, id: 7 }]);
	assert!(a.l.iter().any(|&x| x != 0.0), "the note sounds");
	let (out, slept) = p.play_out(4.0, 48000.0);
	p.callback();
	assert_eq!(ends(&out), [7], "its NOTE_END");
	assert!(slept, "silent and idle: it sleeps");
}

/// the note ids of the NOTE_ENDs among events
pub fn ends(out: &[Out]) -> Vec<i32> {
	out.iter().filter_map(|o| if let Out::End { id, .. } = o { Some(*id) } else { None }).collect()
}

#[test]
fn a_full_queue_plays_the_note_late_and_ends_it() {
	// (finding host-1) 4096 MIDI controllers at frame 0 fill the queue: the note after them waits
	// for the queue to drain (the audio rendered up to its time), it isn't dropped with its slot held
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let mut evs: Vec<Ev> = (0..4096).map(|_| Ev::Midi { t: 0, data: [0xb0, 7, 100] }).collect();
	evs.extend([Ev::On { t: 600, key: 60, id: 7 }, Ev::Off { t: 900, key: 60, id: 7 }]);
	let a = p.process(1024, &evs);
	assert!(a.l[600..].iter().any(|&x| x != 0.0), "the note sounds");
	let (out, slept) = p.play_out(4.0, 48000.0);
	assert_eq!(ends(&[a.out, out].concat()), [7], "its NOTE_END");
	assert!(slept, "no slot held: it sleeps");
}

#[test]
fn a_note_the_queue_cant_take_ends_at_once() {
	// (finding host-1) more events at one frame than the queue holds: the note is dropped, and ended
	// at its time (as the component ends a Note On its own queue can't take); its slot is free
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let mut evs: Vec<Ev> = (0..5000).map(|_| Ev::Midi { t: 0, data: [0xb0, 7, 100] }).collect();
	evs.extend([Ev::On { t: 0, key: 60, id: 7 }, Ev::Off { t: 10, key: 60, id: 7 }]);
	let a = p.process(256, &evs);
	assert_eq!(ends(&a.out), [7], "ended at once");
	let (out, slept) = p.play_out(2.0, 48000.0);
	assert!(ends(&out).is_empty());
	assert!(slept, "no slot held: it sleeps");
}

#[test]
fn overlapping_notes_are_not_claimed() {
	// (finding host-5) a newer note on a key ends the older one: not CLAP's overlapping notes
	let p = Plug::new();
	assert_eq!(p.voice_info().flags & clap_sys::ext::voice_info::CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES, 0);
}

/// a preset file of va's with heroes of its own (none of them the engine's first)
pub fn file_with_heroes() -> Vec<u8> {
	let i = awva_host::Instance::new(va(), 48000, 10).expect("va");
	let mut j: serde_json::Value = serde_json::from_slice(&i.save_preset("mine")).expect("a preset file");
	j["heroes"] = serde_json::json!(["drift", "sub"]);
	serde_json::to_vec(&j).expect("json")
}
/// the heroes a saved state names
pub fn heroes_of(state: &[u8]) -> Vec<String> {
	let j: serde_json::Value = serde_json::from_slice(state).expect("a state");
	j["heroes"].as_array().expect("heroes").iter().map(|h| h.as_str().expect("a name").to_string()).collect()
}
/// factory preset i's load key (preset-discovery's)
pub fn key(i: usize) -> std::ffi::CString {
	std::ffi::CString::new(crate::state::load_key(i, awva_host::text(va().presets()[i].name))).expect("a key")
}

#[test]
fn a_state_saved_while_a_load_waits_is_the_loaded_one() {
	// (finding host-3) a state loaded while active waits for the audio thread; a save meanwhile
	// writes the loaded sound, not the old one under the new one's name
	let src = Plug::new();
	assert!(src.load_factory(&key(5)));
	src.flush(&[Ev::Param { t: 0, id: param("res").1, v: 0.3 }]);
	let state = src.save();
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	assert!(p.load(&state));
	let waiting = p.save();
	p.process(256, &[]);
	assert_eq!(String::from_utf8_lossy(&waiting), String::from_utf8_lossy(&p.save()), "the loaded sound");
	assert_eq!(String::from_utf8_lossy(&waiting), String::from_utf8_lossy(&state));
}

#[test]
fn a_preset_files_heroes_survive_a_new_rate() {
	// (finding abi-2) the file's heroes, loaded while inactive, kept through init at the host's rate
	let mut p = Plug::new();
	assert!(p.load(&file_with_heroes()));
	assert_eq!(heroes_of(&p.save()), ["drift", "sub"]);
	assert!(p.activate(44100.0));
	assert_eq!(heroes_of(&p.save()), ["drift", "sub"]);
}

#[test]
fn a_preset_file_loaded_while_active_brings_its_heroes() {
	// (finding abi-2) loaded while active: the audio thread loads the file itself, heroes and all
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	assert!(p.load(&file_with_heroes()));
	p.process(256, &[]);
	assert_eq!(heroes_of(&p.save()), ["drift", "sub"]);
}

#[test]
fn a_value_read_while_a_load_waits_is_the_loaded_ones() {
	// (finding host-3) every value of a factory preset waiting for the audio thread reads as the
	// preset's (not the old sound's where the load had no value of its own); a deactivation before
	// the audio thread took it applies it
	let c = va();
	let mut sx = awva_host::Instance::new(c, 48000, 10).expect("va");
	sx.set_preset(5);
	let five = sx.values();
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	assert!(p.load_factory(&key(5)));
	let ids: Vec<u32> = c.params().iter().map(|q| q.id).collect();
	let read = |p: &Plug| ids.iter().map(|&id| p.value(id) as f32).collect::<Vec<_>>();
	assert_eq!(read(&p), five, "waiting");
	p.deactivate();
	assert_eq!((read(&p), p.shared().view.values()), (five.clone(), five), "applied at deactivate");
}

#[test]
fn the_editors_preset_choice_is_the_preset_at_once() {
	// (finding host-11) Prev/Next step from the preset the editor chose, before the host's callback
	// loads it; then the waiting load's, then the instance's
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let s = p.shared();
	s.gui_select(3);
	assert_eq!(s.preset(), 3, "chosen");
	s.gui_select(4);
	assert_eq!(s.preset(), 4, "Next again, before the callback");
	p.callback();
	assert_eq!((s.preset(), s.view.preset()), (4, 0), "waiting for the audio thread");
	p.process(256, &[]);
	assert_eq!((s.preset(), s.view.preset()), (4, 4), "loaded");
}

#[test]
fn a_value_the_editor_set_gives_way_to_the_hosts_next() {
	// (finding host-2) the editor's value, applied, then the host's automation: the host reads its
	// own value back, not the editor's for ever
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let (k, id) = param("res");
	let s = p.shared();
	s.gui_set(k, 0.75);
	assert_eq!(p.value(id), 0.75, "the editor's, on its way");
	let a = p.process(256, &[]);
	assert!(a.out.contains(&Out::Value { id, v: 0.75 }), "told to the host");
	p.process(256, &[Ev::Param { t: 0, id, v: 0.25 }]);
	assert_eq!(p.value(id), 0.25, "the host's own");
}

#[test]
fn a_factory_preset_is_known_by_its_name() {
	// (finding host-8) the load key and the state name a preset, not its place in the list
	let c = va();
	let name = awva_host::text(c.presets()[5].name);
	let p = Plug::new();
	assert!(p.load_factory(&std::ffi::CString::new(format!("999 {name}")).expect("a key")));
	assert_eq!(p.shared().view.preset(), 5);
	let mut st: serde_json::Value = serde_json::from_slice(&p.save()).expect("a state");
	assert_eq!(st["awva-plugin"]["factory_preset"], name);
	st["awva-plugin"]["factory_preset"] = serde_json::json!(awva_host::text(c.presets()[2].name));
	assert!(p.load(&serde_json::to_vec(&st).expect("json")));
	assert_eq!(p.shared().view.preset(), 2);
}

#[test]
fn every_engines_presets_have_names_of_their_own() {
	// (finding host-8) a name is a preset's identity: no two of an engine's share one
	for c in [
		&awva_accordion::awva_accordion_full,
		&awva_bowed::awva_bowed_full,
		&awva_brass::awva_brass_full,
		&awva_clarinet::awva_clarinet_full,
		&awva_ep::awva_ep_full,
		&awva_modal::awva_modal_full,
		&awva_reed::awva_reed_full,
		&awva_sine::awva_sine_full,
		&awva_va::awva_va_full,
		&awva_wind::awva_wind_full,
	] {
		let c = Component::new(c).expect("a component");
		let names: std::collections::BTreeSet<&str> = c.presets().iter().map(|p| awva_host::text(p.name)).collect();
		assert_eq!(names.len(), c.presets().len(), "{}", c.id());
		for (i, p) in c.presets().iter().enumerate() {
			assert_eq!(c.preset_named(awva_host::text(p.name)), Some(i as i32));
		}
	}
}

const VA_C: &NscComponent = &awva_va::awva_va_full;
type InitFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const NscConfig) -> i32;
type ProcessFn = unsafe extern "C" fn(*mut c_void, i32, *const NscEvent, i32, *const *mut f32);

/// va's component with its descriptor edited, and its init and process these
fn va_as(edit: impl FnOnce(&mut NscDesc), init: InitFn, process: ProcessFn) -> &'static NscComponent {
	// SAFETY: va's descriptor, constant data
	let mut d = unsafe { *VA_C.desc };
	edit(&mut d);
	Box::leak(Box::new(NscComponent {
		desc: Box::leak(Box::new(d)),
		init,
		reset: VA_C.reset,
		mode: VA_C.mode,
		process,
		process_voices: VA_C.process_voices,
		active_voices: VA_C.active_voices,
		ended: VA_C.ended,
		voices: VA_C.voices,
		preset: VA_C.preset,
		set_preset: VA_C.set_preset,
		param: VA_C.param,
		set_param: VA_C.set_param,
		param_index: VA_C.param_index,
		load_preset: VA_C.load_preset,
		save_preset: VA_C.save_preset,
		load_values: VA_C.load_values,
	}))
}
/// va's component, refusing every configuration (no voices)
fn refusing() -> &'static NscComponent {
	va_as(|d| d.max_voices = 0, VA_C.init, VA_C.process)
}
/// va's init at 48 kHz whatever the rate asked (a component that runs at every rate it declares)
unsafe extern "C" fn init_any_rate(s: *mut c_void, st: *mut c_void, b: *mut c_void, cfg: *const NscConfig) -> i32 {
	// SAFETY: the host's arguments, passed on
	unsafe { (VA_C.init)(s, st, b, &NscConfig { sample_rate: 48000, ..*cfg }) }
}
/// va's process, then a NaN in its block while a voice sounds (a broken engine)
unsafe extern "C" fn nan_while_sounding(s: *mut c_void, n: i32, ev: *const NscEvent, k: i32, out: *const *mut f32) {
	// SAFETY: the host's arguments, passed on; its first channel of n frames
	unsafe {
		(VA_C.process)(s, n, ev, k, out);
		if (VA_C.active_voices)(s) > 0 {
			*(*out).add(5) = f32::NAN;
		}
	}
}
static TO_384K: EntryDescriptor =
	clack_plugin::clack_entry!(Entry, |_| Entry::new(va_as(|d| d.max_rate = 384000, init_any_rate, VA_C.process)));
static BROKEN: EntryDescriptor = clack_plugin::clack_entry!(Entry, |_| Entry::new(va_as(|_| {}, VA_C.init, nan_while_sounding)));
static REFUSING: EntryDescriptor = clack_plugin::clack_entry!(Entry, |_| Entry::new(refusing()));

#[test]
fn a_component_that_refuses_init_makes_no_plugin() {
	// (finding host-14) nothing of an instance never initialized is reachable
	assert!(Plug::of(&REFUSING).is_none());
}

#[test]
fn a_host_load_after_the_editors_choice_wins() {
	// (review of host-11) the editor chose a preset, the host loads another before its callback:
	// the host's stays
	let p = Plug::new();
	p.shared().gui_select(3);
	assert!(p.load_factory(&key(5)));
	p.callback();
	assert_eq!(p.shared().preset(), 5);
	assert_eq!(p.shared().view.preset(), 5);
}

#[test]
fn a_rate_the_effects_refuse_keeps_the_plugin() {
	// (final review awva-rest 3) a rate the effects don't run at, 384 kHz: refused before anything
	// changes, and the plugin activates at another rate after. A component that declares it is no
	// plugin at all (awva_host's Component::new refuses it: nsc.h)
	// SAFETY: the entry's init, as a host calls it
	assert!(!unsafe { (TO_384K.init.expect("init"))(c"".as_ptr()) }, "a component that runs at 384 kHz makes no plugin");
	let mut p = Plug::new();
	assert!(!p.activate(384000.0), "refused");
	assert!(p.activate(48000.0), "the instance is still the plugin's");
	let a = p.process(256, &[Ev::On { t: 0, key: 60, id: 7 }]);
	assert!(a.l.iter().any(|&x| x != 0.0), "it plays");
}

#[test]
fn a_note_off_the_queue_cant_take_ends_every_note() {
	// (final review awva-rest 5) more events at one time than the queue holds: the one it can't
	// take is lost, and every note ends for it (the Note Off among them used to leave its note held)
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let mut evs = vec![Ev::On { t: 0, key: 60, id: 7 }];
	evs.extend((0..5000).map(|_| Ev::Midi { t: 10, data: [0xb0, 7, 100] }));
	evs.push(Ev::Off { t: 10, key: 60, id: 7 });
	let a = p.process(256, &evs);
	let (out, slept) = p.play_out(4.0, 48000.0);
	assert_eq!(ends(&[a.out, out].concat()), [7], "its NOTE_END, once");
	assert!(slept, "no note hangs: it sleeps");
}

#[test]
fn a_broken_engine_ends_every_note_and_is_silenced() {
	// (final review awva-rest 1) a NaN from the engine: its blocks silent, the engine reset, its
	// notes ended (through the effects it used to play on, limited)
	let mut p = Plug::of(&BROKEN).expect("the plugin");
	assert!(p.activate(48000.0));
	let a = p.process(256, &[Ev::On { t: 0, key: 60, id: 7 }]);
	assert!(a.l.iter().all(|&x| x == 0.0), "silent");
	assert_eq!(ends(&a.out), [7], "its NOTE_END");
	let (out, slept) = p.play_out(4.0, 48000.0);
	assert!(ends(&out).is_empty() && slept);
}

#[test]
fn a_refused_end_is_retried_before_sleep() {
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	REJECT_ONCE.set(Some(CLAP_EVENT_NOTE_END));
	let a = p.process(512, &[Ev::On { t: 0, key: 60, id: 7 }, Ev::On { t: 256, key: 60, id: 8 }]);
	assert!(ends(&a.out).is_empty());
	assert_eq!(REJECT_ONCE.get(), None);
	let b = p.process(256, &[Ev::Off { t: 10, key: 60, id: 8 }]);
	assert_eq!(b.out, [Out::End { t: 0, key: 60, id: 7 }]);
	let (out, slept) = p.play_out(4.0, 48000.0);
	assert!(slept);
	assert_eq!(ends(&out), [8]);
}

#[test]
fn the_event_grid_is_one_engine_block() {
	let onset = |t| {
		let mut p = Plug::new();
		assert!(p.activate(48000.0));
		p.process(512, &[Ev::On { t, key: 60, id: 1 }]).l.iter().position(|x| x.abs() > 1e-8).expect("attack")
	};
	let start = onset(0);
	for t in [1, 31, 32, 33, 95, 96] {
		assert_eq!(onset(t), start + (t as usize).div_ceil(32) * 32);
	}
}

#[test]
fn note_ends_and_silence_after_mono_pressure_and_return_to_poly() {
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let mode = |v| Ev::Param { t: 0, id: crate::plugin::MONO_ID, v };
	let mut out = p.process(1024, &[Ev::On { t: 0, key: 60, id: 60 }, Ev::On { t: 0, key: 62, id: 62 }]).out;
	for event in [
		Ev::Off { t: 0, key: 60, id: 60 },
		mode(1.0),
		Ev::Pressure { key: 62, id: 62, v: 0.8 },
		mode(0.0),
		Ev::Off { t: 0, key: 62, id: 62 },
	] {
		out.extend(p.process(1024, &[event]).out);
	}
	let (tail, slept) = p.play_out(35.0, 48000.0);
	out.extend(tail);
	let mut ids = ends(&out);
	ids.sort_unstable();
	assert_eq!(ids, [60, 62]);
	assert!(slept);
	assert!(p.process(4096, &[]).l.iter().all(|x| x.abs() < 1e-6));
}

#[test]
fn state_and_editor_changes_have_one_order_even_before_processing() {
	let (k, id) = param("res");
	for active in [false, true] {
		let mut p = Plug::new();
		if active {
			assert!(p.activate(48000.0));
		}
		p.shared().gui_set(k, 0.75);
		p.shared().gui_push(CLAP_EVENT_PARAM_VALUE, crate::plugin::MONO_ID, 1.0);
		let saved = p.save();
		p.shared().gui_set(k, 0.5);
		assert!(!p.load(b"invalid"));
		assert_eq!(p.value(id), 0.5);
		assert!(p.load(&saved));
		assert_eq!(p.value(id), 0.75);
		assert_eq!(p.value(crate::plugin::MONO_ID), 1.0);
		if !active {
			assert!(p.activate(48000.0));
		}
		assert!(p.process(256, &[]).out.is_empty());
		assert_eq!(p.value(id), 0.75);
		p.shared().gui_select(2);
		p.shared().gui_set(k, 0.25);
		let edited = p.save();
		assert!(p.load(&edited));
		assert_eq!(p.shared().preset(), 2);
		assert_eq!(p.value(id), 0.25);
	}
}

#[test]
fn delayed_flush_keeps_the_last_move_and_balances_the_gesture() {
	let (k, id) = param("res");
	let mut p = Plug::new();
	assert!(p.activate(48000.0));
	let s = p.shared();
	assert!(s.gui_push(CLAP_EVENT_PARAM_GESTURE_BEGIN, id, 0.0));
	for i in 0..600 {
		s.gui_set(k, i as f32 / 1024.0);
	}
	assert!(s.gui_push(CLAP_EVENT_PARAM_GESTURE_END, id, 0.0));
	REJECT_ONCE.set(Some(CLAP_EVENT_PARAM_GESTURE_END));
	assert_eq!(p.process(256, &[]).out, [Out::Other(CLAP_EVENT_PARAM_GESTURE_BEGIN), Out::Value { id, v: 599.0 / 1024.0 }]);
	assert_eq!(p.process(256, &[]).out, [Out::Other(CLAP_EVENT_PARAM_GESTURE_END)]);
	assert_eq!(p.value(id), 599.0 / 1024.0);
}
