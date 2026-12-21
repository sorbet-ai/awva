// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! MIDI with time, in integer frames: the one step rule of the component.
//! MIDI is taken in steps of the host's control rate: at h Hz step k is at frame ceil(k sr / h);
//! at 0 every engine block, step k at frame k BLOCK. Before a block that starts at frame f, every
//! step at or before f runs, each with the events whose frame is at or before the step's.
//!
//! Notes and the host's note ids: a Note On may carry the host's id for the note (-1: none). The
//! note is tracked by (channel, key) until it has ended: released and then either its tail has
//! passed or the engine is idle, or another note took its key. A note the sustain pedal holds is
//! released as the pedal comes up: its tail counts from then (any pedal above 0 holds). ended() hands out the ids of the
//! notes that ended, every Note On's id exactly once: NOTE_IDS tracked at once, the oldest ending
//! early past that; a Note On the queue can't take ends at once; reset() ends them all.
//!
//! A Note Off is never lost: with the queue full, a release takes the place of a queued event that
//! can go (make_room): an earlier value a later queued message sets again, else the newest Note On
//! (its note never sounds: its id ends at once), else a release that would do nothing (its key isn't
//! held and no Note On for it is queued, or a second release of one key), else the newest other
//! event. The last always exists while a release is needed: the queue holds QUEUE events, and the
//! releases that do something number at most the notes held, MIDI_NOTES < QUEUE.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use super::mapper::NoteMapper;
use super::mono::MonoStyle;
use crate::dsp::BLOCK;

/// notes held at once (AWVA_MIDI_NOTES)
pub const MIDI_NOTES: usize = 16;
/// voices the mapper gives notes to, at most (AWVA_MIDI_VOICES)
pub const MIDI_VOICES: usize = 16;

/// the frame of step k: at control_hz > 0 ceil(k sample_rate / control_hz), at 0 k BLOCK
pub const fn step_frame(k: u64, sample_rate: i32, control_hz: i32) -> u64 {
	if control_hz <= 0 {
		return k * BLOCK as u64;
	}
	let h = control_hz as u64;
	(k * sample_rate as u64).div_ceil(h)
}
/// a step's length in seconds (at control_hz > 0 the nominal 1 / control_hz)
pub fn step_seconds(sample_rate: i32, control_hz: i32) -> f64 {
	if control_hz > 0 { 1.0 / control_hz as f64 } else { BLOCK as f64 / sample_rate as f64 }
}

#[derive(Clone, Copy)]
struct Event {
	frame: u64,
	w: [u32; 2],
	bytes: [u8; 3],
	len: u8, // MIDI 1.0 bytes (0: UMP)
	note_id: i32,
}

#[derive(Clone, Copy)]
struct Note {
	id: i32,
	channel: u8,
	key: u8,
	released: bool,
	taken: bool,
	released_at: u64,
	age: u64, // (its Note On's order)
}

const NOTE_NONE: Note = Note { id: -1, channel: 0, key: 0, released: false, taken: false, released_at: 0, age: 0 };

/// TimedMidi with QUEUE events waiting (and a block's at most), NOTE_IDS notes with a host id
/// tracked at once, ENDED = 2 QUEUE + NOTE_IDS ids ended at once, STEP_QUEUE messages a step
pub struct TimedMidi<const QUEUE: usize, const NOTE_IDS: usize, const ENDED: usize, const STEP_QUEUE: usize> {
	midi: NoteMapper<MIDI_NOTES, MIDI_VOICES, STEP_QUEUE>,
	sr: i32,
	hz: i32,
	voices: i32,
	queue: [Event; QUEUE], // (only the first `queued` are read)
	queued: usize,
	steps: u64,
	now: u64,
	pedal: bool,   // the sustain pedal is down (above 0) after the last step
	pedal_up: u64, // the step it last came up at (0: never down)
	notes: [Note; NOTE_IDS],
	ages: u64,
	done: [i32; ENDED], // (a ring: done_n from done_head)
	done_head: usize,
	done_n: usize,
}

