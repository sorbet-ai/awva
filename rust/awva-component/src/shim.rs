// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Any Engine as an nsc_component (component/include/nsc/shim.h, the same rules). The state (the
//! hot region) holds the engine, the component's MIDI side (none in the embedded profile), the
//! block being played out and the output level. process_voices() is the engine's own process()
//! on the host's controls; process() runs the MIDI side on its integer-frame step grid
//! (midi/timed.rs). The tables (descriptor, parameters, presets, the component) are made at
//! compile time by `nsc_tables!` and `nsc_component!`: constant data, nothing runs at startup.
use crate::abi::*;
use crate::engine::Engine;
use crate::published::Published;
use awva_dsp::{BLOCK, INSTRUMENT_AT_REST, InstrumentControls, MonoFamily, NoteControls, OUTPUT_SCALE, ParamDesc, write_param};
use core::ffi::{CStr, c_char, c_void};

/// the sample rates a component takes: from its engine's min_rate to MAX_RATE (shim.h)
pub const MIN_RATE: i32 = 11025;
pub const MAX_RATE: i32 = 192_000;
/// the most parameters an engine has (awva/preset.h MAX_PARAMS); "output" is one more
pub const MAX_PARAMS: usize = 96;

/// the version the components report (nsc_desc.version): tools/commit.cmake's (build.rs), the
/// same under plain cargo as under CMake and as the C++ components' NSC_VERSION
pub const VERSION: &CStr = {
	const S: &str = env!("AWVA_VERSION");
	const B: [u8; S.len() + 1] = {
		let mut b = [0u8; S.len() + 1];
		let s = S.as_bytes();
		let mut i = 0;
		while i < s.len() {
			b[i] = s[i];
			i += 1;
		}
		b
	};
	match CStr::from_bytes_with_nul(&B) {
		Ok(c) => c,
		Err(_) => panic!("AWVA_VERSION has a NUL"),
	}
};

/// "output"'s text (param_text/component.json, tools/param_text.cmake)
use crate::param_text;

/// The component's MIDI side: TimedMidi on a PC, none in an embedded host's component.
pub trait Midi {
	/// no MIDI side and no preset files (shim.h AWVA_COMPONENT_EMBEDDED)
	const EMBEDDED: bool;
	const MAX_EVENTS: i32;
	const MAX_NOTE_IDS: i32;
	const MAX_NOTES: i32;
	/// in place: every field written
	fn init(&mut self, sample_rate: i32, control_hz: i32, voices: i32, mono: MonoFamily);
	fn reset(&mut self);
	fn ump(&mut self, frame: u64, words: &[u32; 4], note_id: i32);
	fn advance(&mut self, frame: u64);
	fn voices(&self) -> &[NoteControls];
	fn globals(&self) -> InstrumentControls;
	fn ended(&mut self, ids: &mut [i32], tail_frames: u64, idle: bool) -> i32;
	fn set_mono(&mut self, on: bool);
}

/// the embedded profile: no MIDI side (a board module's)
pub struct NoMidi;
impl Midi for NoMidi {
	const EMBEDDED: bool = true;
	const MAX_EVENTS: i32 = 0;
	const MAX_NOTE_IDS: i32 = 0;
	const MAX_NOTES: i32 = 0;
	fn init(&mut self, _: i32, _: i32, _: i32, _: MonoFamily) {}
	fn reset(&mut self) {}
	fn ump(&mut self, _: u64, _: &[u32; 4], _: i32) {}
	fn advance(&mut self, _: u64) {}
	fn voices(&self) -> &[NoteControls] {
		&[]
	}
	fn globals(&self) -> InstrumentControls {
		INSTRUMENT_AT_REST
	}
	fn ended(&mut self, _: &mut [i32], _: u64, _: bool) -> i32 {
		0
	}
	fn set_mono(&mut self, _: bool) {}
}

#[cfg(feature = "pc")]
mod pc_midi {
	use super::*;
	use crate::midi::mono::MonoStyle;
	use crate::midi::timed::TimedMidi;

	impl<const Q: usize, const N: usize, const E: usize, const S: usize> Midi for TimedMidi<Q, N, E, S> {
		const EMBEDDED: bool = false;
		const MAX_EVENTS: i32 = Self::MAX_EVENTS;
		const MAX_NOTE_IDS: i32 = Self::NOTE_IDS_TRACKED;
		const MAX_NOTES: i32 = Self::MAX_NOTES;
		fn init(&mut self, sample_rate: i32, control_hz: i32, voices: i32, mono: MonoFamily) {
			TimedMidi::init(self, sample_rate, control_hz, voices);
			self.midi_mut().set_mono_style(MonoStyle::of(mono)); // (mono: the engine's family)
		}
		fn reset(&mut self) {
			TimedMidi::reset(self);
		}
		fn ump(&mut self, frame: u64, words: &[u32; 4], note_id: i32) {
			let _ = TimedMidi::ump(self, frame, words, note_id);
		}
		fn advance(&mut self, frame: u64) {
			TimedMidi::advance(self, frame);
		}
		fn voices(&self) -> &[NoteControls] {
			self.midi().voices()
		}
		fn globals(&self) -> InstrumentControls {
			self.midi().globals()
		}
		fn ended(&mut self, ids: &mut [i32], tail_frames: u64, idle: bool) -> i32 {
			TimedMidi::ended(self, ids, tail_frames, idle)
		}
		fn set_mono(&mut self, on: bool) {
			self.midi_mut().set_mono(on);
		}
	}
}

