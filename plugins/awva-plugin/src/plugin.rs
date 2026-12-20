// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugin's parts as clack has them:
//!   Shared       what every thread sees: the instance's reads, its home while inactive (Live: the
//!                instance, which the audio thread takes while active), the values a loaded preset
//!                or state brings, the editor's changes on their way to the audio thread
//!   MainThread   presets, state, the editor, the host's rescans (state.rs, ports.rs, gui.rs)
//!   Audio        an active plugin's audio thread: notes, blocks, process() (audio.rs)
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};

use awva_host::abi::NscDesc;
use awva_host::{Component, Consumer, InitError, Instance, Producer, View, fx, ring, text};
use clack_extensions::params::{HostParams, ParamRescanFlags};
use clack_plugin::prelude::*;

use crate::gui::Gui;
use crate::ports::VoiceSource;

/// the voices an instance is initialized with (awva_render's default)
pub const MAX_VOICES: i32 = 10;
/// the mono parameter's id (an engine parameter's id is FNV-1a of its name: never 1, the tests check)
pub const MONO_ID: u32 = 1;
pub const VENDOR: &str = "Sorbet AI";
/// the plugins' version: awva's (Cargo.toml)
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// f32 values in atomics (a value as its bits; NaN: none)
pub fn load_f32(a: &AtomicU32) -> f32 {
	f32::from_bits(a.load(Ordering::Acquire))
}
pub fn store_f32(a: &AtomicU32, v: f32) {
	a.store(v.to_bits(), Ordering::Release)
}
fn nan_values(n: usize) -> Box<[AtomicU32]> {
	(0..n).map(|_| AtomicU32::new(f32::NAN.to_bits())).collect()
}

/// A sound loaded on the main thread (a preset, a preset file, a state), as the thread that plays
/// makes it: a preset file the component loads itself (its values and its heroes), or a factory
/// preset; then every value where it differs (the output level, the edits after a preset); and mono
pub struct Load {
	file: Option<Vec<u8>>,
	preset: i32,
	/// every parameter's value after it, by index
	values: Vec<f32>,
	mono: Option<bool>,
}

impl Load {
	/// a preset file, its values (every parameter's: read from it, the output level the plugin's)
	pub fn file(text: Vec<u8>, values: Vec<f32>, mono: Option<bool>) -> Load {
		Load { file: Some(text), preset: -1, values, mono }
	}
	/// factory preset i, then values (every parameter's)
	pub fn preset(i: i32, values: Vec<f32>, mono: Option<bool>) -> Load {
		Load { file: None, preset: i, values, mono }
	}
	/// into an instance (its thread's): the component's own calls, so it has the sound as it was
	/// made (its preset, its heroes)
	pub fn apply(&self, inst: &mut Instance) {
		if let Some(f) = &self.file {
			let _ = inst.load_preset(f); // (read before it was made: it loads)
		}
		if self.preset >= 0 {
			inst.set_preset(self.preset);
		}
		for (i, &v) in self.values.iter().enumerate() {
			if inst.param(i).to_bits() != v.to_bits() {
				inst.set_param(i, v);
			}
		}
		if let Some(m) = self.mono {
			inst.set_mono(m);
		}
	}
}

/// A load waiting for the audio thread (the plugin active); it stays here, applied, until the
/// next one replaces it (nothing is freed on the audio thread)
#[derive(Default)]
pub struct Pending {
	load: Option<Load>,
	/// the audio thread applied it
	taken: bool,
}

impl Pending {
	/// the load not yet applied
	fn waiting(&self) -> Option<&Load> {
		self.load.as_ref().filter(|_| !self.taken)
	}
}

/// One of the editor's changes, for the host (CLAP_EVENT_PARAM_GESTURE_BEGIN, _VALUE, _GESTURE_END)
#[derive(Clone, Copy, Default)]
pub struct GuiEv {
	pub kind: u16,
	pub id: u32,
	pub value: f64,
}

