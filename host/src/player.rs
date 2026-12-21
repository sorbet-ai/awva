// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A host's sound, as the app plays it live and offline: an engine (an instance and its blocks:
//! UMP events queued at absolute frames, a 32-frame block rendered when its first frame is due, a
//! late event to the next block, as the plugins play theirs, so the app plays what the plugins
//! play, sample for sample), the master effects after it (the board's: they outlive an engine
//! swap), the safety chain after them (safety.rs), and the controller's MIDI setup it was given, so
//! a new engine, or one reset or initialised again, hears the controller's MPE Configuration
//! Message and bend range again.
//!
//! Threads: an Engine is made, initialised and set up on one thread (the app's UI thread), then
//! given to the Player's (the audio thread: it is moved there); another thread reads its values
//! through a View (awva-host's, any-thread reads).
use awva_component::abi::{NSC_BLOCK, NscEvent, NscGlobals, NscVoice};

use crate::blocks::{Blocks, flush};
use crate::component::Component;
use crate::fx::{self, Fx};
use crate::instance::{InitError, Instance};
use crate::offline::Tap;
use crate::safety::{Safety, SafetyResult};

/// the voices an engine plays with (the plugins' too), or its component's max_voices if fewer
pub const MAX_VOICES: i32 = 10;

/// An engine as the player plays it: an instance with MAX_VOICES voices, and its blocks
pub struct Engine {
	inst: Instance,
	blocks: Blocks,
	voices: i32,
	strict: bool,
}

impl Engine {
	/// an instance at a rate; Err: the component refused it
	pub fn new(c: Component, rate: i32) -> Result<Box<Engine>, InitError> {
		Ok(Engine::of(Instance::new(c, rate, MAX_VOICES.min(c.desc().max_voices))?))
	}
	/// an instance initialised otherwise (an offline render's: its voices, its control rate)
	pub(crate) fn of(inst: Instance) -> Box<Engine> {
		let (blocks, voices) = (Blocks::new(inst.c().desc().max_events), inst.voices());
		Box::new(Engine { inst, blocks, voices, strict: false })
	}
	/// stopped for good at its first overload (a package's own engine), rather than reset
	pub fn set_strict(&mut self, on: bool) {
		self.strict = on;
	}
	/// the component's calls on the instance
	pub fn instance(&self) -> &Instance {
		&self.inst
	}
	pub fn instance_mut(&mut self) -> &mut Instance {
		&mut self.inst
	}
	/// init at another rate, the sound kept (as the plugin's activate()); refused: nothing changed.
	/// The events queued dropped, its frames counted on (the instance's clock never goes back: a
	/// frame placed on it stays valid)
	fn reinit(&mut self, rate: i32) -> Result<(), InitError> {
		self.inst.reinit(rate, self.voices)?;
		self.blocks.drop_events();
		Ok(())
	}
	/// the absolute frame the next sample out has
	pub fn frame(&self) -> u64 {
		self.blocks.frame()
	}
	/// an event at an absolute frame (events in time order); 4096 ahead of the audio: dropped (the
	/// MIDI comes as it is played, a batch a buffer: never that far ahead)
	fn push(&mut self, f: u64, w: &[u32; 4]) {
		let _ = self.blocks.push(f, *w, -1);
	}
	/// the next frames, each block through the master effects at these values
	fn render(&mut self, l: &mut [f32], r: &mut [f32], effects: &mut Fx, values: &[f32; fx::COUNT]) {
		let e = &mut self.inst;
		self.blocks.play(l, r, |_, _, events, out| {
			engine_block(e, events, None, out);
			effects_block(effects, values, out);
		});
	}
}

/// one block of an instance into out: from its events, or from the voices' controls
/// (process_voices: the embedded profile) when given. (The notes have no ids: the ones handed back
/// are dropped.)
fn engine_block(e: &mut Instance, events: &[NscEvent], controls: Option<(&[NscVoice], &NscGlobals)>, out: &mut [[f32; NSC_BLOCK]; 2]) {
	match controls {
		Some((voices, g)) => e.process_voices(voices, g, out),
		None => e.process(events, out),
	}
	e.ended_all(|_| {});
}