/// a PC component's MIDI tables, the defaults: 1024 events queued, 64 note ids, 512 messages a step
/// (AWVA_MIDI_QUEUE, AWVA_NOTE_IDS, AWVA_MIDI_STEP_QUEUE when awva_add_component picks a profile)
#[cfg(feature = "pc")]
pub type FullMidi = crate::midi::timed::TimedMidi<1024, 64, { 2 * 1024 + 64 }, 512>;
/// a package's (component/CMakeLists.txt AWVA_PACKAGE_MIDI: 256, 16, 256): the tables an embedded
/// host's slots and a virtual device take, the descriptor says them to every host
#[cfg(feature = "pc")]
pub type PackageMidi = crate::midi::timed::TimedMidi<256, 16, { 2 * 256 + 16 }, 256>;

/// The hot region: the component's state (shim.h: Pub, then Own). Two parts, never one reference
/// over both: what the audio thread's calls own (`*mut` state), and what any thread reads (`const`
/// state: published.rs, N values: the engine's parameters, then "output"), which those calls
/// publish after each change.
#[repr(C)]
pub struct State<E, M, const N: usize> {
	published: Published<N>,
	own: Own<E, M>,
}

/// The audio thread's part of the state
#[repr(C)]
struct Own<E, M> {
	/// the control steps in integer frames, the notes and their host ids (none: embedded)
	midi: M,
	/// the engine block being played out (the engines are mono: nsc_desc.channels 1)
	buf: [f32; BLOCK],
	/// its frames played out (BLOCK: none left)
	pos: i32,
	/// frames process() has given out
	played: u64,
	g: InstrumentControls,
	/// frames rendered by process()
	frame: u64,
	sample_rate: i32,
	keep_denormals: i32,
	engine: E,
}

impl<E: Engine, M: Midi, const N: usize> State<E, M, N> {
	const NP: usize = E::PARAMS.len();
	/// the parameters' declared defaults, their values after init(): what a preset that lacks one
	/// gives it
	const DEFAULTS: [f32; N] = {
		let mut d = [OUTPUT.def; N];
		let mut i = 0;
		while i < E::PARAMS.len() {
			d[i] = E::PARAMS[i].def;
			i += 1;
		}
		d
	};
	const CHECKS: () = {
		assert!(N == E::PARAMS.len() + 1, "N: the engine's parameters, then output");
		assert!(E::PARAMS.len() <= MAX_PARAMS, "at most MAX_PARAMS parameters");
		assert!(core::mem::align_of::<Self>() <= 64, "the regions are 64-byte aligned");
		assert!(E::INFO.max_voices >= 1 && E::INFO.max_voices <= 16, "16 voices at most");
		assert!(E::INFO.min_rate >= MIN_RATE && E::INFO.min_rate < MAX_RATE, "min_rate: 11025 Hz or more, under MAX_RATE");
		assert!(E::INFO.led != 0 && E::INFO.led <= 0xff_ffff, "an engine declares its colour, not 0");
		let n = E::INFO.short_name.to_bytes().len();
		assert!(n >= 1 && n <= 6, "a short name of 1 to 6 characters");
	};
}

/// The audio thread's call: its part to change, and the published part to publish to (two
/// disjoint fields: a reader's `&Published` never overlaps the `&mut`)
///
/// # Safety
/// p is the hot region init() set up (or zero-filled memory, before init()); the audio thread's.
#[inline(always)]
unsafe fn parts<'a, E, M, const N: usize>(p: *mut c_void) -> (&'a mut Own<E, M>, &'a Published<N>) {
	let p = p as *mut State<E, M, N>;
	unsafe { (&mut (*p).own, &(*p).published) } // (places through the pointer: no reference to the whole)
}
/// A read, from any thread: the published part only
///
/// # Safety
/// p is an instance's hot region (init() done).
#[inline(always)]
unsafe fn published<'a, E, M, const N: usize>(p: *const c_void) -> &'a Published<N> {
	unsafe { &(*(p as *const State<E, M, N>)).published }
}

/// every value and the preset as the engine has them now, and the heroes (None: none
/// from a file), as one change
fn publish_sound<E: Engine, M, const N: usize>(s: &Own<E, M>, p: &Published<N>, heroes: Option<&[u8]>) {
	let w = p.write();
	for i in 0..E::PARAMS.len() {
		w.value(i, s.engine.param(i));
	}
	w.preset(s.engine.preset());
	w.heroes(heroes);
}

// --- the tables ----------------------------------------------------------------------------

const fn ptr(s: &'static CStr) -> *const c_char {
	s.as_ptr()
}
const fn opt(s: Option<&'static CStr>) -> *const c_char {
	match s {
		Some(s) => s.as_ptr(),
		None => core::ptr::null(),
	}
}
const fn text(s: &'static CStr) -> *const c_char {
	if cfg!(feature = "no-param-text") { core::ptr::null() } else { s.as_ptr() }
}

