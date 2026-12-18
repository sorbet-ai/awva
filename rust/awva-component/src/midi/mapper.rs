// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! MIDI in -> the engines' voice controls (awva_sdk/note_mapper.h): the decoder (ump.rs), the voices
//! (allocator.rs, mono.rs). NoteMapper<NOTES, VOICES, STEP_QUEUE> holds NOTES notes at once on at
//! most VOICES voices and takes STEP_QUEUE messages a control step.
//!
//! Time: MIDI is taken in fixed steps, the host's control rate (set_step(): 2 ms unless it says
//! another): message() and ump() queue, step() runs one step (the voices' level decay, the strike
//! fade if one is fading, then the messages queued since the last step).
//!
//! The C++ passes the mapper itself to its decoder and allocator as their host; here the host's
//! part is its own struct (Voices), so the borrows are apart. The calls are the same, in the same
//! order.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use super::allocator::{AllocatorHost, VoiceAllocator};
use super::mono::{Mono, MonoStyle};
use super::ump::{Decoder, DecoderHost};
use crate::dsp::{INSTRUMENT_AT_REST, InstrumentControls, NOTE_AT_REST, NoteControls};

/// a note slot's key is down, its level floor (the allocator's host)
pub struct Keys<const NOTES: usize> {
	held: [bool; NOTES],
	floor: [f32; NOTES],
}

impl<const NOTES: usize> AllocatorHost for Keys<NOTES> {
	fn held(&self, s: usize) -> bool {
		self.held[s]
	}
	fn floor(&self, s: usize) -> f32 {
		self.floor[s]
	}
}

/// the mapper's state the decoder writes to (the decoder's host)
pub struct Voices<const NOTES: usize, const VOICES: usize> {
	alloc: VoiceAllocator<NOTES, VOICES>,
	keys: Keys<NOTES>,
	vc: [NoteControls; VOICES],
	g: InstrumentControls,
	nv: i32,
	mono: Mono<NOTES>,
	mono_on: bool,
	step_s: f32, // the control step's length
	bend_range: f32,
}

impl<const NOTES: usize, const VOICES: usize> Voices<NOTES, VOICES> {
	/// mono: every held key plays the one voice; the voice is the player's, each step; the last
	/// key's release is the voice's at once
	fn write_mono(&mut self, s: usize, n: &NoteControls) {
		self.mono.note(s as i32, n);
		if self.mono.empty() {
			if self.alloc.voice(s) < 0 {
				return;
			}
			self.vc[0] = *self.mono.voice();
			return;
		}
		let top = self.mono.top() as usize;
		if self.alloc.voice(top) < 0 {
			self.alloc.take(top, 0);
		}
	}
}

impl<const NOTES: usize, const VOICES: usize> DecoderHost for Voices<NOTES, VOICES> {
	/// a note starts: held, its level, a voice
	fn note_started(&mut self, s: usize, n: &NoteControls) {
		self.keys.held[s] = true;
		self.alloc.set_level(s, n.pressure + n.pressure_rate); // a new note: no old estimate
		if self.mono_on {
			return; // (its voice is the mono voice, at note_changed)
		}
		let _ = self.alloc.start(&self.keys, s, 0);
	}
	fn note_changed(&mut self, s: usize, n: &NoteControls) {
		self.keys.held[s] = n.gate != 0;
		self.keys.floor[s] = if n.gate != 0 { n.pressure + n.pressure_rate } else { -1.0 };
		self.alloc.raise_level(s, self.keys.floor[s]);
		if self.mono_on {
			self.write_mono(s, n);
			return;
		}
		let v = self.alloc.voice(s);
		if v < 0 {
			return;
		}
		self.vc[v as usize] = *n;
	}
	fn note_silenced(&mut self, s: usize) {
		if self.mono_on {
			// (the note leaves the player's keys)
			let mut c = self.vc[0];
			c.pressure = 0.0;
			c.pressure_rate = 0.0;
			c.gate = 0;
			self.write_mono(s, &c);
			return;
		}
		let v = self.alloc.voice(s);
		if v < 0 {
			return;
		}
		let c = &mut self.vc[v as usize];
		c.pressure = 0.0;
		c.pressure_rate = 0.0;
		c.gate = 0;
	}
	fn note_dropped(&mut self, s: usize) {
		self.note_silenced(s);
		self.keys.held[s] = false;
		self.keys.floor[s] = -1.0;
	}
	fn echoed(&self, _: usize) -> bool {
		false // (nothing goes out)
	}
	fn bend_range(&self) -> f32 {
		self.bend_range
	}
	/// (the default MPE lower zone: channel 1 is the zone master)
	fn zone_master(&self, channel: usize) -> bool {
		channel == 0
	}
	fn set_bend_range(&mut self, semitones: f32) {
		self.bend_range = semitones;
	}
	fn zone_configured(&mut self, _: usize, _: i32) {}
	fn set_sustain(&mut self, p: f32) {
		self.g.sustain = p;
	}
	fn bends_out_on(&self, _: usize) -> bool {
		false
	}
	fn bend_moved(&mut self, _: f32) {}
	fn set_accel(&mut self, g: f32) {
		self.g.motion.accel_g = g;
	}
	fn set_spin(&mut self, axis: usize, s: f32) {
		self.g.motion.spin[axis] = s;
	}
}