/// What plays the sound: the instance, and the editor's changes on their way to it. The main
/// thread's while the plugin is inactive (Shared::home), the audio thread's while it is active
/// (activate takes it, deactivate gives it back): the thread that has it is the one that may play
/// it and change it.
pub struct Live {
	pub inst: Instance,
	gui: Consumer<GuiEv>,
}

/// What every thread of the plugin sees
pub struct Shared<'a> {
	pub host: HostSharedHandle<'a>,
	/// the instance's reads, for any thread
	pub view: View,
	/// what plays the sound, while the plugin is inactive (None: the audio thread has it)
	pub home: Mutex<Option<Live>>,
	pub nv: i32,
	pub sr: AtomicI32,
	pub active: AtomicBool,
	pub mono: AtomicBool,
	/// the component's "output" parameter (not a preset's: the state keeps it)
	pub out_index: Option<usize>,
	/// a load waiting for the audio thread: the main thread writes it, the audio thread takes it
	/// when it can (try_lock: it never waits)
	pending: Mutex<Pending>,
	/// the audio thread applied a loaded preset or state: the host reads the values again
	pub rescan: AtomicBool,
	/// the editor's changes, its thread -> the audio thread (or the params flush: Live's end); 512
	/// ahead: dropped
	gui: Mutex<Producer<GuiEv>>,
	/// the editor's values not yet applied (NaN: none): set with its change, cleared when the audio
	/// thread (or the flush) applies it
	pub gui_val: Box<[AtomicU32]>,
	/// a preset the editor chose, for the main thread to load (-1: none)
	gui_preset: AtomicI32,
	/// the next CLAP note's id in the component (nsc_event.note_id; ours, as a host's may be -1)
	pub next_token: AtomicI32,
	/// the test extension's voice source (voice_controls.h), set while inactive
	pub source: Mutex<Option<VoiceSource>>,
	/// the master effects' values (awva-host's fx: the board's parameters), by index: the plugin
	/// keeps them here for every thread, the audio thread's effect takes the ones that changed
	pub fx: Box<[AtomicU32]>,
}

impl<'a> PluginShared<'a> for Shared<'a> {}