/// "output", the component's own parameter after the engine's (0 .. 2, default 1)
const OUTPUT: ParamDesc = ParamDesc {
	name: c"output",
	group: c"output",
	min: 0.0,
	max: 2.0,
	kind: awva_dsp::ParamKind::Continuous,
	def: 1.0,
	text: param_text::OUTPUT,
};

const fn param(d: &ParamDesc) -> NscParam {
	NscParam {
		id: fnv1a(d.name.to_bytes()),
		name: ptr(d.name),
		group: ptr(d.group),
		min: d.min,
		max: d.max,
		kind: d.kind as i32,
		def: d.def,
		label: text(d.text.label),
		hover: text(d.text.hover),
		icon: text(d.text.icon),
	}
}

/// the parameters' table: the engine's, then "output" (N = its count + 1)
pub const fn params<E: Engine, const N: usize>() -> [NscParam; N] {
	assert!(N == E::PARAMS.len() + 1);
	let mut r = [param(&OUTPUT); N];
	let mut i = 0;
	while i < E::PARAMS.len() {
		r[i] = param(&E::PARAMS[i]);
		i += 1;
	}
	r
}

const fn heroes_ptrs(h: &[Option<&'static CStr>; 8]) -> [*const c_char; NSC_MAX_HEROES] {
	let mut r = [core::ptr::null(); NSC_MAX_HEROES];
	let mut k = 0;
	while k < NSC_MAX_HEROES {
		r[k] = opt(h[k]);
		k += 1;
	}
	r
}

/// the presets' table (N: their count, 1 when there are none)
pub const fn presets<E: Engine, const N: usize>() -> [NscPreset; N] {
	let mut r = [NscPreset { name: core::ptr::null(), heroes: [core::ptr::null(); NSC_MAX_HEROES] }; N];
	let mut i = 0;
	while i < E::PRESETS.len() {
		let p = &E::PRESETS[i];
		r[i].name = ptr(p.name);
		r[i].heroes = heroes_ptrs(match &p.heroes {
			Some(h) => h,
			None => &E::INFO.heroes,
		});
		i += 1;
	}
	r
}

/// the presets' params_hash (awva/preset.h schema_hash): the engine's parameters, without output
pub const fn preset_hash<E: Engine>() -> u32 {
	schema_hash(E::PARAMS)
}

/// the descriptor's schema_hash: every parameter, output included
pub const fn schema<E: Engine>() -> u32 {
	let mut h = preset_hash::<E>();
	h = fnv1a_word(h, fnv1a(OUTPUT.name.to_bytes()));
	h = fnv1a_word(h, OUTPUT.min.to_bits());
	h = fnv1a_word(h, OUTPUT.max.to_bits());
	fnv1a_word(h, OUTPUT.kind as u32)
}

const fn region<T>() -> u32 {
	core::mem::size_of::<T>() as u32 // (0: none; an empty region is still passed)
}

/// the descriptor (shim.h make_desc)
pub const fn desc<E: Engine, M: Midi, const N: usize>(
	params: &'static [NscParam],
	presets: &'static [NscPreset],
	uid: &'static CStr,
) -> NscDesc {
	let () = State::<E, M, N>::CHECKS;
	let i = &E::INFO;
	NscDesc {
		magic: NSC_MAGIC,
		abi: NSC_ABI,
		id: ptr(i.name),
		uid: ptr(uid),
		name: match i.title {
			Some(t) => ptr(t),
			None => ptr(i.name),
		},
		short_name: ptr(i.short_name),
		summary: ptr(i.summary),
		version: ptr(VERSION),
		schema_hash: schema::<E>(),
		inputs: i.inputs,
		channels: 1,
		colour: i.led,
		max_voices: i.max_voices,
		cost: i.cost,
		tail_seconds: i.tail_seconds,
		min_rate: i.min_rate,
		max_rate: MAX_RATE,
		hot_bytes: region::<State<E, M, N>>(),
		stream_bytes: region::<E::Stream>(),
		bulk_bytes: region::<E::Bulk>(),
		num_params: params.len() as i32,
		num_presets: E::PRESETS.len() as i32,
		params: params.as_ptr(),
		presets: presets.as_ptr(),
		heroes: heroes_ptrs(&i.heroes),
		max_events: M::MAX_EVENTS,
		max_note_ids: M::MAX_NOTE_IDS,
		max_notes: M::MAX_NOTES,
		mono: i.mono as i32,
	}
}

/// the component (shim.h component_)
pub const fn component<E: Engine, M: Midi, const N: usize>(desc: &'static NscDesc) -> NscComponent {
	NscComponent {
		desc,
		init: init::<E, M, N>,
		reset: reset::<E, M, N>,
		mode: mode::<E, M, N>,
		process: process::<E, M, N>,
		process_voices: process_voices::<E, M, N>,
		active_voices: active_voices::<E, M, N>,
		ended: ended::<E, M, N>,
		voices: voices::<E, M, N>,
		preset: preset::<E, M, N>,
		set_preset: set_preset::<E, M, N>,
		param: param_value::<E, M, N>,
		set_param: set_param::<E, M, N>,
		param_index: param_index::<E>,
		load_preset: load_preset::<E, M, N>,
		save_preset: save_preset::<E, M, N>,
		load_values: load_values::<E, M, N>,
	}
}

/// The tables every profile of an engine shares: `nsc_tables!(Engine, "id")` in the engine's
/// crate makes the module `nsc_tables` (its parameters, presets and uid "com.sorbet-ai.awva.<id>").
#[macro_export]
macro_rules! nsc_tables {
	($E:ty, $id:literal) => {
		pub mod nsc_tables {
			use super::*;
			/// the values: the engine's parameters, then output
			pub const NP: usize = <$E as $crate::engine::Engine>::PARAMS.len() + 1;
			const NPR: usize = {
				let n = <$E as $crate::engine::Engine>::PRESETS.len();
				if n > 0 { n } else { 1 }
			};
			pub static PARAMS: [$crate::abi::NscParam; NP] = $crate::shim::params::<$E, NP>();
			pub static PRESETS: [$crate::abi::NscPreset; NPR] = $crate::shim::presets::<$E, NPR>();
			pub const UID: &core::ffi::CStr =
				match core::ffi::CStr::from_bytes_with_nul(concat!("com.sorbet-ai.awva.", $id, "\0").as_bytes()) {
					Ok(c) => c,
					Err(_) => panic!("an id without NUL"),
				};
		}
	};
}

/// One profile of an engine's component as an exported, constant table:
/// `nsc_component!(Engine, awva_<id>_<profile>, <Midi>)` (after `nsc_tables!`). The symbol is what
/// the hosts' entry (component/CMakeLists.txt, a board module's nsc_entry) returns.
#[macro_export]
macro_rules! nsc_component {
	($E:ty, $sym:ident, $M:ty) => {
		#[allow(non_upper_case_globals)]
		#[unsafe(no_mangle)]
		pub static $sym: $crate::abi::NscComponent = {
			static DESC: $crate::abi::NscDesc =
				$crate::shim::desc::<$E, $M, { nsc_tables::NP }>(&nsc_tables::PARAMS, &nsc_tables::PRESETS, nsc_tables::UID);
			$crate::shim::component::<$E, $M, { nsc_tables::NP }>(&DESC)
		};
	};
}

// --- the functions (nsc.h nsc_component) ---------------------------------------------------

/// 0; -1: a configuration it can't run (a rate, a control rate or a voice count out of range:
/// nothing done)
unsafe extern "C" fn init<E: Engine, M: Midi, const N: usize>(
	state: *mut c_void,
	stream: *mut c_void,
	bulk: *mut c_void,
	c: *const NscConfig,
) -> i32 {
	if c.is_null() {
		return -1;
	}
	let c = unsafe { *c };
	let (sr, hz, nv) = (c.sample_rate, c.control_hz, c.voices);
	if sr < E::INFO.min_rate || sr > MAX_RATE || hz < 0 || hz > sr || nv < 1 || nv > E::INFO.max_voices {
		return -1;
	}
	// in place: the region is zero-filled (or this component's state); every field written
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	s.midi.init(sr, hz, nv, E::INFO.mono);
	s.buf = [0.0; BLOCK];
	s.pos = BLOCK as i32;
	s.played = 0;
	s.g = INSTRUMENT_AT_REST;
	s.frame = 0;
	s.sample_rate = sr;
	s.keep_denormals = 0;
	// the engine from zeros, as the C++ shim value-initializes it
	unsafe { core::ptr::write_bytes(&mut s.engine as *mut E, 0, 1) };
	s.engine.init(stream as *mut E::Stream, bulk as *mut E::Bulk, sr, nv as usize);
	publish_sound(s, p, None);
	let w = p.write();
	w.value(State::<E, M, N>::NP, 1.0); // (output)
	w.voices(nv);
	drop(w);
	p.set_active(s.engine.active_voices());
	0
}

/// silence, the parameters and the preset kept; the notes' ids end
unsafe extern "C" fn reset<E: Engine, M: Midi, const N: usize>(state: *mut c_void) {
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	s.midi.reset(); // (afresh, mono kept; the notes' ids end: ended() hands them out)
	s.g = INSTRUMENT_AT_REST;
	s.frame = 0;
	s.pos = BLOCK as i32;
	s.played = 0;
	s.engine.reset();
	p.set_active(s.engine.active_voices());
}

unsafe extern "C" fn mode<E: Engine, M: Midi, const N: usize>(state: *mut c_void, which: i32, value: i32) -> i32 {
	let (s, _) = unsafe { parts::<E, M, N>(state) };
	if which == NSC_MODE_MONO {
		if M::EMBEDDED {
			return 0;
		}
		s.midi.set_mono(value != 0);
		return 1;
	}
	if which == NSC_MODE_KEEP_DENORMALS {
		s.keep_denormals = (value != 0) as i32;
		return 1;
	}
	0
}

/// the host's floating-point mode for a call: subnormals flushed on a PC unless kept
/// (no_denormals.h; the board keeps its mode either way)
#[cfg(feature = "pc")]
fn fp_mode(keep: i32) -> crate::denormals::ScopedNoDenormals {
	crate::denormals::ScopedNoDenormals::new(keep == 0)
}
#[cfg(not(feature = "pc"))]
fn fp_mode(_keep: i32) -> KeptMode {
	KeptMode
}
/// (the board's mode, as it is)
#[cfg(not(feature = "pc"))]
struct KeptMode;

/// the output level: at 1 nothing is touched (the engine's samples, bit for bit)
#[inline(always)]
fn level(output: f32, out: &mut [f32; BLOCK]) {
	if output == 1.0 {
		return;
	}
	for x in out.iter_mut() {
		*x *= output;
	}
}

/// one engine block: the engine at its scale, then OUTPUT_SCALE (adapter.h process)
#[inline(always)]
fn render<E: Engine>(e: &mut E, vc: &[NoteControls], g: &InstrumentControls, out: &mut [f32; BLOCK]) {
	e.process(vc, g, out);
	for x in out.iter_mut() {
		*x *= OUTPUT_SCALE;
	}
}

/// frames of output: the events at their frames, the engine's blocks rendered as they are due
unsafe extern "C" fn process<E: Engine, M: Midi, const N: usize>(
	state: *mut c_void,
	frames: i32,
	ev: *const NscEvent,
	n: i32,
	out: *const *mut f32,
) {
	let frames = frames.max(0) as usize;
	// (no frames: the output isn't touched, its pointers may be anything)
	let out0: &mut [f32] = if frames > 0 { unsafe { core::slice::from_raw_parts_mut(*out, frames) } } else { &mut [] };
	if M::EMBEDDED {
		// (no MIDI side: silence)
		out0.fill(0.0);
		return;
	}
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	let _fp = fp_mode(s.keep_denormals);
	let output = p.value(State::<E, M, N>::NP);
	let events: &[NscEvent] = if n > 0 && !ev.is_null() { unsafe { core::slice::from_raw_parts(ev, n as usize) } } else { &[] };
	for e in events {
		// (a late event, before this call: at its own frame, whose step hasn't run yet)
		let last = if frames > 0 { frames as i32 - 1 } else { 0 };
		let f = if e.frame < -(BLOCK as i32) { -(BLOCK as i32) } else { e.frame.min(last) };
		let at = s.played as i64 + f as i64;
		s.midi.ump(if at < 0 { 0 } else { at as u64 }, &e.words, e.note_id);
	}
	let mut i = 0usize;
	while i < frames {
		if s.pos == BLOCK as i32 {
			s.midi.advance(s.frame); // (the steps due by this block's start)
			s.g = s.midi.globals();
			let Own { midi, buf, engine, g, .. } = &mut *s;
			render(engine, midi.voices(), g, buf);
			level(output, buf);
			p.set_active(engine.active_voices());
			s.frame += BLOCK as u64;
			s.pos = 0;
		}
		let pos = s.pos as usize;
		let k = (frames - i).min(BLOCK - pos);
		out0[i..i + k].copy_from_slice(&s.buf[pos..pos + k]);
		i += k;
		s.pos += k as i32;
		s.played += k as u64;
	}
}

/// one block of the host's own voices (an embedded host's way in)
unsafe extern "C" fn process_voices<E: Engine, M: Midi, const N: usize>(
	state: *mut c_void,
	vc: *const NscVoice,
	g: *const NscGlobals,
	out: *const *mut f32,
) {
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	let _fp = fp_mode(s.keep_denormals);
	let vc = unsafe { core::slice::from_raw_parts(vc, s.engine.voices()) };
	let out0 = unsafe { &mut *(*out as *mut [f32; BLOCK]) };
	render(&mut s.engine, vc, unsafe { &*g }, out0);
	level(p.value(State::<E, M, N>::NP), out0);
	p.set_active(s.engine.active_voices());
}

// The reads (const state, any thread): the published part (published.rs)

unsafe extern "C" fn active_voices<E: Engine, M: Midi, const N: usize>(state: *const c_void) -> i32 {
	unsafe { published::<E, M, N>(state) }.active()
}

/// the host's note ids of the notes that ended
unsafe extern "C" fn ended<E: Engine, M: Midi, const N: usize>(state: *mut c_void, ids: *mut i32, max: i32) -> i32 {
	if M::EMBEDDED || max <= 0 || ids.is_null() {
		return 0;
	}
	let (s, _) = unsafe { parts::<E, M, N>(state) };
	let tail = (E::INFO.tail_seconds as f64 * s.sample_rate as f64) as u64;
	let idle = s.engine.active_voices() == 0;
	let ids = unsafe { core::slice::from_raw_parts_mut(ids, max as usize) };
	s.midi.ended(ids, tail, idle)
}

unsafe extern "C" fn voices<E: Engine, M: Midi, const N: usize>(state: *const c_void) -> i32 {
	unsafe { published::<E, M, N>(state) }.voices()
}

unsafe extern "C" fn preset<E: Engine, M: Midi, const N: usize>(state: *const c_void) -> i32 {
	unsafe { published::<E, M, N>(state) }.preset()
}

unsafe extern "C" fn set_preset<E: Engine, M: Midi, const N: usize>(state: *mut c_void, i: i32) {
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	s.engine.set_preset(i);
	publish_sound(s, p, None); // (a factory preset's heroes are its own)
}

/// parameter i's value (the engine's, then output; 0 for no such index)
unsafe extern "C" fn param_value<E: Engine, M: Midi, const N: usize>(state: *const c_void, i: i32) -> f32 {
	match usize::try_from(i) {
		Ok(i) if i <= State::<E, M, N>::NP => unsafe { published::<E, M, N>(state) }.value(i),
		_ => 0.0,
	}
}

/// the write rule (params.h write_param): NaN ignored, clamped, steps rounded
unsafe extern "C" fn set_param<E: Engine, M: Midi, const N: usize>(state: *mut c_void, i: i32, v: f32) -> i32 {
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	let np = State::<E, M, N>::NP;
	let Ok(i) = usize::try_from(i) else { return 0 };
	if i > np || v.is_nan() {
		return 0;
	}
	if i == np {
		p.write().value(np, v.clamp(0.0, 2.0)); // (output)
		return 1;
	}
	if !s.engine.set_param(i, v) {
		return 0;
	}
	p.write().value(i, s.engine.param(i)); // (set_param writes parameter i alone: engine.rs)
	1
}

unsafe extern "C" fn param_index<E: Engine>(id: u32) -> i32 {
	for (i, d) in E::PARAMS.iter().enumerate() {
		if fnv1a(d.name.to_bytes()) == id {
			return i as i32;
		}
	}
	if fnv1a(OUTPUT.name.to_bytes()) == id { E::PARAMS.len() as i32 } else { -1 }
}

/// every engine parameter's value at once, as a preset gives them (preset.h resolve's rule)
unsafe extern "C" fn load_values<E: Engine, M: Midi, const N: usize>(state: *mut c_void, values: *const f32, count: i32) -> i32 {
	let (s, p) = unsafe { parts::<E, M, N>(state) };
	let np = State::<E, M, N>::NP;
	if values.is_null() || count != np as i32 {
		return 0;
	}
	let values = unsafe { core::slice::from_raw_parts(values, np) };
	let mut v = State::<E, M, N>::DEFAULTS;
	for i in 0..np {
		if !values[i].is_nan() {
			let _ = write_param(&E::PARAMS[i], &mut v[i], values[i]);
		}
	}
	s.engine.load_params(&v[..np], -1);
	publish_sound(s, p, None); // (the host keeps a preset's heroes)
	1
}

const EMBEDDED_NO_PRESETS: &CStr = c"no preset files in an embedded component (load_values)";

/// a preset by name (awva/preset.h resolve); refused with nothing changed when it isn't one
#[allow(clippy::extra_unused_type_parameters)] // (E: the PC's preset files)
unsafe extern "C" fn load_preset<E: Engine, M: Midi, const N: usize>(
	state: *mut c_void,
	json: *const c_char,
	length: u32,
	report: *mut NscPresetReport,
) -> i32 {
	let mut r = NscPresetReport { loaded: 0, exact: 0, clamped: 0, skipped: 0, missing: 0, error: core::ptr::null() };
	if M::EMBEDDED || cfg!(not(feature = "pc")) {
		r.error = EMBEDDED_NO_PRESETS.as_ptr();
	} else {
		#[cfg(feature = "pc")]
		{
			let (s, p) = unsafe { parts::<E, M, N>(state) };
			let text: Option<&[u8]> =
				if json.is_null() { None } else { Some(unsafe { core::slice::from_raw_parts(json as *const u8, length as usize) }) };
			pc_presets::load::<E, M, N>(s, p, text, &mut r);
		}
	}
	#[cfg(not(feature = "pc"))]
	let _ = (state, json, length);
	if !report.is_null() {
		unsafe { *report = r };
	}
	r.loaded
}

/// the current values as a preset (awva-preset/1 JSON), its length; 0 if it didn't fit
#[allow(clippy::extra_unused_type_parameters)] // (E: the PC's preset files)
unsafe extern "C" fn save_preset<E: Engine, M: Midi, const N: usize>(
	state: *const c_void,
	title: *const c_char,
	out: *mut c_char,
	capacity: u32,
) -> u32 {
	if M::EMBEDDED || out.is_null() || capacity == 0 {
		return 0;
	}
	#[cfg(feature = "pc")]
	{
		let p = unsafe { published::<E, M, N>(state) };
		let title = if title.is_null() { c"" } else { unsafe { CStr::from_ptr(title) } };
		let out = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, capacity as usize) };
		pc_presets::save::<E, N>(p, title, out)
	}
	#[cfg(not(feature = "pc"))]
	{
		let _ = (state, title);
		0
	}
}