pub struct NoteMapper<const NOTES: usize, const VOICES: usize, const STEP_QUEUE: usize> {
	dec: Decoder<NOTES>,
	v: Voices<NOTES, VOICES>,
	queue: [[u32; 2]; STEP_QUEUE], // UMP packets (only the first `queued` are read)
	queued: usize,
}

impl<const NOTES: usize, const VOICES: usize, const STEP_QUEUE: usize> NoteMapper<NOTES, VOICES, STEP_QUEUE> {
	/// messages per step
	pub const QUEUE: usize = STEP_QUEUE;
	/// notes held at once (one more takes the oldest)
	pub const NOTES: usize = NOTES;
	pub const MAX_VOICES: usize = VOICES;
	const _CHECK: () = assert!(NOTES >= 1 && VOICES >= 1, "a note and a voice at least");

	/// as constructed for `voices` voices (in place)
	pub fn init(&mut self, voices: i32) {
		let () = Self::_CHECK;
		self.dec.init();
		let v = &mut self.v;
		v.alloc.init();
		v.keys.held = [false; NOTES];
		v.keys.floor = [0.0; NOTES];
		v.vc = [NOTE_AT_REST; VOICES];
		v.g = INSTRUMENT_AT_REST;
		v.nv = voices.clamp(1, VOICES as i32);
		v.mono.init(MonoStyle::DEFAULT);
		v.mono_on = false;
		v.step_s = 0.002;
		v.bend_range = 48.0;
		self.queued = 0;
		let nv = self.v.nv;
		self.v.alloc.set_voices(nv);
	}

	/// one MIDI message (status byte first), for the next step; false: the queue is full
	pub fn message(&mut self, m: &[u8]) -> bool {
		let len = m.len();
		if len < 1 || m[0] < 0x80 || m[0] >= 0xf0 {
			return true; // (system messages: nothing to play)
		}
		// (as MIDI 1.0 in UMP: type 2)
		self.ump(
			0x2000_0000
				| (m[0] as u32) << 16
				| (if len > 1 { (m[1] & 0x7f) as u32 } else { 0 }) << 8
				| (if len > 2 { (m[2] & 0x7f) as u32 } else { 0 }),
			0,
		)
	}
	/// one UMP packet (MIDI 2.0: type 4, two words; MIDI 1.0: type 2, w1 unused), for the next step
	pub fn ump(&mut self, w0: u32, w1: u32) -> bool {
		let t = w0 >> 28;
		if t != 2 && t != 4 {
			return true; // (only channel voice messages play)
		}
		if self.queued == STEP_QUEUE {
			return false;
		}
		self.queue[self.queued] = [w0, w1];
		self.queued += 1;
		true
	}
	/// the step's queue is full: a message now would be refused (it waits for the next step)
	pub fn full(&self) -> bool {
		self.queued == STEP_QUEUE
	}
	/// one step: the voices' level decay, the strike fade, then the queued messages
	pub fn step(&mut self) {
		self.v.alloc.tick(&self.v.keys);
		if self.dec.fading() {
			self.dec.tick(&mut self.v);
		}
		for i in 0..self.queued {
			let p = self.queue[i];
			self.dec.packet(&mut self.v, &p);
			self.dec.flush(&mut self.v);
		}
		self.queued = 0;
		if self.v.mono_on && !self.v.mono.empty() {
			// the player: the voice from every held key, this step
			let s = self.v.step_s;
			self.v.mono.step(s);
			self.v.vc[0] = *self.v.mono.voice();
		}
	}
	/// the step's length in seconds (2 ms unless set)
	pub fn set_step(&mut self, seconds: f64) {
		self.v.alloc.set_step(seconds);
		self.dec.set_step(seconds);
		self.v.step_s = seconds as f32;
	}

	pub fn voices(&self) -> &[NoteControls] {
		&self.v.vc
	}
	pub fn num_voices(&self) -> i32 {
		self.v.nv
	}
	/// another voice count: notes on a voice beyond it lose it
	pub fn set_voices(&mut self, voices: i32) {
		self.v.nv = voices.clamp(1, VOICES as i32);
		let nv = self.v.nv;
		self.v.alloc.set_voices(nv);
		for v in nv as usize..VOICES {
			self.v.vc[v] = NOTE_AT_REST;
		}
	}
	/// mono: one voice, played by every held key; the held notes are forgotten on a switch, and
	/// the voices beyond the first go quiet
	pub fn set_mono(&mut self, on: bool) {
		if on == self.v.mono_on {
			return;
		}
		self.v.mono_on = on;
		self.v.mono.clear();
		if on {
			for v in 1..self.v.nv as usize {
				let c = &mut self.v.vc[v];
				c.pressure = 0.0;
				c.pressure_rate = 0.0;
				c.gate = 0;
			}
		}
	}
	pub fn mono(&self) -> bool {
		self.v.mono_on
	}
	/// how mono's voice goes note to note: the engine's family and the player's thresholds
	pub fn set_mono_style(&mut self, m: MonoStyle) {
		self.v.mono.set_style(m);
	}
	pub fn mono_style(&self) -> MonoStyle {
		*self.v.mono.style()
	}
	pub fn globals(&self) -> InstrumentControls {
		self.v.g
	}
	pub fn notes_held(&self) -> i32 {
		let mut n = 0;
		for s in 0..NOTES {
			n += (self.dec.channel(s) >= 0) as i32;
		}
		n
	}
	pub fn members(&self) -> i32 {
		self.dec.members()
	}
}
