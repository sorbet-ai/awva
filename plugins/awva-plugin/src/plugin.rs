// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The plugin's parts as clack has them:
//!   Shared       what every thread sees: the component's instance, the values a loaded preset or
//!                state brings, the editor's changes on their way to the audio thread
//!   MainThread   presets, state, the editor, the host's rescans (state.rs, ports.rs, gui.rs)
//!   Audio        an active plugin's audio thread: notes, blocks, process() (audio.rs)
use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use clack_extensions::params::{HostParams, ParamRescanFlags};
use clack_plugin::prelude::*;

use crate::component::{Component, Instance, NscDesc};
use crate::gui::Gui;
use crate::ports::VoiceSource;

/// the voices an instance is initialized with (awva_render's default)
pub const MAX_VOICES: i32 = 10;
/// the mono parameter's id (an engine parameter's id is FNV-1a of its name: never 1, the tests check)
pub const MONO_ID: u32 = 1;
pub const VENDOR: &str = "Sorbet AI";
pub const VERSION: &str = "0.1.0";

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
pub const GUI_RING: usize = 512;

/// The editor's changes, its thread -> the audio thread (or the params flush): one producer, one
/// consumer, no lock (a slot's fields are atomics, published by w and freed by r)
pub struct GuiRing {
	slots: Box<[(AtomicU32, AtomicU32, AtomicU64)]>, // kind, id, value's bits
	w: AtomicUsize,
	r: AtomicUsize,
}

impl GuiRing {
	fn new() -> GuiRing {
		GuiRing {
			slots: (0..GUI_RING).map(|_| (AtomicU32::new(0), AtomicU32::new(0), AtomicU64::new(0))).collect(),
			w: AtomicUsize::new(0),
			r: AtomicUsize::new(0),
		}
	}
	/// false when 512 are waiting (dropped)
	pub fn push(&self, e: GuiEv) -> bool {
		let w = self.w.load(Ordering::Relaxed);
		if w.wrapping_sub(self.r.load(Ordering::Acquire)) == GUI_RING {
			return false;
		}
		let s = &self.slots[w % GUI_RING];
		s.0.store(e.kind as u32, Ordering::Relaxed);
		s.1.store(e.id, Ordering::Relaxed);
		s.2.store(e.value.to_bits(), Ordering::Relaxed);
		self.w.store(w.wrapping_add(1), Ordering::Release);
		true
	}
	pub fn pop(&self) -> Option<GuiEv> {
		let r = self.r.load(Ordering::Relaxed);
		if r == self.w.load(Ordering::Acquire) {
			return None;
		}
		let s = &self.slots[r % GUI_RING];
		let e = GuiEv {
			kind: s.0.load(Ordering::Relaxed) as u16,
			id: s.1.load(Ordering::Relaxed),
			value: f64::from_bits(s.2.load(Ordering::Relaxed)),
		};
		self.r.store(r.wrapping_add(1), Ordering::Release);
		Some(e)
	}
}

/// What every thread of the plugin sees
pub struct Shared<'a> {
	pub host: HostSharedHandle<'a>,
	pub inst: Instance,
	pub nv: i32,
	pub sr: AtomicI32,
	pub active: AtomicBool,
	pub mono: AtomicBool,
	/// the factory preset the sound started from (preset-load, or a state); -1: none
	pub factory: AtomicI32,
	/// the component's "output" parameter (not a preset's: the state keeps it); -1: none
	pub out_index: i32,
	pub pending: Pending,
	/// the audio thread applied a loaded preset or state: the host reads the values again
	pub rescan: AtomicBool,
	pub gui: GuiRing,
	/// the editor's values not yet applied (NaN: none)
	pub gui_val: Box<[AtomicU32]>,
	/// a preset the editor chose, for the main thread (-1: none)
	pub gui_preset: AtomicI32,
	/// the next CLAP note's id in the component (nsc_event.note_id; ours, as a host's may be -1)
	pub next_token: AtomicI32,
	/// the test extension's voice source (voice_controls.h), set while inactive
	pub source: Mutex<Option<VoiceSource>>,
}

impl<'a> PluginShared<'a> for Shared<'a> {}

impl<'a> Shared<'a> {
	pub fn new(host: HostSharedHandle<'a>, c: Component) -> Shared<'a> {
		let d = c.desc();
		let nv = MAX_VOICES.min(d.max_voices);
		let inst = Instance::new(c);
		let _ = inst.init(48000, nv); // (48 kHz: in every engine's range)
		let n = c.params().len();
		Shared {
			host,
			nv,
			sr: AtomicI32::new(48000),
			active: AtomicBool::new(false),
			mono: AtomicBool::new(false),
			factory: AtomicI32::new(inst.preset()), // (the preset init() leaves: the engine's default, -1 for none)
			out_index: c.params().iter().position(|p| crate::component::text(p.name) == "output").map_or(-1, |i| i as i32),
			pending: Pending { st: AtomicI32::new(0), preset: AtomicI32::new(-1), mono: AtomicI32::new(-1), values: nan_values(n) },
			rescan: AtomicBool::new(false),
			gui: GuiRing::new(),
			gui_val: nan_values(n),
			gui_preset: AtomicI32::new(-1),
			next_token: AtomicI32::new(0),
			source: Mutex::new(None),
			inst,
		}
	}
	pub fn c(&self) -> Component {
		self.inst.c
	}
	pub fn d(&self) -> &'static NscDesc {
		self.inst.c.desc()
	}
	pub fn num_params(&self) -> i32 {
		self.c().params().len() as i32
	}
	/// a parameter's index by its id; -1 for none (and for mono)
	pub fn index_of(&self, id: u32) -> i32 {
		if id == MONO_ID { -1 } else { self.c().param_index(id) }
	}