#[cfg(feature = "pc")]
mod pc_presets {
	use super::*;
	use crate::engine::heroes_of;
	use crate::preset::{self, Error, Preset, Resolved};

	pub(super) fn load<E: Engine, M: Midi, const N: usize>(
		s: &mut Own<E, M>,
		pb: &Published<N>,
		json: Option<&[u8]>,
		r: &mut NscPresetReport,
	) {
		let np = State::<E, M, N>::NP;
		let mut p = Preset::new();
		let err = match json {
			Some(j) => preset::read(j, &mut p),
			None => Error::Syntax,
		};
		if err != Error::None {
			r.error = preset::error_name(err).as_ptr();
			return;
		}
		let mut values = [0.0f32; N];
		let mut res = Resolved::new();
		let defaults = &State::<E, M, N>::DEFAULTS[..np];
		preset::resolve(&p, E::INFO.name.to_bytes(), preset_hash::<E>(), E::PARAMS, defaults, &mut values[..np], &mut res);
		if res.refused {
			r.error = c"another engine's preset".as_ptr();
			return;
		}
		s.engine.load_params(&values[..np], -1);
		// its heroes, the ones that are this engine's parameters (none written: the engine's)
		let mut heroes = [0u8; NSC_MAX_HEROES];
		let mut n = 0;
		for hero in &p.heroes[..p.num_heroes] {
			if let Some(i) = E::PARAMS.iter().position(|d| d.name.to_bytes() == hero.as_bytes())
				&& n < NSC_MAX_HEROES
			{
				heroes[n] = i as u8;
				n += 1;
			}
		}
		publish_sound(s, pb, (p.num_heroes > 0).then_some(&heroes[..n]));
		r.loaded = 1;
		r.exact = res.exact as i32;
		r.clamped = res.num_clamped as i32;
		r.skipped = res.num_skipped as i32;
		r.missing = res.num_missing as i32;
	}

