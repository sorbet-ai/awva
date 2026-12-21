// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugin's parts as clack has them:
//!   Shared       what every thread sees: the instance's reads, its home while inactive (Live: the
//!                instance, which the audio thread takes while active), the values a loaded preset
//!                or state brings, the editor's changes on their way to the audio thread
//!   MainThread   presets, state, the editor, the host's rescans (state.rs, ports.rs, gui.rs)
//!   Audio        an active plugin's audio thread: notes, blocks, process() (audio.rs)
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};

use awva_host::abi::NscDesc;
use awva_host::float::AtomicF32;
use awva_host::player::Engine;
use awva_host::{Component, InitError, Instance, View, fx, text};
use clack_extensions::params::{HostParams, ParamRescanFlags};
use clack_plugin::prelude::*;

use crate::gui::Gui;

/// the mono parameter's id (an engine parameter's id is FNV-1a of its name: never 1, the tests check)
pub const MONO_ID: u32 = 1;
pub const VENDOR: &str = "Sorbet AI";
/// the plugins' version: awva's (Cargo.toml)
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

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
	// Index num_params is mono. Store one value and both gesture edges for
	// each parameter, regardless of how long the host takes to flush.
	edits: Box<[Edit]>,
	dirty: bool,
	selection: Option<i32>,
}

impl Pending {
	/// the load not yet applied
	fn waiting(&self) -> Option<&Load> {
		self.load.as_ref().filter(|_| !self.taken)
	}
}

#[derive(Default)]
struct Edit {
	begin: bool,
	value: Option<f32>,
	end: bool,
	// A begin already delivered must be paired even if a load cancels the edit.
	open: bool,
}

impl Pending {
	fn discard_edits(&mut self, keep_output: Option<usize>, keep_mono: bool) {
		let mono = self.edits.len() - 1;
		for (i, e) in self.edits.iter_mut().enumerate() {
			if keep_output != Some(i) && !(keep_mono && i == mono) {
				e.begin = false;
				e.value = None;
				e.end = e.open;
			}
		}
		self.dirty = self.edits.iter().any(|e| e.begin || e.value.is_some() || e.end);
	}
}

/// What plays the sound: the engine (the instance and its blocks: awva-host's, as every host plays
/// it). The main
/// thread's while the plugin is inactive (Shared::home), the audio thread's while it is active
/// (activate takes it, deactivate gives it back): the thread that has it is the one that may play
/// it and change it.
pub struct Live {
	pub engine: Box<Engine>,
}

/// What every thread of the plugin sees
pub struct Shared<'a> {
	pub host: HostSharedHandle<'a>,
	/// the instance's reads, for any thread
	pub view: View,
	/// what plays the sound, while the plugin is inactive (None: the audio thread has it)
	pub home: Mutex<Option<Live>>,
	/// the voices its instances play with (awva-host's MAX_VOICES, or the component's max_voices if fewer)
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
	/// the next CLAP note's id in the component (nsc_event.note_id; ours, as a host's may be -1)
	pub next_token: AtomicI32,
	/// the master effects' values (awva-host's fx: the board's parameters), by index: the plugin
	/// keeps them here for every thread, the audio thread's effect takes the ones that changed
	pub fx: Box<[AtomicF32]>,
}

impl<'a> PluginShared<'a> for Shared<'a> {}