	/// a preset, mono and values (NaN: unchanged) into the instance: the audio thread, or the main
	/// thread while inactive
	pub fn apply(&self, preset: i32, leg: i32, values: impl Fn(usize) -> f32) {
		if preset >= 0 && preset < self.d().num_presets {
			self.inst.set_preset(preset);
		}
		if leg >= 0 {
			self.mono.store(leg != 0, Ordering::Release);
			let _ = self.inst.mode(crate::component::NSC_MODE_MONO, leg);
		}
		for i in 0..self.num_params() {
			let v = values(i as usize);
			if !v.is_nan() {
				let _ = self.inst.set_param(i, v);
			}
		}
	}
	/// the loaded preset or state, by the audio thread before its next block (or the main thread at
	/// deactivate): true if there was one
	pub fn apply_pending(&self) -> bool {
		if self.pending.st.compare_exchange(2, 3, Ordering::AcqRel, Ordering::Acquire).is_err() {
			return false;
		}
		let p = &self.pending;
		self.apply(p.preset.load(Ordering::Acquire), p.mono.load(Ordering::Acquire), |i| load_f32(&p.values[i]));
		p.st.store(0, Ordering::Release);
		true
	}
	/// a value as the host should see it: the editor's not yet applied, then a loaded state not yet
	/// applied, then the instance's
	pub fn value(&self, i: i32) -> f64 {
		let k = i as usize;
		let g = load_f32(&self.gui_val[k]);
		if !g.is_nan() {
			if self.inst.param(i) != g {
				return g as f64;
			}
			store_f32(&self.gui_val[k], f32::NAN); // (applied)
		}
		if self.pending.st.load(Ordering::Acquire) == 2 {
			let v = load_f32(&self.pending.values[k]);
			if !v.is_nan() {
				return v as f64;
			}
		}
		self.inst.param(i) as f64
	}
	pub fn mono_value(&self) -> f64 {
		let m = self.pending.mono.load(Ordering::Acquire);
		if self.pending.st.load(Ordering::Acquire) == 2 && m >= 0 {
			return m as f64;
		}
		if self.mono.load(Ordering::Acquire) { 1.0 } else { 0.0 }
	}
	pub fn output_now(&self) -> f32 {
		if self.out_index >= 0 { self.value(self.out_index) as f32 } else { 1.0 }
	}
	/// a parameter change (the audio thread, or the main thread while inactive)
	pub fn param(&self, id: u32, value: f64) {
		if id == MONO_ID {
			let on = value >= 0.5;
			self.mono.store(on, Ordering::Release);
			let _ = self.inst.mode(crate::component::NSC_MODE_MONO, on as i32);
			return;
		}
		let i = self.index_of(id);
		if i >= 0 {
			let _ = self.inst.set_param(i, value as f32);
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
		if !self.active.load(Ordering::Acquire) {
			self.apply(preset, leg, at);
			self.rescan_values(host);
			return;
		}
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
	}

	// --- the editor's changes -----------------------------------------------------------------
	/// the editor's thread: a gesture or a value for the host, which is asked for a flush
	pub fn gui_push(&self, kind: u16, id: u32, value: f64) {
		if !self.gui.push(GuiEv { kind, id, value }) {
			return; // (512 ahead of the host: dropped)
		}
		if let Some(hp) = self.host.get_extension::<HostParams>() {
			hp.request_flush(&self.host);
		}
	}
	/// the audio thread (or the flush): the editor's changes applied, and told to the host, at frame 0
	pub fn gui_drain(&self, out: &mut OutputEvents) {
		use clack_plugin::events::event_types::{ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent};
		while let Some(e) = self.gui.pop() {
			let Some(id) = ClapId::from_raw(e.id) else { continue };
			match e.kind {
				clap_sys::events::CLAP_EVENT_PARAM_VALUE => {
					self.param(e.id, e.value);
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
	}
}

/// The main thread's part
pub struct MainThread<'a> {
	pub shared: &'a Shared<'a>,
	pub host: HostMainThreadHandle<'a>,
	/// a scratch instance, for reading preset files without touching the live one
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
			gui_size: Cell::new((crate::editor::tokens::EDITOR_WIDTH as f32, crate::editor::tokens::EDITOR_HEIGHT as f32)),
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