	fn add_hero(p: &mut Preset, name: &[u8]) {
		if p.num_heroes < preset::MAX_HEROES {
			p.heroes[p.num_heroes].set(name);
			p.num_heroes += 1;
		}
	}

	/// the published sound (one moment of it) as a preset file
	pub(super) fn save<E: Engine, const N: usize>(pb: &Published<N>, title: &CStr, out: &mut [u8]) -> u32 {
		let now = pb.snapshot();
		let mut p = Preset::new();
		p.engine.set(E::INFO.name.to_bytes());
		p.version.set(VERSION.to_bytes());
		p.params_hash = preset_hash::<E>();
		p.has_hash = true;
		p.title.set(title.to_bytes());
		match now.heroes {
			Some((h, n)) if now.preset < 0 => {
				for &i in &h[..n] {
					add_hero(&mut p, E::PARAMS[i as usize].name.to_bytes());
				}
			}
			_ => {
				let named = usize::try_from(now.preset).ok().and_then(|i| E::PRESETS.get(i)).map(|x| x.name);
				for n in heroes_of::<E>(named).iter().flatten() {
					add_hero(&mut p, n.to_bytes());
				}
			}
		}
		for (d, &v) in E::PARAMS.iter().zip(&now.values) {
			p.add_param(d.name.to_bytes(), v);
		}
		preset::write(&p, out) as u32
	}
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use crate::engine::EngineInfo;
	use awva_dsp::{ParamKind, ParamText};