/// one block of the engine's through the master effects, at these values
fn effects_block(effects: &mut Fx, values: &[f32; fx::COUNT], out: &mut [[f32; NSC_BLOCK]; 2]) {
	effects.sync(values);
	effects.process(out);
}

#[derive(Clone, Copy)]
struct Chan {
	msb: u8,
	lsb: u8,
	/// data entry MSB, LSB, set
	range: [u8; 3],
	mcm: [u8; 3],
	range2: [u32; 2],
	mcm2: [u32; 2],
}

impl Default for Chan {
	fn default() -> Self {
		Self { msb: 127, lsb: 127, range: [0; 3], mcm: [0; 3], range2: [0; 2], mcm2: [0; 2] }
	}
}

/// the controller's MIDI setup, as it came: per channel the MPE Configuration Message and the pitch
/// bend range (MIDI 1.0 RPN 6 and 0 in UMP type 2, or MIDI 2.0 Registered Controllers)
#[derive(Clone, Default)]
struct MidiSetup {
	ch: [Chan; 16],
}

impl MidiSetup {
	fn see(&mut self, w: &[u32; 4]) {
		let mt = w[0] >> 28;
		let ch = ((w[0] >> 16) & 0x0f) as usize;
		let status = (w[0] >> 20) & 0x0f;
		if mt == 2 && status == 0xb {
			let cc = (w[0] >> 8) & 0x7f;
			let v = (w[0] & 0x7f) as u8;
			let c = &mut self.ch[ch];
			if cc == 101 {
				c.msb = v;
			} else if cc == 100 {
				c.lsb = v;
			} else if cc == 99 || cc == 98 {
				// an NRPN chosen: the data entry after it is no RPN's (the engine's decoder too)
				(c.msb, c.lsb) = (127, 127);
			} else if (cc == 6 || cc == 38) && c.msb == 0 && (c.lsb == 0 || c.lsb == 6) {
				let d = if c.lsb == 0 { &mut c.range } else { &mut c.mcm };
				d[if cc == 6 { 0 } else { 1 }] = v;
				d[2] = 1;
			}
		} else if mt == 4 && status == 0x2 {
			// a Registered Controller
			let bank = (w[0] >> 8) & 0x7f;
			let index = w[0] & 0x7f;
			if bank == 0 && (index == 0 || index == 6) {
				let c = &mut self.ch[ch];
				let d = if index == 0 { &mut c.range2 } else { &mut c.mcm2 };
				d[0] = w[0];
				d[1] = w[1];
			}
		}
	}

	/// the bend range recorded for a channel (data entry MSB, LSB; None: none)
	#[cfg(test)]
	fn range(&self, ch: usize) -> Option<[u8; 2]> {
		let r = self.ch[ch].range;
		(r[2] != 0).then_some([r[0], r[1]])
	}

	/// the setup again, into an engine at its frame f
	fn replay(&self, e: &mut Engine, f: u64) {
		for (ch, c) in self.ch.iter().enumerate() {
			for (d, lsb) in [(&c.mcm, 6u32), (&c.range, 0u32)] {
				if d[2] == 0 {
					continue;
				}
				let base = 0x20b0_0000u32 | (ch as u32) << 16;
				let seq = [
					base | 101 << 8,
					base | 100 << 8 | lsb,
					base | 6 << 8 | d[0] as u32,
					base | 38 << 8 | d[1] as u32,
					base | 101 << 8 | 127,
					base | 100 << 8 | 127,
				];
				for s in seq {
					e.push(f, &[s, 0, 0, 0]);
				}
			}
			for p in [&c.mcm2, &c.range2] {
				if p[0] != 0 {
					e.push(f, &[p[0], p[1], 0, 0]);
				}
			}
		}
	}
}

/// the awva contract's bound on an engine's output (2, at its scale: nominal +-1): beyond it the
/// engine is broken
const ENGINE_BOUND: f32 = 2.0;

/// The sound: the engine playing (none: silence), the master effects and their values, the safety
/// chain, the controller's MIDI setup
pub struct Player {
	engine: Option<Box<Engine>>,
	fx: Fx,
	fx_values: [f32; fx::COUNT],
	safety: Safety,
	setup: MidiSetup,
	/// a strict engine that broke the bound: silent until the next swap
	stopped: bool,
}