impl<const QUEUE: usize, const NOTE_IDS: usize, const ENDED: usize, const STEP_QUEUE: usize> TimedMidi<QUEUE, NOTE_IDS, ENDED, STEP_QUEUE> {
	/// events a block, for the guarantee
	pub const MAX_EVENTS: i32 = QUEUE as i32;
	/// notes with a host id, tracked until they end
	pub const NOTE_IDS_TRACKED: i32 = NOTE_IDS as i32;
	/// notes held at once (the mapper's)
	pub const MAX_NOTES: i32 = MIDI_NOTES as i32;
	const _CHECK: () = assert!(ENDED == QUEUE + QUEUE + NOTE_IDS && QUEUE >= 1 && NOTE_IDS >= 1, "ENDED is QUEUE + MAX_EVENTS + NOTE_IDS");

	/// as constructed (in place: the struct is tens of KB and lives in its host's memory)
	pub fn init(&mut self, sample_rate: i32, control_hz: i32, voices: i32) {
		let () = Self::_CHECK;
		self.midi.init(voices);
		self.sr = sample_rate;
		self.hz = if control_hz < 0 { 0 } else { control_hz };
		self.voices = voices;
		self.midi.set_step(step_seconds(self.sr, self.hz));
		self.queued = 0;
		self.steps = 0;
		self.now = 0;
		self.pedal = false;
		self.pedal_up = 0;
		for t in self.notes.iter_mut() {
			*t = NOTE_NONE;
		}
		self.ages = 0;
		self.done_head = 0;
		self.done_n = 0;
	}

	/// Back to the start, as a fresh TimedMidi, mono and its style kept. Every tracked note's id,
	/// and the id of every queued Note On that will now never sound, ends here and comes back from
	/// the next ended(), after the ids that had ended before and were not handed out yet.
	pub fn reset(&mut self) {
		for i in 0..NOTE_IDS {
			let id = self.notes[i].id;
			if id >= 0 {
				self.end_now(id);
			}
		}
		for i in 0..self.queued {
			let e = self.queue[i];
			if e.note_id >= 0 && starts_note(&e) {
				self.end_now(e.note_id);
			}
		}
		let mono = self.midi.mono();
		let style: MonoStyle = self.midi.mono_style();
		self.midi.init(self.voices);
		self.midi.set_step(step_seconds(self.sr, self.hz));
		self.midi.set_mono(mono);
		self.midi.set_mono_style(style);
		self.queued = 0;
		self.steps = 0;
		self.now = 0;
		self.pedal = false;
		self.pedal_up = 0;
		for t in self.notes.iter_mut() {
			*t = NOTE_NONE;
		}
		self.ages = 0;
	}

	/// a UMP packet at a frame (frames don't go back; 1 or 2 words of a type 2 / 4 packet)
	pub fn ump(&mut self, frame: u64, words: &[u32], note_id: i32) -> bool {
		let t = words[0] >> 28;
		if t != 2 && t != 4 {
			return true; // (nothing to play)
		}
		let w1 = if t == 4 { words.get(1).copied().unwrap_or(0) } else { 0 };
		self.push(Event { frame, w: [words[0], w1], bytes: [0; 3], len: 0, note_id })
	}
	/// MIDI 1.0 bytes (one message) at a frame
	pub fn midi1(&mut self, frame: u64, m: &[u8], note_id: i32) -> bool {
		let len = m.len();
		if !(1..=3).contains(&len) {
			return true;
		}
		let mut e = Event { frame, w: [0; 2], bytes: [0; 3], len: len as u8, note_id };
		e.bytes[..len].copy_from_slice(m);
		self.push(e)
	}

	/// the steps due by a block that starts at frame f. A step takes at most STEP_QUEUE events:
	/// the rest wait, in order, for the next step, never dropped.
	pub fn advance(&mut self, f: u64) {
		let mut taken = 0;
		while step_frame(self.steps, self.sr, self.hz) <= f {
			let fs = step_frame(self.steps, self.sr, self.hz);
			while taken < self.queued && self.queue[taken].frame <= fs && !self.midi.full() {
				let e = self.queue[taken];
				self.feed(&e);
				taken += 1;
			}
			self.midi.step();
			let pedal = self.midi.globals().sustain > 0.0;
			if self.pedal && !pedal {
				self.pedal_up = fs; // (the notes it held are released now)
			}
			self.pedal = pedal;
			self.steps += 1;
		}
		if taken > 0 {
			self.queue.copy_within(taken..self.queued, 0);
			self.queued -= taken;
		}
		self.now = f;
	}

