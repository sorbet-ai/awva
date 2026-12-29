// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! MIDI in -> the engines' voice controls: the decoder (ump.rs), the voices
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
	/// voice v plays controls n: the voice keeps its own count of note starts (NoteControls::starts)
	fn play(&mut self, v: usize, n: &NoteControls) {
		let starts = self.vc[v].starts;
		self.vc[v] = *n;
		self.vc[v].starts = starts;
	}
	/// a new note starts on voice v
	fn start(&mut self, v: usize) {
		self.vc[v].starts = self.vc[v].starts.wrapping_add(1);
	}
	/// mono: every held key plays the one voice; the voice is the player's, each step; the last
	/// key's release is the voice's at once
	fn write_mono(&mut self, s: usize, n: &NoteControls) {
		self.mono.note(s as i32, n);
		if self.mono.empty() {
			if self.alloc.voice(s) < 0 {
				return;
			}
			let v = *self.mono.voice();
			self.play(0, &v);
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
			return; // (its voice is the mono voice, at note_changed; mono says when a note starts on it)
		}
		let v = self.alloc.start(&self.keys, s, 0);
		if v >= 0 {
			self.start(v as usize);
		}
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
		self.play(v as usize, n);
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
			let started = self.v.mono.step(s);
			let v = *self.v.mono.voice();
			self.v.play(0, &v);
			if started {
				self.v.start(0);
			}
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
	/// Change the voice layout without losing held keys or leaving a gate on
	/// a voice which their eventual releases can no longer reach.
	pub fn set_mono(&mut self, on: bool) {
		let v = &mut self.v;
		if on == v.mono_on {
			return;
		}
		v.mono_on = on;
		v.mono.clear();
		v.alloc.clear_assignments();
		for c in &mut v.vc[..v.nv as usize] {
			c.pressure = 0.0;
			c.pressure_rate = 0.0;
			c.gate = 0;
		}
		self.dec.replay_held(v);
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
	/// a note of this channel (0 .. 15) and key is in the table (held, or released and sounding on)
	pub fn holds(&self, channel: u8, key: u8) -> bool {
		(0..NOTES).any(|s| self.dec.channel(s) == channel as i32 && self.dec.key(s) == key as i32)
	}
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use crate::dsp::MonoFamily;
	use crate::midi::mono::MonoStyle;
	use crate::midi::timed::{MIDI_NOTES, MIDI_VOICES, step_seconds};
	use std::boxed::Box;

	/// the mapper of a PC component's MIDI side (shim.rs FullMidi's)
	type Mapper = NoteMapper<MIDI_NOTES, MIDI_VOICES, 512>;

	fn mapper<const N: usize, const V: usize, const Q: usize>(voices: i32) -> Box<NoteMapper<N, V, Q>> {
		// SAFETY: every field is valid as zeros; init() writes them
		let mut m: Box<NoteMapper<N, V, Q>> = unsafe { Box::new_zeroed().assume_init() };
		m.init(voices);
		m
	}
	fn pc(voices: i32) -> Box<Mapper> {
		mapper(voices)
	}

	/// messages, then one control step
	fn send<const N: usize, const V: usize, const Q: usize>(m: &mut NoteMapper<N, V, Q>, msgs: &[&[u8]]) {
		for x in msgs {
			assert!(m.message(x));
		}
		m.step();
	}

	/// the voice playing a note (pressure > 0 at its pitch)
	fn voice_of<const N: usize, const V: usize, const Q: usize>(m: &NoteMapper<N, V, Q>, note: f32) -> Option<usize> {
		m.voices()[..m.num_voices() as usize].iter().position(|c| c.pressure > 0.0 && (c.pitch - note).abs() < 1e-3)
	}

	#[track_caller]
	fn close(a: f32, b: f32) {
		assert!((a - b).abs() <= 1e-6 * b.abs().max(1.0), "{a} is not {b}");
	}

	#[test]
	fn a_note_on_and_off_as_the_decoder_maps_them() {
		let mut m = pc(10);
		assert_eq!(m.globals(), INSTRUMENT_AT_REST, "no pedal until one is sent");
		send(&mut *m, &[&[0x90, 60, 100]]); // (the master channel: not an MPE member)
		assert_eq!(voice_of(&*m, 60.0), Some(0));
		let c = |m: &Mapper| m.voices()[0];
		close(c(&m).pressure_rate, 100.0 / 127.0);
		close(c(&m).pressure, 100.0 / 127.0); // (until pressure comes, the velocity)
		send(&mut *m, &[]); // the strike fades
		close(c(&m).pressure_rate, 0.6 * 100.0 / 127.0);
		close(c(&m).pressure, 100.0 / 127.0);
		send(&mut *m, &[&[0xd0, 0]]); // channel pressure 0: a held note stays above 0
		close(c(&m).pressure, 1.0 / 127.0);
		send(&mut *m, &[&[0xd0, 64]]);
		close(c(&m).pressure, 64.0 / 127.0);
		send(&mut *m, &[&[0x80, 60, 40]]);
		assert_eq!(c(&m).pressure, 0.0);
		close(c(&m).pressure_rate, -40.0 / 127.0);
		assert_eq!(m.notes_held(), 0);
	}

	#[test]
	fn mpe_members_bend_press_and_colour_their_own_notes() {
		let mut m = pc(10);
		send(&mut *m, &[&[0x91, 60, 90], &[0x92, 64, 90]]); // member channels 2 and 3
		let (a, b) = (voice_of(&*m, 60.0), voice_of(&*m, 64.0));
		assert_eq!((a, b), (Some(0), Some(1)));
		send(&mut *m, &[&[0xe1, 0x00, 0x48]]); // channel 2's bend: (0x2400 - 0x2000) / 8192 x 48 = +6
		close(m.voices()[0].pitch, 66.0);
		close(m.voices()[1].pitch, 64.0);
		send(&mut *m, &[&[0xb2, 74, 127]]); // channel 3's timbre
		close(m.voices()[1].timbre, 63.0 / 64.0);
		assert_eq!(m.voices()[0].timbre, 0.0);
		send(&mut *m, &[&[0xd2, 32]]); // channel 3's pressure
		close(m.voices()[1].pressure, 32.0 / 127.0);
		close(m.voices()[0].pressure, 90.0 / 127.0);
		// the bend range (RPN 0 on a member channel), then the master channel's bend: the instrument's
		send(&mut *m, &[&[0xb1, 101, 0], &[0xb1, 100, 0], &[0xb1, 6, 24]]);
		close(m.voices()[0].pitch, 66.0); // (a new range applies from the next bend)
		send(&mut *m, &[&[0xe1, 0x00, 0x48]]); // the same bend: +3 at 24
		close(m.voices()[0].pitch, 63.0);
		send(&mut *m, &[&[0xe0, 0x00, 0x60]]); // master: (0x3000 - 0x2000) / 8192 x 2 = +1
		close(m.voices()[1].pitch, 65.0);
		close(m.voices()[0].pitch, 64.0);
		// the MPE Configuration Message with no channels: no zone, every channel is as the master
		send(&mut *m, &[&[0xb0, 101, 0], &[0xb0, 100, 6], &[0xb0, 6, 0]]);
		assert_eq!(m.members(), 0);
		send(&mut *m, &[&[0xb0, 64, 127]]); // sustain: the pedal
		assert_eq!(m.globals().sustain, 1.0);
	}

	#[test]
	fn more_notes_than_voices_take_a_released_voice_then_the_quietest_held_one() {
		let mut m = pc(2);
		send(&mut *m, &[&[0x90, 60, 100], &[0x90, 62, 30]]);
		send(&mut *m, &[&[0x80, 60, 0]]);
		send(&mut *m, &[&[0x90, 64, 80]]); // 60's released voice
		assert_eq!((voice_of(&*m, 64.0), voice_of(&*m, 62.0)), (Some(0), Some(1)));
		send(&mut *m, &[&[0x90, 65, 100]]); // both held: the quieter 62's
		assert_eq!((voice_of(&*m, 65.0), voice_of(&*m, 62.0), voice_of(&*m, 64.0)), (Some(1), None, Some(0)));
		send(&mut *m, &[&[0x90, 67, 10]]); // quieter than every held note: no voice
		assert_eq!((voice_of(&*m, 67.0), voice_of(&*m, 65.0)), (None, Some(1)));
	}

	#[test]
	fn fewer_voices_than_its_tables_give_notes_only_those_and_the_newest_sounds() {
		// (an engine of 4 voices on the PC's tables of 16)
		let mut m = pc(4);
		for k in 0..6u8 {
			send(&mut *m, &[&[0x90, 40 + k, 100]]);
		}
		send(&mut *m, &[]);
		assert!(m.voices()[4..].iter().all(|c| *c == NOTE_AT_REST), "no note on a voice past the engine's");
		assert!(voice_of(&*m, 45.0).is_some(), "the newest note has a voice");
	}

	#[test]
	fn motion_cc_is_global_on_channel_one_only() {
		let mut m = pc(2);
		send(&mut *m, &[&[0x91, 60, 88], &[0xb1, 74, 32], &[0xb0, 64, 127]]);
		let n = m.voices()[0];
		send(&mut *m, &[&[0xb1, 16, 127]]);
		assert_eq!(m.globals().motion.accel_g, 1.0);
		for value in 0..=127 {
			send(&mut *m, &[&[0xb0, 16, value]]);
			close(m.globals().motion.accel_g, 1.0 + 1.4 * value as f32 / 127.0);
		}
		assert!(m.ump(0x40b1_1000, 0));
		m.step();
		close(m.globals().motion.accel_g, 2.4);
		assert!(m.ump(0x40b0_1000, 0x8000_0000));
		m.step();
		close(m.globals().motion.accel_g, 1.7);
		assert!(m.ump(0x4030_0010, 0xc000_0000));
		m.step();
		close(m.globals().motion.accel_g, 3.0);
		send(&mut *m, &[&[0xb0, 16, 0]]);
		assert_eq!(m.globals().motion.accel_g, 1.0);
		assert_eq!(m.globals().sustain, 1.0);
		let after = m.voices()[0];
		assert_eq!((after.pitch, after.timbre, after.pressure, after.starts), (n.pitch, n.timbre, n.pressure, n.starts));
	}

	#[test]
	fn midi2_per_note_timbre_on_one_channel_which_cc74_then_leaves_alone() {
		// Registered Per-Note Controller 74 (brightness), or a sensor's Assignable 2
		let mut m = pc(4);
		for (w0, w1) in [
			(0x4090_3c00, 0xc000_0000), // note 60, channel 1
			(0x4090_4000, 0xc000_0000), // note 64, channel 1
			(0x4010_3c02, 0xc000_0000), // APNC 2 of note 60: +0.5
			(0x4000_404a, 0x4000_0000), // RPNC 74 of note 64: -0.5
		] {
			assert!(m.ump(w0, w1));
		}
		m.step();
		let timbre = |m: &Mapper, note: f32| voice_of(m, note).map(|v| m.voices()[v].timbre);
		let (y60, y64) = (timbre(&m, 60.0).expect("60"), timbre(&m, 64.0).expect("64"));
		close(y60, 0.5);
		close(y64, -0.5);
		assert!(m.ump(0x40b0_4a00, 0xffff_ffff)); // the channel's CC74: the notes keep their own
		m.step();
		assert_eq!((timbre(&m, 60.0), timbre(&m, 64.0)), (Some(y60), Some(y64)));
	}

	/// how many notes a mapper of N notes holds, pressed one after another on one channel
	fn notes_held_after<const N: usize, const V: usize>(pressed: u8) -> i32 {
		let mut m = mapper::<N, V, 128>(V as i32);
		for k in 0..pressed {
			assert!(m.message(&[0x90, 40 + k, 100]));
		}
		m.step();
		m.notes_held()
	}

	#[test]
	fn its_tables_are_the_hosts_size_and_a_note_past_them_takes_the_oldest() {
		assert_eq!(notes_held_after::<4, 2>(4), 4);
		assert_eq!(notes_held_after::<4, 2>(6), 4); // (the oldest two taken)
		assert_eq!(notes_held_after::<64, 16>(40), 40);
		assert_eq!(notes_held_after::<84, 10>(84), 84); // (an embedded host's keys and MIDI notes)
		// with more notes than slots the oldest goes: its voice plays the newest note
		let mut m = mapper::<2, 2, 4>(2);
		for k in [60, 62, 64] {
			send(&mut *m, &[&[0x90, k, 100]]);
		}
		assert_eq!((voice_of(&*m, 60.0), voice_of(&*m, 62.0).is_some(), voice_of(&*m, 64.0).is_some()), (None, true, true));
	}

	#[test]
	fn at_a_2_ms_step_the_level_decay_and_the_strike_fade_are_the_2_ms_literals_bit_for_bit() {
		// a crowded, struck performance (more notes than voices: the allocator's levels decide)
		// through the mapper as initialized (the literals) and set to a 2 ms step
		let (mut a, mut b) = (pc(10), pc(10));
		b.set_step(step_seconds(48000, 500));
		let mut rng = 99u32;
		for k in 0..4000u32 {
			rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			if k.is_multiple_of(7) {
				let m =
					[if (rng >> 8).is_multiple_of(3) { 0x80 } else { 0x90 }, 40 + ((rng >> 24) % 40) as u8, 1 + ((rng >> 16) % 127) as u8];
				assert!(a.message(&m) && b.message(&m));
			}
			a.step();
			b.step();
			let bits =
				|c: &NoteControls| ([c.pitch, c.pressure, c.pressure_rate, c.timbre, c.velocity, c.release].map(f32::to_bits), c.gate);
			assert!(a.voices().iter().zip(b.voices()).all(|(x, y)| bits(x) == bits(y)), "step {k}");
		}
	}

	#[test]
	fn a_note_on_starts_a_note_on_its_voice_and_a_bend_or_slide_never_does() {
		// (engines-9: a voice's new note was guessed from its pitch jumping a semitone in a block)
		let mut m = pc(1);
		let starts = |m: &Mapper| m.voices()[0].starts;
		assert_eq!(starts(&m), 0);
		send(&mut *m, &[&[0x91, 60, 100]]); // (a member channel: its own bend, range 48)
		assert_eq!(starts(&m), 1);
		send(&mut *m, &[&[0xe1, 0x7f, 0x7f]]); // the whole range up in one step: +48
		assert!(m.voices()[0].pitch > 107.0);
		assert_eq!(starts(&m), 1, "a bend is the same note");
		send(&mut *m, &[&[0xe1, 0x00, 0x40], &[0x81, 60, 0]]);
		send(&mut *m, &[&[0x90, 60, 100]]); // the same key again, its voice still ringing
		assert_eq!(starts(&m), 2);
		send(&mut *m, &[&[0x90, 61, 127]]); // a nearby key, louder, takes the held voice over
		assert_eq!((starts(&m), m.voices()[0].pitch), (3, 61.0));
		send(&mut *m, &[&[0x80, 61, 0], &[0x90, 72, 100]]); // released and pressed in one step
		assert_eq!((starts(&m), m.voices()[0].gate), (4, 1));
	}

	#[test]
	fn changing_mode_transfers_held_keys_and_releases_all_voices() {
		let mut m = pc(4);
		send(&mut *m, &[&[0x90, 60, 100], &[0x90, 62, 100], &[0x80, 60, 0]]);
		assert_eq!(voice_of(&*m, 62.0), Some(1));
		m.set_mono(true);
		send(&mut *m, &[&[0xa0, 62, 110]]);
		assert_eq!(voice_of(&*m, 62.0), Some(0));
		assert!(m.voices()[1..].iter().all(|v| v.gate == 0));
		m.set_mono(false);
		assert!(voice_of(&*m, 62.0).is_some());
		send(&mut *m, &[&[0x80, 62, 0]]);
		assert!(m.voices().iter().all(|v| v.gate == 0 && v.pressure == 0.0));

		send(&mut *m, &[&[0x90, 60, 100], &[0x90, 62, 100]]);
		m.set_mono(true);
		m.step();
		m.set_mono(false);
		assert!(voice_of(&*m, 60.0).is_some() && voice_of(&*m, 62.0).is_some());
	}

	#[test]
	fn mono_counts_a_new_note_from_silence_and_a_struck_takeover_never_a_glide() {
		let run = |family: MonoFamily| {
			let mut m = pc(4);
			m.set_mono(true);
			m.set_mono_style(MonoStyle::of(family));
			send(&mut *m, &[&[0x91, 48, 100]]);
			for _ in 0..20 {
				send(&mut *m, &[]);
			}
			// a fast legato move of two octaves: the new key pressed, the old let go
			send(&mut *m, &[&[0x92, 72, 100]]);
			send(&mut *m, &[&[0x81, 48, 0]]);
			for _ in 0..100 {
				send(&mut *m, &[]);
			}
			assert_eq!(m.voices()[0].pitch, 72.0);
			m.voices()[0].starts
		};
		assert_eq!(run(MonoFamily::Glide), 1, "a glide is one note");
		assert_eq!(run(MonoFamily::Finger), 1, "a finger's roll is one note");
		assert_eq!(run(MonoFamily::Struck), 2, "a struck key taking over is a new note");
	}

	#[test]
	fn the_strike_fades_by_its_time_constant_at_any_step() {
		// at every block of 48 kHz (32 frames: a third of 2 ms), three steps fade it as one 2 ms
		// step: x0.6
		let mut m = pc(10);
		m.set_step(step_seconds(48000, 0));
		send(&mut *m, &[&[0x90, 60, 100]]);
		let v = voice_of(&*m, 60.0).expect("a voice");
		let strike = m.voices()[v].pressure_rate;
		for _ in 0..3 {
			m.step();
		}
		close(m.voices()[v].pressure_rate, 0.6 * strike);
	}
}