impl Default for Player {
	fn default() -> Self {
		Player {
			engine: None,
			fx: Fx::default(),
			fx_values: fx::defaults(),
			safety: Safety::default(),
			setup: MidiSetup::default(),
			stopped: false,
		}
	}
}

impl Player {
	/// at a rate: the effects and the safety chain from silence (their values kept); false: a rate
	/// the effects don't run at (a component's range: no engine runs at it either), the effects as
	/// they were
	#[must_use]
	pub fn prepare(&mut self, rate: i32) -> bool {
		self.safety.prepare(rate);
		self.fx.init(rate)
	}
	pub fn engine(&self) -> Option<&Engine> {
		self.engine.as_deref()
	}
	pub fn engine_mut(&mut self) -> Option<&mut Engine> {
		self.engine.as_deref_mut()
	}
	/// the safety chain (its master level)
	pub fn safety_mut(&mut self) -> &mut Safety {
		&mut self.safety
	}
	/// a master effect's value (as stored: fx::stored_value)
	pub fn set_fx(&mut self, i: usize, v: f32) {
		self.fx_values[i] = v;
	}
	/// a strict engine broke the bound: silent until the next swap
	pub fn stopped(&self) -> bool {
		self.stopped
	}

	// Every way the engine forgets the MIDI it was sent (a new one, a reset, an init at another rate)
	// goes through here: the controller's setup replayed into it at once.

	/// a new engine (None: silence): the controller's setup replayed into it, faded in; the old one
	/// returned
	pub fn swap(&mut self, next: Option<Box<Engine>>) -> Option<Box<Engine>> {
		let old = std::mem::replace(&mut self.engine, next);
		self.stopped = false;
		self.replay();
		self.safety.fade_in(0.030);
		old
	}
	/// every note ended: the engine reset, its queue dropped, the controller's setup replayed
	pub fn panic(&mut self) {
		if let Some(e) = self.engine.as_mut() {
			e.inst.reset();
			e.blocks.drop_events();
		}
		self.replay();
	}
	/// the engine at another rate (its sound kept), the controller's setup replayed; refused:
	/// nothing changed
	pub fn reinit(&mut self, rate: i32) -> Result<(), InitError> {
		if let Some(e) = self.engine.as_mut() {
			e.reinit(rate)?;
		}
		self.replay();
		Ok(())
	}
	fn replay(&mut self) {
		if let Some(e) = self.engine.as_mut() {
			let f = e.frame();
			self.setup.replay(e, f);
		}
	}
	/// an event at an absolute frame of the engine (in time order)
	pub fn event(&mut self, f: u64, w: &[u32; 4]) {
		self.setup.see(w);
		if let Some(e) = self.engine.as_mut() {
			e.push(f, w);
		}
	}