	/// the ids of notes that have ended (at most ids.len()); tail_frames: the engine's tail, idle:
	/// the engine has no voice sounding. A released note's tail counts from its release, or from
	/// the pedal's coming up if that is later; while the pedal is down it hasn't begun.
	pub fn ended(&mut self, ids: &mut [i32], tail_frames: u64, idle: bool) -> i32 {
		let max = ids.len();
		let mut n = 0;
		while n < max && self.done_n > 0 {
			// the ones ended at once, first
			ids[n] = self.done[self.done_head];
			n += 1;
			self.done_head = (self.done_head + 1) % ENDED;
			self.done_n -= 1;
		}
		for t in self.notes.iter_mut() {
			if n >= max {
				break;
			}
			if t.id < 0 || !t.released {
				continue;
			}
			let tail_from = t.released_at.max(self.pedal_up);
			if idle || t.taken || (!self.pedal && self.now >= tail_from + tail_frames) {
				ids[n] = t.id;
				n += 1;
				t.id = -1;
			}
		}
		n as i32
	}

	pub fn midi(&self) -> &NoteMapper<MIDI_NOTES, MIDI_VOICES, STEP_QUEUE> {
		&self.midi
	}
	pub fn midi_mut(&mut self) -> &mut NoteMapper<MIDI_NOTES, MIDI_VOICES, STEP_QUEUE> {
		&mut self.midi
	}

	fn push(&mut self, e: Event) -> bool {
		if self.queued == QUEUE && !(ends_note(&e) && self.make_room()) {
			if e.note_id >= 0 && starts_note(&e) {
				self.end_now(e.note_id); // (it will never sound)
			}
			return false;
		}
		self.queue[self.queued] = e;
		self.queued += 1;
		true
	}

	/// a full queue gives up one event for a release (the module's doc: the order); false: none
	/// can go (never while QUEUE > MIDI_NOTES)
	fn make_room(&mut self) -> bool {
		let q = &self.queue[..self.queued];
		// an earlier value that a later queued message of its kind sets again
		let superseded = (0..q.len()).find(|&i| value_kind(&q[i]).is_some_and(|k| q[i + 1..].iter().any(|l| value_kind(l) == Some(k))));
		let newest_on = || (0..q.len()).rev().find(|&i| starts_note(&q[i]));
		// a release that does nothing: its key neither held nor started earlier in the queue, or
		// released already since its last start there
		let idle_release = || {
			(0..q.len()).rev().find(|&i| {
				let Some(k) = note_of(&q[i]).filter(|_| ends_note(&q[i])) else { return false };
				match q[..i].iter().rev().find(|e| note_of(e) == Some(k)) {
					Some(prev) => ends_note(prev),
					None => !self.midi.holds(k.0, k.1),
				}
			})
		};
		let newest_other = || (0..q.len()).rev().find(|&i| !starts_note(&q[i]) && !ends_note(&q[i]));
		let Some(i) = superseded.or_else(newest_on).or_else(idle_release).or_else(newest_other) else { return false };
		let gone = self.queue[i];
		if gone.note_id >= 0 && starts_note(&gone) {
			self.end_now(gone.note_id);
		}
		self.queue.copy_within(i + 1..self.queued, i);
		self.queued -= 1;
		true
	}

	/// an id to hand out at the next ended()
	fn end_now(&mut self, id: i32) {
		if self.done_n == ENDED {
			return; // (the host doesn't drain the list)
		}
		self.done[(self.done_head + self.done_n) % ENDED] = id;
		self.done_n += 1;
	}

