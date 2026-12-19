// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A bore can't change at once (dsp/include/awva/note_glide.h). A host may step a held note's
//! pitch in one block (a bend that jumps, a controls file); a bore engine that followed would change
//! its whole bore at once, and a beating reed or lip slaps shut once (an isolated, click-like
//! pulse). NoteGlide gives such an engine the note it plays: a step of the held note of STEP
//! semitones or more in one block is followed linearly over a few blocks, the way tone holes and
//! valves move; smaller changes (bends, vibrato) and the first block of every note pass straight
//! through. (Mono's slurs move the pitch slower than STEP a block on these engines' families: this
//! guard doesn't act on them.)

/// The note a bore engine plays (plain data: zeroed is a value)
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoteGlide {
	/// the note played
	pub note: f32,
	/// the host's note
	pub goal: f32,
	/// blocks to the goal
	pub left: i32,
	/// held in the last block
	pub held: bool,
}

impl NoteGlide {
	/// semitones in one block: a step, not a bend
	pub const STEP: f32 = 0.5;

	/// the note to play this block: target the host's note, held_now the note held this block
	/// (pressure > 0), blocks the transition's length (at least 1)
	#[inline]
	pub fn next(&mut self, target: f32, held_now: bool, blocks: i32) -> f32 {
		let slur = self.held && held_now;
		self.held = held_now;
		if !slur {
			self.note = target;
			self.goal = target;
			self.left = 0;
			return self.note;
		}
		let d = target - self.goal;
		if d >= Self::STEP || d <= -Self::STEP {
			self.left = if blocks < 1 { 1 } else { blocks };
		}
		self.goal = target;
		if self.left > 0 {
			self.note += (self.goal - self.note) / self.left as f32;
			self.left -= 1;
			if self.left == 0 {
				self.note = self.goal;
			}
		} else {
			self.note = self.goal;
		}
		self.note
	}

	/// the blocks of a transition of seconds at a sample rate (blocks of `block` samples)
	#[inline]
	pub fn blocks_for(seconds: f32, sample_rate: f32, block: i32) -> i32 {
		let n = (seconds * sample_rate / block as f32 + 0.5) as i32;
		if n < 1 { 1 } else { n }
	}
}