impl<'a> Shared<'a> {
	/// the shared part over an instance at 48 kHz (the host's rate comes with activate); Err: the
	/// component refused it
	pub fn new(host: HostSharedHandle<'a>, c: Component) -> Result<Shared<'a>, InitError> {
		let engine = Engine::new(c, 48000)?;
		let (nv, view) = (engine.instance().voices(), engine.instance().view());
		let n = c.params().len();
		Ok(Shared {
			host,
			view,
			nv,
			sr: AtomicI32::new(48000),
			active: AtomicBool::new(false),
			mono: AtomicBool::new(false),
			out_index: c.param_named("output"),
			pending: Mutex::new(Pending { edits: (0..=n).map(|_| Edit::default()).collect(), ..Default::default() }),
			rescan: AtomicBool::new(false),
			next_token: AtomicI32::new(0),
			fx: fx::defaults().iter().map(|&v| AtomicF32::new(v)).collect(),
			home: Mutex::new(Some(Live { engine })),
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
		let p = self.pending();
		if let Some(g) = p.edits[k].value {
			return g as f64;
		}
		match p.waiting() {
			Some(l) => l.values[k] as f64,
			None => self.view.param(k) as f64,
		}
	}
	pub fn mono_value(&self) -> f64 {
		let p = self.pending();
		if let Some(g) = p.edits[self.num_params()].value {
			return g as f64;
		}
		let m = p.waiting().and_then(|l| l.mono).unwrap_or(self.mono.load(Ordering::Acquire));
		if m { 1.0 } else { 0.0 }
	}
	/// the factory preset the sound is (-1: none): the editor's choice not yet loaded, then a
	/// waiting load's, then the instance's
	pub fn preset(&self) -> i32 {
		let p = self.pending();
		if let Some(preset) = p.selection {
			return preset;
		}
		p.waiting().map_or_else(|| self.view.preset(), |l| l.preset)
	}
	pub fn output_now(&self) -> f32 {
		self.out_index.map_or(1.0, |i| self.value(i) as f32)
	}
	/// the master effects' values now
	pub fn fx_values(&self) -> [f32; fx::COUNT] {
		std::array::from_fn(|i| self.fx[i].load())
	}
	/// an effect's value, by the effect's write rule (NaN: not written)
	pub fn set_fx(&self, i: usize, v: f32) {
		if let Some(w) = fx::stored_value(i, v) {
			self.fx[i].store(w);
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
	fn load(&self, host: &HostMainThreadHandle, l: Load, editor: bool) {
		let mut home = self.home();
		let mut p = self.pending();
		if editor {
			// A later editor selection has already replaced this one.
			if p.selection != Some(l.preset) {
				return;
			}
		} else {
			// A successfully parsed host load supersedes earlier choices and
			// values. Standalone presets preserve the output level and mono.
			let preset = l.mono.is_none();
			p.discard_edits(self.out_index.filter(|_| preset), preset);
		}
		p.selection = None;
		let active = home.is_none();
		if let Some(live) = home.as_mut() {
			self.apply_load(live.engine.instance_mut(), &l);
		} else {
			p.load = Some(l); // (the one it replaces freed here)
			p.taken = false;
		}
		let flush = active || p.dirty;
		drop(p);
		drop(home);
		if flush && let Some(hp) = self.host.get_extension::<HostParams>() {
			hp.request_flush(&self.host);
		}
		if !active {
			self.rescan_values(host);
		}
	}
	/// the sound as a preset file titled with its factory preset's name (the engine's, for none),
	/// its output level and mono, and the factory preset: the instance's, or a waiting load's (made
	/// in scratch: an instance at the plugin's rate, a scratch one of the main thread's)
	pub fn sound(&self, scratch: &mut Option<Instance>) -> Option<(Vec<u8>, f32, bool, i32)> {
		let title = |p: i32| usize::try_from(p).ok().and_then(|p| self.c().presets().get(p)).map_or(self.c().name(), |p| text(p.name));
		let p = self.pending();
		let mono = p.edits[self.num_params()]
			.value
			.map(|v| v >= 0.5)
			.or_else(|| p.waiting().and_then(|l| l.mono))
			.unwrap_or_else(|| self.mono.load(Ordering::Acquire));
		let preset = p.waiting().map_or_else(|| self.view.preset(), |l| l.preset);
		let output = self
			.out_index
			.map_or(1.0, |o| p.edits[o].value.unwrap_or_else(|| p.waiting().map_or_else(|| self.view.param(o), |l| l.values[o])));
		let edits = &p.edits[..self.num_params()];
		if p.waiting().is_none() && !edits.iter().any(|e| e.value.is_some()) {
			return Some((self.view.save_preset(title(preset)), output, mono, preset));
		}
		let sx = self.scratch(scratch)?;
		if let Some(l) = p.waiting() {
			l.apply(sx);
		} else {
			// Keep custom heroes and the published values as one snapshot.
			sx.load_preset(&self.view.save_preset(title(preset))).ok()?;
		}
		for (i, edit) in edits.iter().enumerate() {
			if let Some(v) = edit.value {
				sx.set_param(i, v);
			}
		}
		Some((sx.save_preset(title(preset)), output, mono, preset))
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
	/// Coalesce moves between flushes while keeping the final value and
	/// the gesture boundaries. The editor and host loads share one order.
	pub fn gui_push(&self, kind: u16, id: u32, value: f64) -> bool {
		let k = if id == MONO_ID {
			self.num_params()
		} else if let Some(k) = self.index_of(id) {
			k
		} else {
			return false;
		};
		let mut p = self.pending();
		let e = &mut p.edits[k];
		match kind {
			clap_sys::events::CLAP_EVENT_PARAM_GESTURE_BEGIN => {
				e.begin = !e.open;
				e.end = false;
			}
			clap_sys::events::CLAP_EVENT_PARAM_VALUE => e.value = Some(value as f32),
			clap_sys::events::CLAP_EVENT_PARAM_GESTURE_END => e.end = e.begin || e.open,
			_ => return false,
		}
		p.dirty = true;
		drop(p);
		if let Some(hp) = self.host.get_extension::<HostParams>() {
			hp.request_flush(&self.host);
		}
		true
	}
	pub fn gui_set(&self, k: usize, v: f32) {
		self.gui_push(clap_sys::events::CLAP_EVENT_PARAM_VALUE, self.c().params()[k].id, v as f64);
	}
	pub fn gui_select(&self, i: i32) {
		let mut p = self.pending();
		p.discard_edits(self.out_index, true);
		p.selection = Some(i);
		drop(p);
		self.host.request_callback();
	}
	/// The audio thread never waits for a writer. A newer pending load
	/// must be applied before its edits. Retry refused outputs in order.
	pub fn gui_drain(&self, live: &mut Live, out: &mut OutputEvents) -> bool {
		use clack_plugin::events::event_types::{ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent};
		let mut p = match self.pending.try_lock() {
			Ok(p) => p,
			Err(TryLockError::Poisoned(e)) => e.into_inner(),
			Err(TryLockError::WouldBlock) => return true,
		};
		if !p.dirty || p.selection.is_some() || p.waiting().is_some() {
			return p.dirty;
		}
		for (k, e) in p.edits.iter_mut().enumerate() {
			if !e.begin && e.value.is_none() && !e.end {
				continue;
			}
			let raw = self.c().params().get(k).map_or(MONO_ID, |p| p.id);
			let Some(id) = ClapId::from_raw(raw) else { continue };
			if e.begin {
				if out.try_push(ParamGestureBeginEvent::new(0, id)).is_err() {
					return true;
				}
				e.begin = false;
				e.open = true;
			}
			if let Some(v) = e.value {
				if out.try_push(ParamValueEvent::new(0, id, Pckn::match_all(), v as f64)).is_err() {
					return true;
				}
				self.param(live.engine.instance_mut(), raw, v as f64);
				e.value = None;
			}
			if e.end {
				if out.try_push(ParamGestureEndEvent::new(0, id)).is_err() {
					return true;
				}
				e.open = false;
				e.end = false;
			}
		}
		p.dirty = false;
		true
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
			gui_size: Cell::new((awva_desktop::design::tokens::EDITOR_WIDTH as f32, awva_desktop::design::tokens::EDITOR_HEIGHT as f32)),
		}
	}
	pub fn rescan_values(&self) {
		self.shared.rescan_values(&self.host);
	}
	/// a sound: now while inactive, else by the audio thread before its next block
	pub fn load_sound(&self, l: Load) {
		self.shared.load(&self.host, l, false);
	}
	/// factory preset i, the output level and mono kept: false for no such preset
	pub fn load_factory(&self, i: i32) -> bool {
		self.factory(i, false)
	}
	fn factory(&self, i: i32, editor: bool) -> bool {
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
		self.shared.load(&self.host, Load::preset(i, values, None), editor);
		true
	}
	/// a preset the editor chose: loaded, then no longer the editor's to show
	pub fn take_editor_preset(&self) {
		let choice = self.shared.pending().selection;
		if let Some(p) = choice {
			self.factory(p, true);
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