	fn feed(&mut self, e: &Event) {
		let status: u8;
		let d1: u8;
		let on: bool;
		let off: bool;
		if e.len > 0 {
			status = e.bytes[0];
			d1 = if e.len > 1 { e.bytes[1] } else { 0 };
			let d2 = if e.len > 2 { e.bytes[2] } else { 0 };
			let _ = self.midi.message(&e.bytes[..e.len as usize]);
			on = (status & 0xf0) == 0x90 && d2 > 0;
			off = (status & 0xf0) == 0x80 || ((status & 0xf0) == 0x90 && d2 == 0);
		} else if (e.w[0] >> 28) == 2 {
			status = (e.w[0] >> 16) as u8;
			d1 = ((e.w[0] >> 8) & 0x7f) as u8;
			let d2 = (e.w[0] & 0x7f) as u8;
			let m = [status, d1, d2];
			let len = if (status & 0xf0) == 0xc0 || (status & 0xf0) == 0xd0 { 2 } else { 3 };
			let _ = self.midi.message(&m[..len]);
			on = (status & 0xf0) == 0x90 && d2 > 0;
			off = (status & 0xf0) == 0x80 || ((status & 0xf0) == 0x90 && d2 == 0);
		} else {
			status = (e.w[0] >> 16) as u8;
			d1 = ((e.w[0] >> 8) & 0x7f) as u8;
			let _ = self.midi.ump(e.w[0], e.w[1]);
			on = (status & 0xf0) == 0x90;
			off = (status & 0xf0) == 0x80;
		}
		let ch = status & 0x0f;
		if on || off {
			for t in self.notes.iter_mut() {
				if t.id >= 0 && t.channel == ch && t.key == d1 {
					if on {
						// (its key is a new note's now)
						t.taken = true;
						t.released = true;
					} else if !t.released {
						t.released = true;
						t.released_at = e.frame;
					}
				}
			}
		}
		if on && e.note_id >= 0 {
			let mut slot = NOTE_IDS;
			for (i, t) in self.notes.iter().enumerate() {
				if t.id < 0 {
					slot = i;
					break;
				}
			}
			if slot == NOTE_IDS {
				// all taken: the oldest released note ends now, else the oldest held one
				let mut best: Option<usize> = None;
				for (i, t) in self.notes.iter().enumerate() {
					let better = match best {
						None => true,
						Some(b) => {
							let s = &self.notes[b];
							(t.released && !s.released) || (t.released == s.released && t.age < s.age)
						}
					};
					if better {
						best = Some(i);
					}
				}
				slot = best.unwrap_or(0);
				let id = self.notes[slot].id;
				self.end_now(id);
			}
			self.notes[slot] = Note { id: e.note_id, channel: ch, key: d1, released: false, taken: false, released_at: 0, age: self.ages };
			self.ages += 1;
		}
	}
}

/// the status byte and the first data byte (MIDI 1.0 bytes or a UMP packet's)
fn status_and_data(e: &Event) -> (u8, u8, u8) {
	if e.len > 0 {
		return (e.bytes[0], if e.len > 1 { e.bytes[1] } else { 0 }, if e.len > 2 { e.bytes[2] } else { 0 });
	}
	((e.w[0] >> 16) as u8, ((e.w[0] >> 8) & 0x7f) as u8, (e.w[0] & 0x7f) as u8)
}

/// a Note Off (MIDI 1.0's Note On of velocity 0 included)
fn ends_note(e: &Event) -> bool {
	let (status, _, d2) = status_and_data(e);
	let midi2 = e.len == 0 && (e.w[0] >> 28) == 4;
	status & 0xf0 == 0x80 || (!midi2 && status & 0xf0 == 0x90 && d2 == 0)
}

/// a Note On's or Off's (channel, key)
fn note_of(e: &Event) -> Option<(u8, u8)> {
	let (status, d1, _) = status_and_data(e);
	matches!(status & 0xf0, 0x80 | 0x90).then_some((status & 0x0f, d1))
}

/// what kind of value an event sets, for a later one of the same kind to supersede: a controller
/// (but not the RPN/NRPN selects and data entry, whose meaning is their order), channel or poly
/// pressure, a bend, a per-note controller or bend; None for everything else
fn value_kind(e: &Event) -> Option<u32> {
	let (status, d1, _) = status_and_data(e);
	let midi2 = e.len == 0 && (e.w[0] >> 28) == 4;
	let at = (status as u32) << 8;
	match status & 0xf0 {
		0xa0 => Some(at | d1 as u32),                                     // poly pressure: its key
		0xb0 if !matches!(d1, 6 | 38 | 96..=101) => Some(at | d1 as u32), // a controller
		0xd0 | 0xe0 => Some(at),                                          // channel pressure, bend
		0x00 | 0x10 | 0x60 if midi2 => Some(e.w[0] & 0x00ff_ffff | (status as u32 & 0xf0) << 24), // per note: its key, its index
		_ => None,
	}
}