impl<'a> Shared<'a> {
	/// the shared part over an instance at 48 kHz (the host's rate comes with activate); Err: the
	/// component refused it
	pub fn new(host: HostSharedHandle<'a>, c: Component) -> Result<Shared<'a>, InitError> {
		let d = c.desc();
		let nv = MAX_VOICES.min(d.max_voices);
		let inst = Instance::new(c, 48000, nv)?;
		let n = c.params().len();
		let (gui_tx, gui_rx) = ring::new(512);
		Ok(Shared {
			host,
			view: inst.view(),
			nv,
			sr: AtomicI32::new(48000),
			active: AtomicBool::new(false),
			mono: AtomicBool::new(false),
			out_index: c.param_named("output"),
			pending: Mutex::new(Pending::default()),
			rescan: AtomicBool::new(false),
			gui: Mutex::new(gui_tx),
			gui_val: nan_values(n),
			gui_preset: AtomicI32::new(-1),
			next_token: AtomicI32::new(0),
			source: Mutex::new(None),
			fx: fx::defaults().iter().map(|&v| AtomicU32::new(v.to_bits())).collect(),
			home: Mutex::new(Some(Live { inst, gui: gui_rx })),
		})
	}
	pub fn c(&self) -> Component {
		self.view.c()
	}
	pub fn d(&self) -> &'static NscDesc {
		self.c().desc()
	}
	/// what plays the sound, while it is the main thread's (the plugin inactive)
	pub fn home(&self) -> std::sync::MutexGuard<'_, Option<Live>> {
		self.home.lock().unwrap_or_else(|e| e.into_inner())
	}
	pub fn num_params(&self) -> usize {
		self.c().params().len()
	}
	/// a parameter's index by its id (None for mono)
	pub fn index_of(&self, id: u32) -> Option<usize> {
		if id == MONO_ID { None } else { self.c().param_index(id) }
	}

	fn pending(&self) -> MutexGuard<'_, Pending> {
		self.pending.lock().unwrap_or_else(|e| e.into_inner())
	}
	/// a load into the instance (its thread's)
	fn apply_load(&self, inst: &mut Instance, l: &Load) {
		l.apply(inst);
		self.mono.store(inst.mono(), Ordering::Release);
	}
	/// the waiting load, by the thread that plays (the audio thread before its next block): true if
	/// there was one; None: the main thread is writing one (it waits for the next call)
	pub fn apply_pending(&self, inst: &mut Instance) -> Option<bool> {
		let mut p = match self.pending.try_lock() {
			Ok(p) => p,
			Err(TryLockError::Poisoned(e)) => e.into_inner(),
			Err(TryLockError::WouldBlock) => return None,
		};
		Some(self.take_pending(&mut p, inst))
	}
	/// the waiting load, by the main thread at deactivate (the audio thread gone): true if there
	/// was one
	pub fn finish_pending(&self, inst: &mut Instance) -> bool {
		self.take_pending(&mut self.pending(), inst)
	}
	fn take_pending(&self, p: &mut Pending, inst: &mut Instance) -> bool {
		let Some(l) = p.waiting() else { return false };
		self.apply_load(inst, l);
		p.taken = true;
		true
	}
	/// a value as the host should see it: the editor's not yet applied, then a waiting load's,
	/// then the instance's
	pub fn value(&self, k: usize) -> f64 {
		let g = load_f32(&self.gui_val[k]);
		if !g.is_nan() {
			return g as f64;
		}
		let p = self.pending();
		match p.waiting() {
			Some(l) => l.values[k] as f64,
			None => self.view.param(k) as f64,
		}
	}
	pub fn mono_value(&self) -> f64 {
		let p = self.pending();
		let m = p.waiting().and_then(|l| l.mono).unwrap_or(self.mono.load(Ordering::Acquire));
		if m { 1.0 } else { 0.0 }
	}
	/// the factory preset the sound is (-1: none): the editor's choice not yet loaded, then a
	/// waiting load's, then the instance's
	pub fn preset(&self) -> i32 {
		let g = self.gui_preset.load(Ordering::Acquire);
		if g >= 0 {
			return g;
		}
		let p = self.pending();
		p.waiting().map_or_else(|| self.view.preset(), |l| l.preset)
	}
	pub fn output_now(&self) -> f32 {
		self.out_index.map_or(1.0, |i| self.value(i) as f32)
	}
	/// the master effects' values now
	pub fn fx_values(&self) -> [f32; fx::COUNT] {
		std::array::from_fn(|i| load_f32(&self.fx[i]))
	}
	/// an effect's value, by the effect's write rule (NaN: not written)
	pub fn set_fx(&self, i: usize, v: f32) {
		if let Some(w) = fx::stored_value(i, v) {
			store_f32(&self.fx[i], w);
		}
	}
	/// a parameter change, into the instance (its thread's)
	pub fn param(&self, inst: &mut Instance, id: u32, value: f64) {
		if let Some(k) = fx::index_of(id) {
			self.set_fx(k, value as f32);
			return;
		}
		if id == MONO_ID {
			inst.set_mono(value >= 0.5);
			self.mono.store(inst.mono(), Ordering::Release);
			return;
		}
		if let Some(i) = self.index_of(id) {
			inst.set_param(i, value as f32);
		}
	}

	/// the main thread (host: its handle there): the host reads the values again
	pub fn rescan_values(&self, host: &HostMainThreadHandle) {
		if let Some(hp) = host.get_extension::<HostParams>() {
			hp.rescan(host, ParamRescanFlags::VALUES);
		}
	}
	/// the main thread (host: its handle there): a sound, into the instance now while inactive,
	/// else by the audio thread before its next block
	pub fn load(&self, host: &HostMainThreadHandle, l: Load) {
		if let Some(live) = self.home().as_mut() {
			self.apply_load(&mut live.inst, &l);
		} else {
			let mut p = self.pending();
			p.load = Some(l); // (the one it replaces freed here)
			p.taken = false;
			drop(p);
			// (a sleeping instance takes it at the flush the host schedules)
			if let Some(hp) = self.host.get_extension::<HostParams>() {
				hp.request_flush(&self.host);
			}
			return;
		}
		self.rescan_values(host);
	}
	/// the sound as a preset file titled with its factory preset's name (the engine's, for none),
	/// its output level and mono, and the factory preset: the instance's, or a waiting load's (made
	/// in scratch: an instance at the plugin's rate, a scratch one of the main thread's)
	pub fn sound(&self, scratch: &mut Option<Instance>) -> Option<(Vec<u8>, f32, bool, i32)> {
		let title = |p: i32| usize::try_from(p).ok().and_then(|p| self.c().presets().get(p)).map_or(self.c().name(), |p| text(p.name));
		let mono = self.mono.load(Ordering::Acquire);
		let p = self.pending();
		let Some(l) = p.waiting() else {
			let preset = self.view.preset();
			let output = self.out_index.map_or(1.0, |o| self.view.param(o));
			return Some((self.view.save_preset(title(preset)), output, mono, preset));
		};
		let sx = self.scratch(scratch)?;
		l.apply(sx);
		let preset = sx.preset();
		Some((sx.save_preset(title(preset)), self.out_index.map_or(1.0, |o| l.values[o]), l.mono.unwrap_or(mono), preset))
	}
	/// the main thread's scratch instance, as new at the plugin's rate (for reading presets without
	/// touching the one playing)
	pub fn scratch<'s>(&self, scratch: &'s mut Option<Instance>) -> Option<&'s mut Instance> {
		let sr = self.sr.load(Ordering::Acquire);
		match scratch {
			Some(sx) => sx.init(sr, self.nv).ok()?,
			None => *scratch = Some(Instance::new(self.c(), sr, self.nv).ok()?),
		}
		scratch.as_mut()
	}

	// --- the editor's changes -----------------------------------------------------------------
	/// the editor's thread: a gesture or a value for the host, which is asked for a flush; false
	/// when 512 wait (dropped)
	pub fn gui_push(&self, kind: u16, id: u32, value: f64) -> bool {
		if self.gui.lock().unwrap_or_else(|e| e.into_inner()).push(GuiEv { kind, id, value }).is_err() {
			return false;
		}
		if let Some(hp) = self.host.get_extension::<HostParams>() {
			hp.request_flush(&self.host);
		}
		true
	}
	/// the editor's thread: parameter k's value v (settled), shown as the value until the audio
	/// thread applies it (gui_drain)
	pub fn gui_set(&self, k: usize, v: f32) {
		store_f32(&self.gui_val[k], v);
		if !self.gui_push(clap_sys::events::CLAP_EVENT_PARAM_VALUE, self.c().params()[k].id, v as f64) {
			self.gui_shown(k, v); // (dropped: never applied)
		}
	}
	/// the editor's thread: factory preset i chosen, loaded by the main thread at the host's callback
	/// (the editor's thread may be its own); the preset at once (preset())
	pub fn gui_select(&self, i: i32) {
		self.gui_preset.store(i, Ordering::Release);
		self.host.request_callback();
	}
	/// the main thread: a preset the editor chose and the main thread hasn't loaded yet, dropped (a
	/// load of the host's came after it)
	pub fn forget_editor_preset(&self) {
		self.gui_preset.store(-1, Ordering::Release);
	}
	/// the editor's value v of parameter k no longer shown (applied, or dropped), unless the editor
	/// has set another since
	fn gui_shown(&self, k: usize, v: f32) {
		let _ = self.gui_val[k].compare_exchange(v.to_bits(), f32::NAN.to_bits(), Ordering::AcqRel, Ordering::Acquire);
	}
	/// the thread that has what plays (the audio thread, or the flush while inactive): the editor's
	/// changes applied, and told to the host, at frame 0; true if there were any
	pub fn gui_drain(&self, live: &mut Live, out: &mut OutputEvents) -> bool {
		use clack_plugin::events::event_types::{ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent};
		let mut any = false;
		while let Some(e) = live.gui.pop() {
			any = true;
			let Some(id) = ClapId::from_raw(e.id) else { continue };
			match e.kind {
				clap_sys::events::CLAP_EVENT_PARAM_VALUE => {
					self.param(&mut live.inst, e.id, e.value);
					if let Some(k) = self.index_of(e.id) {
						self.gui_shown(k, e.value as f32);
					}
					let _ = out.try_push(ParamValueEvent::new(0, id, Pckn::match_all(), e.value));
				}
				clap_sys::events::CLAP_EVENT_PARAM_GESTURE_BEGIN => {
					let _ = out.try_push(ParamGestureBeginEvent::new(0, id));
				}
				_ => {
					let _ = out.try_push(ParamGestureEndEvent::new(0, id));
				}
			}
		}
		any
	}
}

