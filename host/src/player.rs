// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A host's sound. The engine: an instance and its blocks (UMP events queued at absolute frames, a
//! 32-frame block rendered when its first frame is due, a late event to the next block), each block
//! through the master effects (fx.rs) — the one composition every awva host plays (the plugins, the
//! app, the offline renders), so they play the same, sample for sample, with one rule for a full
//! queue (Engine::push) and one for a broken engine (Engine::render). The Player, the app's sound:
//! the engine playing, the master effects after it (the board's: they outlive an engine swap), the
//! safety chain after them (safety.rs), and the controller's MIDI setup it was given, so a new
//! engine, or one reset or initialised again, hears the controller's MPE Configuration Message and
//! bend range again.
//!
//! Threads: an Engine is made, initialised and set up on one thread (the app's UI thread, the
//! plugin's main thread), then given to the audio thread (it is moved there); another thread reads
//! its values through a View (awva-host's, any-thread reads).
use awva_component::abi::{NSC_BLOCK, NscEvent, NscGlobals, NscVoice};
use awva_component::conformance::Conformance;

use crate::blocks::{Blocks, flush};
use crate::component::Component;
use crate::fx::{self, Fx};
use crate::instance::{InitError, Instance};
use crate::offline::Tap;
use crate::safety::{Safety, SafetyResult};

/// the voices an engine plays with in every host (the app, the plugins, the offline renders'
/// default), or its component's max_voices if fewer
pub const MAX_VOICES: i32 = 10;

/// the bound on an engine's output at its scale (nominal +-1): the peak the conformance contract
/// lets extreme but legal parameter writes reach (Conformance's fuzz_peak). Past it, or not finite,
/// the engine is broken.
pub const ENGINE_BOUND: f32 = Conformance::DEFAULT.fuzz_peak;

/// An event the queue couldn't take: lost, and the engine ended every note for it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

/// The engine's output broke the bound: its blocks from there silent, every note ended, the
/// effects from silence
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault;

/// An engine as every host plays it: an instance with MAX_VOICES voices (or its own), and its blocks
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
	/// stopped for good at its first fault in the Player (a package's own engine), rather than reset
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
	/// init at another rate, the sound kept (nsc.h: init again at a new rate); refused: nothing
	/// changed. Nothing queued, the rest of the block playing silent (the instance's clock never
	/// goes back: a frame placed on it stays valid)
	pub fn reinit(&mut self, rate: i32) -> Result<(), InitError> {
		self.inst.reinit(rate, self.voices)?;
		self.blocks.stop();
		Ok(())
	}
	/// every note ended: the instance reset, nothing queued, the rest of the block playing silent
	/// (its clock goes on)
	pub fn panic(&mut self) {
		self.inst.reset();
		self.blocks.stop();
	}
	/// every note ended and its time from the start again (frame 0: a plugin's activation, a
	/// host's reset): the instance reset, nothing queued
	pub fn reset(&mut self) {
		self.inst.reset();
		self.blocks.clear();
	}
	/// the absolute frame the next sample out has
	pub fn frame(&self) -> u64 {
		self.blocks.frame()
	}
	/// nothing queued, and the rest of the block playing silent (Blocks::idle)
	pub fn idle(&self) -> bool {
		self.blocks.idle()
	}
	/// an event at an absolute frame (events in time order), with its note id (nsc_event.note_id;
	/// -1 none). The queue full (4096 events ahead of the audio): `play_to` plays the host's audio
	/// up to the event first if it can (its blocks take their events), and the event goes in then.
	/// Still full (more at about one time than the queue holds): the event is lost and the engine
	/// ends every note (panic), Err(Lost) for the host to say so: a Note Off lost never leaves a
	/// note hanging.
	pub fn push(&mut self, f: u64, w: [u32; 4], note_id: i32, play_to: impl FnOnce(&mut Engine)) -> Result<(), Lost> {
		if self.blocks.push(f, w, note_id).is_ok() {
			return Ok(());
		}
		play_to(self);
		if self.blocks.push(f, w, note_id).is_ok() {
			return Ok(());
		}
		self.panic();
		Err(Lost)
	}
	/// the next l.len() frames (l and r the same length): each block of the engine's through the
	/// master effects at these values; the note ids the component hands back to `ended(i, id)`, at
	/// frame i of l. A block not finite or past ENGINE_BOUND (a broken engine): it and the rest of
	/// the frames silent, the effects from silence, and the engine ends every note (panic): Err(Fault)
	pub fn render(
		&mut self,
		l: &mut [f32],
		r: &mut [f32],
		effects: &mut Fx,
		values: &[f32; fx::COUNT],
		mut ended: impl FnMut(usize, i32),
	) -> Result<(), Fault> {
		let (inst, mut fault) = (&mut self.inst, false);
		self.blocks.play(l, r, |i, _, events, out| {
			if fault {
				*out = [[0.0; NSC_BLOCK]; 2]; // (its events dropped: the panic below drops the rest)
			} else {
				engine_block(inst, events, None, out, |id| ended(i, id));
			}
			fault |= through_effects(out, effects, values).is_err();
		});
		if fault {
			self.panic();
			return Err(Fault);
		}
		Ok(())
	}
	/// the next block whole, on the blocks' grid (an offline render's, offline.rs): from its events,
	/// or from the voices' controls when given; its samples as the component gives them
	fn block(&mut self, controls: Option<(&[NscVoice], &NscGlobals)>, out: &mut [[f32; NSC_BLOCK]; 2]) {
		let (_, events) = self.blocks.next_block();
		engine_block(&mut self.inst, events, controls, out, |_| {});
	}
}