/// a sounding Note On (MIDI 1.0 bytes, MIDI 1.0 in UMP, MIDI 2.0)
fn starts_note(e: &Event) -> bool {
	if e.len > 0 {
		return (e.bytes[0] & 0xf0) == 0x90 && e.len > 2 && e.bytes[2] > 0;
	}
	if (e.w[0] >> 28) == 2 {
		return ((e.w[0] >> 20) & 0xf) == 0x9 && (e.w[0] & 0x7f) > 0;
	}
	((e.w[0] >> 20) & 0xf) == 0x9
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use crate::midi::ump::midi1;
	use crate::shim::FullMidi;
	use std::boxed::Box;
	use std::vec::Vec;

	type T = TimedMidi<16, 4, 36, 512>;
	fn timed(sr: i32, hz: i32) -> Box<T> {
		// SAFETY: every field is valid as zeros; init() writes them
		let mut t: Box<T> = unsafe { Box::new_zeroed().assume_init() };
		t.init(sr, hz, 10);
		t
	}

	#[test]
	fn the_step_grid() {
		assert_eq!(step_frame(1, 48000, 500), 96);
		assert_eq!(step_frame(1, 44100, 500), 89); // ceil(88.2)
		assert_eq!(step_frame(5, 44100, 500), 441);
		assert_eq!(step_frame(3, 48000, 0), 96);
		let v: Vec<u64> = (0..6).map(|k| step_frame(k, 44100, 500)).collect();
		assert_eq!(v, [0, 89, 177, 265, 353, 441]);
		// at 500 Hz step k is the first frame at or after k x 2 ms, frame for frame; at 0 every
		// block; a step's length is the factors' (their time constants' own step)
		for sr in [44100u64, 48000] {
			for k in 0..200_000u64 {
				let f = step_frame(k, sr as i32, 500);
				assert!(f * 500 >= k * sr && (f == 0 || (f - 1) * 500 < k * sr), "{sr} Hz, step {k}: frame {f}");
				assert_eq!(step_frame(k, sr as i32, 0), k * BLOCK as u64);
			}
			let sr = sr as i32;
			assert_eq!(step_seconds(sr, 500), 0.002);
			assert_eq!(step_seconds(sr, 0), BLOCK as f64 / sr as f64);
		}
	}

	#[test]
	fn a_note_on_at_its_step() {
		let mut t = timed(48000, 500);
		assert!(t.ump(100, &midi1(0x90, 60, 0x40), 7));
		t.advance(96); // step 1 at 96: before the event
		assert_eq!(t.midi().voices()[0].gate, 0);
		t.advance(192); // step 2 at 192
		assert_eq!(t.midi().voices()[0].gate, 1);
		assert_eq!(t.midi().voices()[0].pitch, 60.0);
	}

	#[test]
	fn a_block_of_more_events_than_a_steps_queue_loses_none() {
		// a PC component's tables (a block brings more than a step takes); a controller's burst
		// between a Note On and its Note Off: the Note Off is not dropped
		const STEP: usize = 512; // (FullMidi's step queue)
		const _: () = assert!(FullMidi::MAX_EVENTS as usize >= STEP + 2);
		// SAFETY: every field is valid as zeros; init() writes them
		let mut t: Box<FullMidi> = unsafe { Box::new_zeroed().assume_init() };
		t.init(48000, 0, 10);
		assert!(t.midi1(0, &[0x90, 60, 100], 1));
		for _ in 0..STEP {
			assert!(t.midi1(0, &[0xb0, 7, 100], -1));
		}
		assert!(t.midi1(0, &[0x80, 60, 0], -1));
		for k in 0..=4 {
			t.advance(k * BLOCK as u64);
		}
		assert!(t.midi().voices().iter().all(|c| c.gate == 0));
		assert_eq!(t.midi().notes_held(), 0);
		let mut ids = [0i32; 4];
		assert_eq!(t.ended(&mut ids, 0, false), 1); // (released: its id ends)
	}

	#[test]
	fn ended_ids_come_back_once() {
		let mut t = timed(48000, 0);
		let mut ids = [0i32; 64];
		for k in 0..8u8 {
			t.ump(k as u64 * 32, &midi1(0x90, 60 + k, 0x40), k as i32); // 8 notes, 4 ids tracked
		}
		t.advance(512);
		// four ended early (the oldest held ones), in order
		let n = t.ended(&mut ids, 48000, false);
		assert_eq!(&ids[..n as usize], &[0, 1, 2, 3]);
		for k in 0..8u8 {
			t.ump(600, &midi1(0x80, 60 + k, 0), -1);
		}
		t.advance(640);
		assert_eq!(t.ended(&mut ids, 48000, false), 0); // (their tail hasn't passed)
		let n = t.ended(&mut ids, 48000, true);
		let mut got: Vec<i32> = ids[..n as usize].to_vec();
		got.sort();
		assert_eq!(got, [4, 5, 6, 7]);
		assert_eq!(t.ended(&mut ids, 0, true), 0);
	}

	#[test]
	fn a_note_the_pedal_holds_ends_its_tail_after_the_pedal_comes_up() {
		// (a released note's id ended one tail after its Note Off while the pedal still held it)
		let mut t = timed(48000, 0);
		let mut ids = [0i32; 8];
		let tail = 48000u64; // 1 s
		t.ump(0, &midi1(0xb0, 64, 127), -1); // the pedal down
		t.ump(0, &midi1(0x90, 60, 100), 5);
		t.ump(3200, &midi1(0x80, 60, 0), -1);
		t.advance(4 * tail); // released 4 tails ago, held by the pedal: not ended
		assert_eq!(t.ended(&mut ids, tail, false), 0);
		t.ump(4 * tail + 10, &midi1(0xb0, 64, 0), -1); // the pedal up
		t.advance(4 * tail + 64);
		assert_eq!(t.ended(&mut ids, tail, false), 0); // (its tail starts now)
		t.advance(5 * tail);
		assert_eq!(t.ended(&mut ids, tail, false), 0);
		t.advance(5 * tail + 64);
		assert_eq!((t.ended(&mut ids, tail, false), ids[0]), (1, 5));
		// a half pedal holds too; the engine gone idle ends it at once
		t.ump(5 * tail + 96, &midi1(0xb0, 64, 20), -1);
		t.ump(5 * tail + 96, &midi1(0x90, 62, 100), 6);
		t.ump(5 * tail + 128, &midi1(0x80, 62, 0), -1);
		t.advance(9 * tail);
		assert_eq!(t.ended(&mut ids, tail, false), 0);
		assert_eq!((t.ended(&mut ids, tail, true), ids[0]), (1, 6));
	}

	#[test]
	fn a_note_off_into_a_full_queue_still_ends_its_note() {
		// (a flood past the queue dropped the Note Off: the note hung)
		const Q: usize = 16; // (T's queue)
		for flood in ["controllers", "same_controller", "note_ons", "spurious_offs"] {
			let mut t = timed(48000, 0);
			assert!(t.ump(0, &midi1(0x90, 60, 0x40), 1));
			t.advance(0);
			for k in 0..Q as u8 {
				let m = match flood {
					"controllers" => midi1(0xb0, 20 + k, k),
					"same_controller" => midi1(0xb0, 1, k),
					"note_ons" => midi1(0x91, 40 + k, 0x40),
					_ => midi1(0x80, 70 + k, 0), // (keys never pressed)
				};
				assert!(t.ump(10, &m, if flood == "note_ons" { 100 + k as i32 } else { -1 }));
			}
			assert!(t.ump(11, &midi1(0x80, 60, 0), -1), "{flood}: the Note Off is taken");
			assert!(!t.ump(12, &midi1(0xb0, 2, 0), -1), "{flood}: a controller isn't");
			for f in 1..20 {
				t.advance(f * BLOCK as u64);
			}
			assert!(t.midi().voices().iter().all(|c| c.gate == 0 || c.pitch != 60.0), "{flood}: 60 still held");
			let mut ids = [0i32; 64];
			let n = t.ended(&mut ids, 0, false) as usize;
			assert!(ids[..n].contains(&1), "{flood}: its id ends");
			if flood == "note_ons" {
				assert!(ids[..n].contains(&(100 + Q as i32 - 1)), "the Note On that gave its place ends at once");
			}
		}
	}

	#[test]
	fn a_full_queue_ends_the_note_at_once() {
		let mut t = timed(48000, 0);
		let mut ids = [0i32; 64];
		for _ in 0..16 {
			assert!(t.ump(0, &midi1(0xb0, 1, 0), -1));
		}
		assert!(!t.ump(0, &midi1(0x90, 60, 0x40), 42));
		assert_eq!(t.ended(&mut ids, 0, false), 1);
		assert_eq!(ids[0], 42);
		// reset ends the tracked ones
		t.advance(0);
		t.ump(10, &midi1(0x90, 60, 0x40), 43);
		t.advance(32);
		t.reset();
		assert_eq!(t.ended(&mut ids, 0, false), 1);
		assert_eq!(ids[0], 43);
	}
}