/// The main thread's part
pub struct MainThread<'a> {
	pub shared: &'a Shared<'a>,
	pub host: HostMainThreadHandle<'a>,
	/// a scratch instance, for reading preset files without touching the one playing
	pub scratch: RefCell<Option<Instance>>,
	/// the editor, while the host has one
	pub gui: RefCell<Option<Gui>>,
	pub gui_scale: Cell<f64>,
	pub gui_size: Cell<(f32, f32)>, // points
}

impl<'a> MainThread<'a> {
	pub fn new(host: HostMainThreadHandle<'a>, shared: &'a Shared<'a>) -> MainThread<'a> {
		MainThread {
			shared,
			host,
			scratch: RefCell::new(None),
			gui: RefCell::new(None),
			gui_scale: Cell::new(1.0),
			gui_size: Cell::new((awva_host::design::tokens::EDITOR_WIDTH as f32, awva_host::design::tokens::EDITOR_HEIGHT as f32)),
		}
	}
	pub fn rescan_values(&self) {
		self.shared.rescan_values(&self.host);
	}
	/// a sound: now while inactive, else by the audio thread before its next block
	pub fn load_sound(&self, l: Load) {
		self.shared.load(&self.host, l);
	}
	/// factory preset i, the output level and mono kept: false for no such preset
	pub fn load_factory(&self, i: i32) -> bool {
		let s = self.shared;
		let output = s.output_now();
		let mut scratch = self.scratch.borrow_mut();
		let Some(sx) = s.scratch(&mut scratch).filter(|_| i >= 0 && i < s.d().num_presets) else { return false };
		sx.set_preset(i);
		let mut values = sx.values();
		drop(scratch);
		if let Some(o) = s.out_index {
			values[o] = output;
		}
		self.load_sound(Load::preset(i, values, None));
		true
	}
	/// a preset the editor chose: loaded, then no longer the editor's to show
	pub fn take_editor_preset(&self) {
		let p = self.shared.gui_preset.load(Ordering::Acquire);
		if p >= 0 {
			self.load_factory(p);
			let _ = self.shared.gui_preset.compare_exchange(p, -1, Ordering::AcqRel, Ordering::Acquire);
		}
	}
}

impl<'a> PluginMainThread<'a, Shared<'a>> for MainThread<'a> {
	fn on_main_thread(&self) {
		// the audio thread applied a loaded preset or state: the host reads the values again
		if self.shared.rescan.swap(false, Ordering::AcqRel) {
			self.rescan_values();
		}
		self.take_editor_preset();
	}
}