	/// the next frames: the engine, the effects, the safety chain. A sample past the engine bound
	/// (or not finite) faults the block: muted, the engine reset (a strict one stopped)
	pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) -> SafetyResult {
		match self.engine.as_mut() {
			Some(e) if !self.stopped => e.render(l, r, &mut self.fx, &self.fx_values),
			_ => {
				l.fill(0.0);
				r.fill(0.0);
			}
		}
		self.out(l, r)
	}
	/// the engine's samples (through the effects) out: the bound, then the safety chain
	// (!(x <= bound): a NaN breaks it too)
	#[allow(clippy::neg_cmp_op_on_partial_ord)]
	fn out(&mut self, l: &mut [f32], r: &mut [f32]) -> SafetyResult {
		if let Some(i) = (0..l.len()).find(|&i| !(l[i].abs() <= ENGINE_BOUND) || !(r[i].abs() <= ENGINE_BOUND)) {
			l[i] = f32::NAN; // (a fault below: the block muted, the engine reset)
			if self.engine.as_ref().is_some_and(|e| e.strict) {
				self.stopped = true;
			}
		}
		let res = self.safety.process(l, r);
		if res.fault {
			self.panic();
			self.fx.reset();
		}
		res
	}
	/// the next frames of the engine and the effects alone: what render() gives the safety chain
	/// (the engine's output, as the plugins give it); silence with no engine
	pub fn render_engine(&mut self, l: &mut [f32], r: &mut [f32]) {
		match self.engine.as_mut() {
			Some(e) => e.render(l, r, &mut self.fx, &self.fx_values),
			None => {
				l.fill(0.0);
				r.fill(0.0);
			}
		}
	}
	/// the next block whole, tapped (an offline render's, offline.rs): the engine's from its events,
	/// or from the voices' controls when given; at Tap::Engine its samples as the component gives
	/// them, else through the effects and out as render_engine() and render() play them
	pub(crate) fn block(
		&mut self,
		controls: Option<(&[NscVoice], &NscGlobals)>,
		tap: Tap,
		l: &mut [f32; NSC_BLOCK],
		r: &mut [f32; NSC_BLOCK],
	) {
		let mut out = [[0.0f32; NSC_BLOCK]; 2];
		if !self.stopped
			&& let Some(e) = self.engine.as_mut()
		{
			let (_, events) = e.blocks.next_block();
			engine_block(&mut e.inst, events, controls, &mut out);
			if tap != Tap::Engine {
				effects_block(&mut self.fx, &self.fx_values, &mut out);
				out = out.map(|c| c.map(flush));
			}
		}
		[*l, *r] = out;
		if tap == Tap::Output {
			let _ = self.out(l, r);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::offline::mpe_controller_performance;

	/// a MIDI 1.0 control change on channel 1, in UMP
	fn cc(s: &mut MidiSetup, c: u32, v: u32) {
		s.see(&[0x20b0_0000 | c << 8 | v, 0, 0, 0]);
	}

	#[test]
	fn an_nrpns_data_entry_is_no_bend_range() {
		let mut s = MidiSetup::default();
		cc(&mut s, 101, 0);
		cc(&mut s, 100, 0);
		cc(&mut s, 6, 12); // (RPN 0, the bend range: 12)
		cc(&mut s, 99, 1);
		cc(&mut s, 98, 2);
		cc(&mut s, 6, 40); // (an NRPN's data entry)
		assert_eq!(s.range(0), Some([12, 0]), "the bend range as RPN 0 set it");
	}

	#[test]
	fn the_mpe_setup_reaches_a_new_engine() {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		// the controller's stream with a bend range of 12, not the default 48
		let mut ev = mpe_controller_performance(48000, 2.0);
		for e in &mut ev {
			if (e.w[0] & 0xfff0_ff00) == 0x20b0_0600 && (e.w[0] >> 16 & 0xf) != 0 {
				e.w[0] = (e.w[0] & 0xffff_ff00) | 12;
			}
		}
		let run = |switch_first: bool| {
			let mut p = Player::default();
			assert!(p.prepare(48000));
			p.safety_mut().set_now_db(0.0);
			let (a, b) = (Engine::new(c, 48000).expect("48 kHz"), Engine::new(c, 48000).expect("48 kHz"));
			let mut k = 0;
			if switch_first {
				// the setup goes to engine a, then the switch to b
				p.engine = Some(a);
				while k < ev.len() && ev[k].frame == 0 {
					p.event(0, &ev[k].w);
					k += 1;
				}
				let _ = p.swap(Some(b));
			} else {
				p.engine = Some(b);
			}
			let (mut out, mut r) = (vec![0.0f32; 48000 * 2], vec![0.0f32; 48000 * 2]);
			for f in (0..out.len()).step_by(256) {
				while k < ev.len() && ev[k].frame < (f + 256) as u64 {
					p.event(ev[k].frame, &ev[k].w);
					k += 1;
				}
				p.render(&mut out[f..f + 256], &mut r[f..f + 256]);
			}
			out
		};
		let (direct, switched) = (run(false), run(true));
		// (the switch fades in over 30 ms: compare after it)
		let same = (48000 / 10..direct.len()).all(|i| (direct[i] - switched[i]).abs() <= 1e-6 * (1.0 + direct[i].abs()));
		assert!(same, "an MCM and a bend range sent before an engine switch reach the new engine");
	}
}