/// one block of an instance into out: from its events, or from the voices' controls
/// (process_voices: the embedded profile) when given; the note ids it hands back to ended
fn engine_block(
	e: &mut Instance,
	events: &[NscEvent],
	controls: Option<(&[NscVoice], &NscGlobals)>,
	out: &mut [[f32; NSC_BLOCK]; 2],
	ended: impl FnMut(i32),
) {
	match controls {
		Some((voices, g)) => e.process_voices(voices, g, out),
		None => e.process(events, out),
	}
	e.ended_all(ended);
}

/// one block of the engine's through the master effects at these values. Not finite or past
/// ENGINE_BOUND (a broken engine): silent, and the effects from silence before it, Err(Fault)
// (!(x <= bound): a NaN breaks it too)
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn through_effects(out: &mut [[f32; NSC_BLOCK]; 2], effects: &mut Fx, values: &[f32; fx::COUNT]) -> Result<(), Fault> {
	let broken = out.iter().flatten().any(|&x| !(x.abs() <= ENGINE_BOUND));
	if broken {
		*out = [[0.0; NSC_BLOCK]; 2];
		effects.reset();
	}
	effects.sync(values);
	effects.process(out);
	if broken { Err(Fault) } else { Ok(()) }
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
	// Last effective writes in arrival order. Member channels and MIDI 1/2
	// share one bend range, so channel order can change the resulting pitch.
	order: [[u64; 4]; 16],
	serial: u64,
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
				let range = c.lsb == 0;
				let d = if range { &mut c.range } else { &mut c.mcm };
				if cc == 38 {
					d[1] = v; // the decoder only changes these controls on Data Entry MSB
				} else if (range && v > 0) || (!range && v <= 15) {
					d[0] = v;
					d[2] = 1;
					self.serial += 1;
					self.order[ch][range as usize] = self.serial;
				}
			}
		} else if mt == 4 && status == 0x2 {
			// a Registered Controller
			let bank = (w[0] >> 8) & 0x7f;
			let index = w[0] & 0x7f;
			let top = w[1] >> 25;
			if bank == 0 && ((index == 0 && top > 0) || (index == 6 && top <= 15)) {
				self.serial += 1;
				self.order[ch][2 + (index == 0) as usize] = self.serial;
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

	/// the setup again, into an engine at its frame f (its queue empty: a new engine, or one that
	/// stopped; 192 events at most)
	fn replay(&self, e: &mut Engine, f: u64) {
		let mut push = |w: [u32; 4]| {
			let _ = e.push(f, w, -1, |_| {});
		};
		let mut writes = [0u8; 64];
		let mut count = 0;
		for (i, &serial) in self.order.iter().flatten().enumerate() {
			if serial != 0 {
				writes[count] = i as u8;
				count += 1;
			}
		}
		writes[..count].sort_unstable_by_key(|&i| self.order[i as usize / 4][i as usize % 4]);
		for &i in &writes[..count] {
			let ch = i as usize / 4;
			let c = &self.ch[ch];
			if i % 4 >= 2 {
				let p = if i % 4 == 2 { c.mcm2 } else { c.range2 };
				push([p[0], p[1], 0, 0]);
			} else {
				let base = 0x20b0_0000u32 | (ch as u32) << 16;
				let (d, lsb) = if i % 4 == 0 { (c.mcm, 6) } else { (c.range, 0) };
				for (cc, value) in [(101, 0), (100, lsb), (6, d[0]), (38, d[1])] {
					push([base | cc << 8 | value as u32, 0, 0, 0]);
				}
			}
		}
		// Restore complete, partial and null selections for subsequent Data Entry.
		for (ch, c) in self.ch.iter().enumerate() {
			if (c.msb, c.lsb) != (127, 127) || c.range[2] != 0 || c.mcm[2] != 0 {
				let base = 0x20b0_0000u32 | (ch as u32) << 16;
				push([base | 101 << 8 | c.msb as u32, 0, 0, 0]);
				push([base | 100 << 8 | c.lsb as u32, 0, 0, 0]);
			}
		}
	}
}

/// Why the Player didn't take a rate (nothing changed)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateError {
	/// the effects don't run at it (fx::RATES)
	Effects(i32),
	/// the engine refused it
	Init(InitError),
}

