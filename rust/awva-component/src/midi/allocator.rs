// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The voice allocator (awva/voice_allocator.h): which note plays which voice of the engine. A note
//! is a number 0 .. NOTES-1 the host gives it; a voice is 0 .. VOICES-1.
//!
//! A note's level is the allocator's estimate of how loud it still is: set when it starts, raised
//! to its floor whenever the host has a new floor for it, decaying every tick() towards the host's
//! floor (pres + pressure_rate while held, -1 after).
//!
//! A new note gets (start): its own voice if it still has it, else a voice no note has had yet,
//! else the quietest released one, else the quietest held one if that is quieter than the new
//! note; else none (-1). Voices below `first` are not given.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use super::step_pow;

/// the level estimate's decay per tick of 2 ms: x 0.998 - 0.0005 (in double); set_step() scales it
pub const LEVEL_DECAY: f64 = 0.998;
pub const LEVEL_STEP: f64 = 0.0005;
pub const LEVEL_SECONDS: f64 = 0.002;

/// what the allocator asks its host
pub trait AllocatorHost {
	/// the note is on
	fn held(&self, note: usize) -> bool;
	/// its level now: pres + pressure_rate while held, -1 after the release
	fn floor(&self, note: usize) -> f32;
}

pub struct VoiceAllocator<const NOTES: usize, const VOICES: usize> {
	voice: [i16; NOTES],
	owner: [i16; VOICES],
	level: [f32; NOTES],
	voices: i32,
	decay: f64,
	step: f64,
}

impl<const NOTES: usize, const VOICES: usize> VoiceAllocator<NOTES, VOICES> {
	const _CHECK: () = assert!(NOTES <= 32767 && VOICES <= 32767, "note and voice numbers are i16");

	/// as constructed (in place): no note has a voice, no voice a note
	pub fn init(&mut self) {
		let () = Self::_CHECK;
		self.clear_assignments();
		self.level = [0.0; NOTES];
		self.voices = VOICES as i32;
		self.decay = LEVEL_DECAY;
		self.step = LEVEL_STEP;
	}

	/// Drop voice ownership without changing the voice count or control rate.
	pub(super) fn clear_assignments(&mut self) {
		self.voice = [-1; NOTES];
		self.owner = [-1; VOICES];
	}

	/// the step tick() is called at, in seconds (2 ms unless the host says another)
	pub fn set_step(&mut self, seconds: f64) {
		self.decay = step_pow::pow_of(LEVEL_DECAY, step_pow::LN_0_998, seconds / LEVEL_SECONDS);
		self.step = LEVEL_STEP * (1.0 - self.decay) / (1.0 - LEVEL_DECAY);
	}

	/// the voices in use, 1 .. VOICES
	pub fn set_voices(&mut self, n: i32) {
		self.voices = if n < 1 {
			1
		} else if n > VOICES as i32 {
			VOICES as i32
		} else {
			n
		};
	}
	pub fn voices(&self) -> i32 {
		self.voices
	}

	/// the note's voice while it has one, else -1
	pub fn voice(&self, note: usize) -> i32 {
		let v = self.voice[note] as i32;
		if v >= 0 && v < self.voices && self.owner[v as usize] as i32 == note as i32 { v } else { -1 }
	}
	/// the voice's note (the last one that had it: it may be released), -1: none yet
	pub fn owner(&self, v: usize) -> i32 {
		self.owner[v] as i32
	}

	pub fn level(&self, note: usize) -> f32 {
		self.level[note]
	}
	/// a new note: no old estimate
	pub fn set_level(&mut self, note: usize, level: f32) {
		self.level[note] = level;
	}
	pub fn raise_level(&mut self, note: usize, floor: f32) {
		if self.level[note] < floor {
			self.level[note] = floor;
		}
	}

	/// a voice for a new note (taken), or -1
	pub fn start<H: AllocatorHost>(&mut self, h: &H, note: usize, first: i32) -> i32 {
		let mut v: i32 = -1;
		let mine = self.voice[note] as i32;
		if mine >= first && self.owner[mine as usize] as i32 == note as i32 {
			v = mine;
		} else {
			let mut released: i32 = -1;
			let mut held: i32 = -1;
			let mut min_released = 0.0f32;
			let mut min_held = self.level[note];
			let mut n = first;
			while n < self.voices {
				let o = self.owner[n as usize] as i32;
				if o == -1 {
					v = n;
					break;
				}
				let o = o as usize;
				if !h.held(o) {
					if released < 0 || self.level[o] < min_released {
						min_released = self.level[o];
						released = n;
					}
				} else if self.level[o] < min_held {
					min_held = self.level[o];
					held = n;
				}
				n += 1;
			}
			if v < 0 {
				v = if released >= 0 { released } else { held };
			}
		}
		if v >= 0 {
			self.take(note, v as usize);
		}
		v
	}

	/// the note takes voice v (one note drives a voice; a note has one voice)
	pub fn take(&mut self, note: usize, v: usize) {
		let old = self.owner[v] as i32;
		if old >= 0 && old != note as i32 {
			self.voice[old as usize] = -1;
		}
		let mine = self.voice[note] as i32;
		if mine >= 0 && mine != v as i32 && self.owner[mine as usize] as i32 == note as i32 {
			self.owner[mine as usize] = -1;
		}
		self.owner[v] = note as i16;
		self.voice[note] = v as i16;
	}

	/// the note `from` goes on as `to`
	pub fn hand_over(&mut self, from: usize, to: usize) {
		let v = self.voice[from] as i32;
		if v >= 0 && self.owner[v as usize] as i32 == from as i32 {
			self.take(to, v as usize);
		}
	}

	/// the levels of the voices' notes decay one step towards their floors
	pub fn tick<H: AllocatorHost>(&mut self, h: &H) {
		for n in 0..self.voices as usize {
			let o = self.owner[n] as i32;
			if o >= 0 {
				let o = o as usize;
				self.level[o] = (self.level[o] as f64 * self.decay - self.step) as f32;
				if self.level[o] < h.floor(o) {
					self.level[o] = h.floor(o);
				}
			}
		}
	}
}