	/// an engine of two parameters and one number of state, halved each block (its output)
	struct Tiny {
		p: [f32; 2],
		x: f32,
	}
	const TEXT: ParamText = ParamText { label: c"x", hover: c"x", icon: c"level" };
	// SAFETY: plain numbers: zeroed memory is a value
	unsafe impl Engine for Tiny {
		const INFO: EngineInfo = EngineInfo {
			name: c"tiny",
			title: None,
			short_name: c"tiny",
			summary: c"a test engine",
			inputs: 0,
			max_voices: 1,
			tail_seconds: 0.0,
			cost: 1.0,
			led: 0x102030,
			mono: MonoFamily::Glide,
			heroes: [None; 8],
			min_rate: MIN_RATE,
		};
		const PARAMS: &'static [ParamDesc] = &[
			ParamDesc { name: c"a", group: c"g", min: 0.0, max: 1.0, kind: ParamKind::Continuous, def: 0.25, text: TEXT },
			ParamDesc { name: c"b", group: c"g", min: 0.0, max: 1.0, kind: ParamKind::Continuous, def: 0.5, text: TEXT },
		];
		type Stream = ();
		type Bulk = ();
		fn init(&mut self, _: *mut (), _: *mut (), _: i32, _: usize) {
			self.p = [0.25, 0.5];
			self.x = 32.0 * f32::MIN_POSITIVE;
		}
		fn reset(&mut self) {}
		fn process(&mut self, _: &[NoteControls], _: &InstrumentControls, out: &mut [f32; BLOCK]) {
			self.x *= 0.5;
			out.fill(self.x);
		}
		fn active_voices(&self) -> i32 {
			0
		}
		fn voices(&self) -> usize {
			1
		}
		fn param(&self, i: usize) -> f32 {
			self.p[i]
		}
		fn param_mut(&mut self, i: usize) -> &mut f32 {
			&mut self.p[i]
		}
	}
	crate::nsc_tables!(Tiny, "tiny");
	crate::nsc_component!(Tiny, awva_tiny_embedded, NoMidi);

	#[repr(C, align(64))]
	struct Hot([u8; 4096]);

	fn init(hot: &mut Hot, rate: i32) {
		let c = NscConfig { sample_rate: rate, control_hz: 0, voices: 1 };
		let none = core::ptr::null_mut();
		assert_eq!(unsafe { (awva_tiny_embedded.init)(hot.0.as_mut_ptr() as *mut c_void, none, none, &c) }, 0);
	}

	#[test]
	fn the_hot_region_holds_the_engines_parameters_not_the_most_an_engine_may_have() {
		let d = unsafe { &*awva_tiny_embedded.desc };
		// the engine, the block, the controls and the counters, and 3 published values (2 and output)
		let own = core::mem::size_of::<Own<Tiny, NoMidi>>();
		assert!((d.hot_bytes as usize) <= own + 64, "hot_bytes {} for an engine of 2 parameters (its own part {own})", d.hot_bytes);
	}

	#[test]
	fn init_again_keeps_the_published_count_going_forward_and_a_missing_value_is_its_default() {
		let mut hot = std::boxed::Box::new(Hot([0; 4096]));
		init(&mut hot, 48000);
		let state = hot.0.as_mut_ptr() as *mut c_void;
		assert_eq!(unsafe { (awva_tiny_embedded.set_param)(state, 0, 1.0) }, 1);
		let count = |hot: &Hot| u32::from_ne_bytes(hot.0[..4].try_into().unwrap());
		let before = count(&hot);
		init(&mut hot, 44100);
		assert!(count(&hot) > before && count(&hot).is_multiple_of(2));
		let state = hot.0.as_mut_ptr() as *mut c_void;
		assert_eq!(unsafe { (awva_tiny_embedded.param)(state, 0) }, 0.25);
		assert_eq!(unsafe { (awva_tiny_embedded.load_values)(state, [1.0, f32::NAN].as_ptr(), 2) }, 1);
		assert_eq!(unsafe { (awva_tiny_embedded.param)(state, 1) }, 0.5); // (NaN: the default)
		assert_eq!(unsafe { (awva_tiny_embedded.param)(state, 0) }, 1.0);
	}

	/// The subnormal flush (denormals.rs) is two asm blocks around the engine's own code, which
	/// stdarch calls undefined (the compiler may move float operations across them). Kept, by the
	/// argument in denormals.rs; this pins what the build does: the engine's arithmetic inside a
	/// PC call is flushed unless KEEP_DENORMALS is set. Embedded builds keep the caller's
	/// mode in both cases. The host's mode must be back after each call.
	#[test]
	#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
	fn the_engine_obeys_the_profiles_denormal_mode_and_restores_the_hosts_mode() {
		let host_ieee = || core::hint::black_box(f32::MIN_POSITIVE) * core::hint::black_box(0.5f32) > 0.0;
		for keep in [0, 1] {
			let mut hot = std::boxed::Box::new(Hot([0; 4096]));
			init(&mut hot, 48000);
			let state = hot.0.as_mut_ptr() as *mut c_void;
			assert_eq!(unsafe { (awva_tiny_embedded.mode)(state, NSC_MODE_KEEP_DENORMALS, keep) }, 1);
			let vc = [awva_dsp::NOTE_AT_REST; 1];
			let mut out = [1.0f32; BLOCK];
			let mut block = || {
				let outs = [out.as_mut_ptr()];
				unsafe {
					(awva_tiny_embedded.process_voices)(
						state,
						vc.as_ptr() as *const NscVoice,
						&INSTRUMENT_AT_REST as *const _ as *const NscGlobals,
						outs.as_ptr(),
					)
				};
				assert!(host_ieee(), "the host's mode after the call");
				out[0] // (the engine's x, then OUTPUT_SCALE: x / 4)
			};
			assert_eq!(block(), 4.0 * f32::MIN_POSITIVE);
			assert_eq!(block(), 2.0 * f32::MIN_POSITIVE);
			assert_eq!(block(), f32::MIN_POSITIVE);
			let fourth = block(); // (half the smallest normal: a subnormal, or 0 flushed)
			if cfg!(feature = "pc") && keep == 0 {
				assert_eq!(fourth, 0.0);
			} else {
				assert_eq!(fourth, 0.5 * f32::MIN_POSITIVE);
			}
		}
	}

	/// a component built by plain cargo reports tools/commit.cmake's version, as the CMake build's
	/// (git describe of awva's checkout; "unknown" only where git can't read it)
	#[test]
	fn the_version_is_awvas_git_describe_under_plain_cargo_too() {
		if std::env::var_os("AWVA_VERSION").is_some() {
			return; // (a version given: the build's)
		}
		let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
		let git = std::process::Command::new("git").arg("-C").arg(&root).args(["describe", "--always"]).output();
		let described = git.ok().filter(|o| o.status.success() && root.join(".git").exists());
		let v = VERSION.to_str().unwrap();
		match described {
			Some(o) => assert_eq!(v.trim_end_matches("-dirty"), std::string::String::from_utf8_lossy(&o.stdout).trim()),
			None => assert_eq!(v, "unknown"),
		}
	}
}
