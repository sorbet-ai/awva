// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugin's parts as clack has them:
//!   Shared       what every thread sees: the instance's reads, its home while inactive (Live: the
//!                instance, which the audio thread takes while active), the values a loaded preset
//!                or state brings, the editor's changes on their way to the audio thread
//!   MainThread   presets, state, the editor, the host's rescans (state.rs, ports.rs, gui.rs)
//!   Audio        an active plugin's audio thread: notes, blocks, process() (audio.rs)
use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};

use awva_host::abi::NscDesc;
use awva_host::{Component, Consumer, InitError, Instance, Producer, View, fx, ring};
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

/// A preset or a state loaded on the main thread while the plugin is active: the audio thread
/// applies it before its next block. st: 0 free, 1 being written, 2 ready, 3 being applied
pub struct Pending {
	pub st: AtomicI32,
	pub preset: AtomicI32,        // -1: none
	pub mono: AtomicI32,          // -1: unchanged
	pub values: Box<[AtomicU32]>, // by index; NaN: unchanged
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
	/// the factory preset the sound started from (preset-load, or a state); -1: none
	pub factory: AtomicI32,
	/// the component's "output" parameter (not a preset's: the state keeps it)
	pub out_index: Option<usize>,
	pub pending: Pending,
	/// the audio thread applied a loaded preset or state: the host reads the values again
	pub rescan: AtomicBool,
	/// the editor's changes, its thread -> the audio thread (or the params flush: Live's end); 512
	/// ahead: dropped
	gui: Mutex<Producer<GuiEv>>,
	/// the editor's values not yet applied (NaN: none): set with its change, cleared when the audio
	/// thread (or the flush) applies it
	pub gui_val: Box<[AtomicU32]>,
	/// a preset the editor chose, for the main thread (-1: none)
	pub gui_preset: AtomicI32,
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
			factory: AtomicI32::new(inst.preset()), // (the preset init() leaves: the engine's default, -1 for none)
			out_index: c.param_named("output"),
			pending: Pending { st: AtomicI32::new(0), preset: AtomicI32::new(-1), mono: AtomicI32::new(-1), values: nan_values(n) },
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

	/// a preset, mono and values (NaN: unchanged) into the instance (its thread's)
	pub fn apply(&self, inst: &mut Instance, preset: i32, leg: i32, values: impl Fn(usize) -> f32) {
		if preset >= 0 && preset < self.d().num_presets {
			inst.set_preset(preset);
		}
		if leg >= 0 {
			self.mono.store(leg != 0, Ordering::Release);
			inst.set_mono(leg != 0);
		}
		for i in 0..self.num_params() {
			let v = values(i);
			if !v.is_nan() {
				inst.set_param(i, v);
			}
		}
	}
	/// the loaded preset or state, by the audio thread before its next block (or the main thread at
	/// deactivate): true if there was one
	pub fn apply_pending(&self, inst: &mut Instance) -> bool {
		if self.pending.st.compare_exchange(2, 3, Ordering::AcqRel, Ordering::Acquire).is_err() {
			return false;
		}
		let p = &self.pending;
		self.apply(inst, p.preset.load(Ordering::Acquire), p.mono.load(Ordering::Acquire), |i| load_f32(&p.values[i]));
		p.st.store(0, Ordering::Release);
		true
	}
	/// a value as the host should see it: the editor's not yet applied, then a loaded state not yet
	/// applied, then the instance's
	pub fn value(&self, k: usize) -> f64 {
		let g = load_f32(&self.gui_val[k]);
		if !g.is_nan() {
			return g as f64;
		}
		if self.pending.st.load(Ordering::Acquire) == 2 {
			let v = load_f32(&self.pending.values[k]);
			if !v.is_nan() {
				return v as f64;
			}
		}
		self.view.param(k) as f64
	}
	pub fn mono_value(&self) -> f64 {
		let m = self.pending.mono.load(Ordering::Acquire);
		if self.pending.st.load(Ordering::Acquire) == 2 && m >= 0 {
			return m as f64;
		}
		if self.mono.load(Ordering::Acquire) { 1.0 } else { 0.0 }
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
			let on = value >= 0.5;
			self.mono.store(on, Ordering::Release);
			inst.set_mono(on);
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
	/// the main thread (host: its handle there): a preset, mono and values, now while inactive,
	/// else by the audio thread before its next block
	pub fn load_values(&self, host: &HostMainThreadHandle, preset: i32, leg: i32, values: &[f32]) {
		let at = |i: usize| values.get(i).copied().unwrap_or(f32::NAN);
		if let Some(live) = self.home().as_mut() {
			self.apply(&mut live.inst, preset, leg, at);
		} else {
			self.pend(preset, leg, at);
			return;
		}
		self.rescan_values(host);
	}
	/// a preset, mono and values for the audio thread, before its next block
	fn pend(&self, preset: i32, leg: i32, at: impl Fn(usize) -> f32) {
		loop {
			// take the slot (the audio thread holds it only while applying it)
			let st = self.pending.st.load(Ordering::Acquire);
			if (st == 0 || st == 2) && self.pending.st.compare_exchange_weak(st, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
				break;
			}
			std::hint::spin_loop();
		}
		self.pending.preset.store(preset, Ordering::Release);
		self.pending.mono.store(leg, Ordering::Release);
		for (i, v) in self.pending.values.iter().enumerate() {
			store_f32(v, at(i));
		}
		self.pending.st.store(2, Ordering::Release);
		// (a sleeping instance takes it at the flush the host schedules)
		if let Some(hp) = self.host.get_extension::<HostParams>() {
			hp.request_flush(&self.host);
		}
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
	/// a preset, mono and values: now while inactive, else by the audio thread before its next block
	pub fn load_values(&self, preset: i32, leg: i32, values: &[f32]) {
		self.shared.load_values(&self.host, preset, leg, values);
	}
}

impl<'a> PluginMainThread<'a, Shared<'a>> for MainThread<'a> {
	fn on_main_thread(&self) {
		// the audio thread applied a loaded preset or state: the host reads the values again
		if self.shared.rescan.swap(false, Ordering::AcqRel) {
			self.rescan_values();
		}
		// a preset the editor chose
		let p = self.shared.gui_preset.swap(-1, Ordering::AcqRel);
		if p >= 0 {
			self.load_values(p, -1, &[]);
			self.shared.factory.store(p, Ordering::Release);
		}
	}
}