/// What a buffer of the Player did
#[derive(Clone, Copy, Debug)]
pub struct Played {
	/// the safety chain's peaks and least gain
	pub out: SafetyResult,
	/// the engine broke the bound: the buffer muted, the engine reset (a strict one stopped)
	pub fault: bool,
}

/// The sound: the engine playing (none: silence), the master effects and their values, the safety
/// chain, the controller's MIDI setup, at a rate (48 kHz until set_rate)
pub struct Player {
	engine: Option<Box<Engine>>,
	fx: Fx,
	fx_values: [f32; fx::COUNT],
	safety: Safety,
	setup: MidiSetup,
	rate: i32,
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
			rate: 48000,
			stopped: false,
		}
	}
}

impl Player {
	/// the rate it plays at
	pub fn rate(&self) -> i32 {
		self.rate
	}
	/// another rate, all or nothing: the engine initialised at it (its sound kept), the effects and
	/// the safety chain from silence at it, the controller's setup replayed. Err: the effects don't
	/// run at it, or the engine refused it: nothing changed
	pub fn set_rate(&mut self, rate: i32) -> Result<(), RateError> {
		if !fx::RATES.contains(&rate) {
			return Err(RateError::Effects(rate));
		}
		if let Some(e) = self.engine.as_mut() {
			e.reinit(rate).map_err(RateError::Init)?;
		}
		let ran = self.fx.init(rate);
		debug_assert!(ran, "a rate in RATES");
		self.safety.prepare(rate);
		self.rate = rate;
		self.replay();
		Ok(())
	}
	/// the effects and the safety chain from silence (their values kept): a stream's start
	pub fn restart(&mut self) {
		self.fx.reset();
		self.safety.prepare(self.rate);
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

	// Every way the engine forgets the MIDI it was sent (a new one, a panic, a lost event, a fault,
	// an init at another rate) goes through replay(): the controller's setup sent to it at once.

	/// a new engine (None: silence): the controller's setup replayed into it, faded in; the old one
	/// returned
	pub fn swap(&mut self, next: Option<Box<Engine>>) -> Option<Box<Engine>> {
		let old = std::mem::replace(&mut self.engine, next);
		self.stopped = false;
		self.replay();
		self.safety.fade_in(0.030);
		old
	}
	/// every note ended: the engine reset, nothing queued, the controller's setup replayed
	pub fn panic(&mut self) {
		if let Some(e) = self.engine.as_mut() {
			e.panic();
		}
		self.replay();
	}
	fn replay(&mut self) {
		if let Some(e) = self.engine.as_mut() {
			let f = e.frame();
			self.setup.replay(e, f);
		}
	}
	/// an event at an absolute frame of the engine (in time order). The queue full: lost, every
	/// note ended (Engine::push; the app's MIDI is placed ahead of the buffer it comes in, so its
	/// audio can't be played up to it first)
	pub fn event(&mut self, f: u64, w: &[u32; 4]) {
		let _ = self.try_event(f, w);
	}
	/// As event(), reporting a queue overflow so the caller can forget any
	/// per-input ownership of the notes which the engine has ended.
	pub fn try_event(&mut self, f: u64, w: &[u32; 4]) -> Result<(), Lost> {
		self.setup.see(w);
		if let Some(e) = self.engine.as_mut()
			&& e.push(f, *w, -1, |_| {}).is_err()
		{
			self.replay();
			return Err(Lost);
		}
		Ok(())
	}

	/// the next frames: the engine through the effects (Engine::render), the safety chain. A fault
	/// mutes the buffer and fades in again (a strict engine stopped)
	pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) -> Played {
		let fault = match self.engine.as_mut() {
			Some(e) if !self.stopped => e.render(l, r, &mut self.fx, &self.fx_values, |_, _| {}).is_err(),
			_ => {
				l.fill(0.0);
				r.fill(0.0);
				false
			}
		};
		if fault {
			l.fill(0.0);
			r.fill(0.0);
			self.faulted();
		}
		Played { out: self.safety.process(l, r), fault }
	}
	/// after a fault (the engine reset, the effects from silence): its setup again, the output faded
	/// in; a strict engine stopped
	fn faulted(&mut self) {
		self.stopped = self.engine.as_ref().is_some_and(|e| e.strict);
		self.replay();
		self.safety.fade_in(0.300);
	}
	/// the next block whole, tapped (an offline render's, offline.rs): the engine's from its events,
	/// or from the voices' controls when given; at Tap::Engine its samples as the component gives
	/// them, else through the effects and out as render() plays them
	pub(crate) fn block(
		&mut self,
		controls: Option<(&[NscVoice], &NscGlobals)>,
		tap: Tap,
		l: &mut [f32; NSC_BLOCK],
		r: &mut [f32; NSC_BLOCK],
	) {
		let mut out = [[0.0f32; NSC_BLOCK]; 2];
		let mut fault = false;
		if !self.stopped
			&& let Some(e) = self.engine.as_mut()
		{
			e.block(controls, &mut out);
			if tap != Tap::Engine {
				if through_effects(&mut out, &mut self.fx, &self.fx_values).is_err() {
					e.panic();
					fault = true;
				}
				out = out.map(|c| c.map(flush));
			}
		}
		if fault {
			self.faulted();
		}
		[*l, *r] = out;
		if tap == Tap::Output {
			let _ = self.safety.process(l, r);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::offline::mpe_controller_performance;
	use awva_component::abi::{NscComponent, NscConfig, NscDesc};
	use std::ffi::c_void;

	const VA: &NscComponent = &awva_va::awva_va_full;

	/// va's init, at 48 kHz whatever the rate asked (a component that runs at every rate it declares)
	unsafe extern "C" fn init_any_rate(s: *mut c_void, st: *mut c_void, b: *mut c_void, cfg: *const NscConfig) -> i32 {
		// SAFETY: the host's arguments, passed on
		unsafe { (VA.init)(s, st, b, &NscConfig { sample_rate: 48000, ..*cfg }) }
	}
	/// va's process, then sample 5 of its block at the value of these bits while a voice sounds
	unsafe extern "C" fn sounding_at<const BITS: u32>(s: *mut c_void, n: i32, ev: *const NscEvent, k: i32, out: *const *mut f32) {
		// SAFETY: the host's arguments, passed on; its first channel of n frames
		unsafe {
			(VA.process)(s, n, ev, k, out);
			if (VA.active_voices)(s) > 0 {
				*(*out).add(5) = f32::from_bits(BITS);
			}
		}
	}
	/// va with its rates edited (and taken: init_any_rate) and its process another
	fn va_with(
		min_rate: i32,
		max_rate: i32,
		process: unsafe extern "C" fn(*mut c_void, i32, *const NscEvent, i32, *const *mut f32),
	) -> Component {
		// SAFETY: va's descriptor, constant data
		let d = NscDesc { min_rate, max_rate, ..unsafe { *VA.desc } };
		Component::new(Box::leak(Box::new(NscComponent {
			desc: Box::leak(Box::new(d)),
			init: init_any_rate,
			reset: VA.reset,
			mode: VA.mode,
			process,
			process_voices: VA.process_voices,
			active_voices: VA.active_voices,
			ended: VA.ended,
			voices: VA.voices,
			preset: VA.preset,
			set_preset: VA.set_preset,
			param: VA.param,
			set_param: VA.set_param,
			param_index: VA.param_index,
			load_preset: VA.load_preset,
			save_preset: VA.save_preset,
			load_values: VA.load_values,
		})))
		.expect("va's ABI")
	}
	/// a Note On (MIDI 2.0, channel 1) of key 60
	const NOTE_ON: [u32; 4] = [0x4091_3c00, 0xc000_0000, 0, 0];
	const NOTE_OFF: [u32; 4] = [0x4081_3c00, 0, 0, 0];

	/// a Player playing an engine of c, a note held from frame 0; its first 1024 frames rendered
	fn playing(c: Component, strict: bool) -> (Player, Vec<Played>) {
		let mut p = Player::default();
		let mut e = Engine::new(c, 48000).expect("48 kHz");
		e.set_strict(strict);
		let _ = p.swap(Some(e));
		p.event(0, &NOTE_ON);
		let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
		let played = (0..4).map(|_| p.render(&mut l, &mut r)).collect();
		(p, played)
	}

	#[test]
	fn a_broken_engine_faults_before_the_effects() {
		// (final review awva-rest 1) the bound is checked on the engine's own block: the effects
		// clamp and limit theirs, so after them a NaN or a blow-up never showed
		let broken = [
			("NaN", va_with(11025, 192000, sounding_at::<0x7fc0_0000>)),
			("1e30", va_with(11025, 192000, sounding_at::<0x7149_f2ca>)),
			("-20", va_with(11025, 192000, sounding_at::<0xc1a0_0000>)),
		];
		for (what, c) in broken {
			let (mut p, played) = playing(c, false);
			assert!(played[0].fault, "{what}: a fault");
			assert_eq!(p.engine().expect("set").instance().active_voices(), 0, "{what}: the engine reset, every note ended");
			let (mut l, mut r) = ([1.0f32; 256], [1.0f32; 256]);
			assert!(!p.render(&mut l, &mut r).fault && l.iter().chain(&r).all(|&x| x == 0.0), "{what}: then silence, no fault");
			let (p, played) = playing(c, true);
			assert!(played[0].fault && p.stopped(), "{what}: a strict engine stopped");
		}
	}

	#[test]
	fn a_loud_engine_within_the_bound_plays_on() {
		let (p, played) = playing(va_with(11025, 192000, sounding_at::<0x4100_0000>), true); // (8.0)
		assert!(played.iter().all(|x| !x.fault) && !p.stopped());
		assert!(p.engine().expect("set").instance().active_voices() > 0);
	}

	#[test]
	fn a_rate_refused_changes_nothing() {
		// (final review awva-rest 2) a rate the effects don't run at (384 kHz; a component that
		// declares it is refused at Component::new): the engine isn't initialised at it (its note
		// sounds on), the player stays at its rate
		let (mut p, _) = playing(va_with(11025, 192000, VA.process), false);
		assert_eq!(p.set_rate(384000), Err(RateError::Effects(384000)));
		let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
		let _ = p.render(&mut l, &mut r);
		assert!(p.rate() == 48000 && p.engine().expect("set").instance().active_voices() > 0, "the engine as it was");
		// one that runs up to 96 kHz: refused by the engine, the effects as they were
		let (mut p, _) = playing(va_with(11025, 96000, VA.process), false);
		assert!(matches!(p.set_rate(192000), Err(RateError::Init(_))));
		let _ = p.render(&mut l, &mut r);
		assert!(p.rate() == 48000 && p.engine().expect("set").instance().active_voices() > 0);
		assert_eq!(p.set_rate(96000), Ok(()));
		assert_eq!(p.rate(), 96000);
	}

	#[test]
	fn a_note_off_the_queue_cant_take_ends_every_note() {
		// (final review awva-rest 5) 4096 events wait ahead of the audio: the Note Off after them is
		// lost, and the engine ends every note for it (it used to be dropped: the note hung)
		let (mut p, _) = playing(va_with(11025, 192000, VA.process), false);
		for _ in 0..4096 {
			p.event(48000, &[0x2090_4000, 0, 0, 0]); // (a Note On of another key, far ahead)
		}
		assert!(p.engine().expect("set").instance().active_voices() > 0, "the note sounds");
		assert_eq!(p.try_event(48000, &NOTE_OFF), Err(Lost));
		let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
		for _ in 0..48000 * 2 / 256 {
			let _ = p.render(&mut l, &mut r);
		}
		assert_eq!(p.engine().expect("set").instance().active_voices(), 0, "no note hangs");
	}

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
	fn replay_preserves_the_last_effective_bend_range_and_live_rpn_selection() {
		let render = |setup: &[[u32; 2]], later: &[u32], reset: u8| {
			let new_engine = || Engine::new(Component::new(VA).expect("va"), 48000).expect("48 kHz");
			let mut p = Player::default();
			p.safety_mut().set_now_db(0.0);
			p.swap(Some(new_engine()));
			for &[a, b] in setup {
				p.event(0, &[a, b, 0, 0]);
			}
			p.render(&mut [0.; 256], &mut [0.; 256]);
			match reset {
				1 => {
					p.swap(Some(new_engine()));
				}
				2 => p.panic(),
				_ => {}
			}
			let f = p.engine().expect("set").frame();
			for &w in later.iter().chain(&[0x20e1_0050, 0x2091_3c70, 0x20d1_6400]) {
				p.event(f, &[w, 0, 0, 0]);
			}
			let mut l = vec![0.; 8192];
			assert!(!p.render(&mut l, &mut vec![0.; 8192]).fault);
			l[4800..].to_vec()
		};
		let twelve = [[0x20b1_6500, 0], [0x20b1_6400, 0], [0x20b1_060c, 0]];
		let mut multi = vec![[0x20b2_6500, 0], [0x20b2_6400, 0], [0x20b2_0630, 0], [0x4021_0000, 24 << 25]];
		multi.extend(twelve);
		multi.push([0x20b1_0600, 0]); // ignored, not a new range
		let select = [[0x20b1_6500, 0], [0x20b1_6400, 0], [0x20b1_0630, 0]];
		for reset in 0..=2 {
			let expected = render(&twelve, &[], reset);
			assert!(expected != render(&select, &[], reset));
			assert!(expected == render(&multi, &[], reset));
			assert!(expected == render(&select, &[0x20b1_060c], reset));
		}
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
