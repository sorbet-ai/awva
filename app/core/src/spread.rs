// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// MIDI on the engine's steps: the frame each message is played at, so that no step (the engine's
// 2 ms) gets more than PER_STEP messages, whatever the buffers the messages came in. The engine's
// tables take a few hundred a block (the board's sizes: 256); a burst beyond goes on over the next
// steps, in order.
//
// The audio thread places every message it takes, in time order, at the frame it is due (the
// buffer's first): a step that is full sends it to the next. The count is kept across buffers: a
// burst taken in two buffers (the MIDI came while the audio thread was taking it) goes on where the
// first part ended, instead of piling the second part onto the first part's last step.

/// MIDI messages placed in one engine step at most
pub const PER_STEP: i32 = 64;

#[derive(Clone, Copy, Default)]
pub struct StepSpread {
	/// the step being filled (its first frame), the last frame placed
	slot: u64,
	last: u64,
	/// messages in that step
	n: i32,
}

impl StepSpread {
	/// a new instance at its frame: nothing placed yet
	pub fn reset(&mut self, frame: u64) {
		self.slot = frame;
		self.last = frame;
		self.n = 0;
	}
	/// the frame of the next message, due at frame `at` (messages in time order), on steps of `step` frames
	pub fn place(&mut self, at: u64, step: u64) -> u64 {
		let mut f = at.max(self.last);
		if f >= self.slot + step {
			// a step of its own
			self.slot = f;
			self.n = 0;
		} else if self.n == PER_STEP {
			// this step is full: the next one
			self.slot += step;
			f = f.max(self.slot);
			self.n = 0;
		}
		self.n += 1;
		self.last = f;
		f
	}
}
