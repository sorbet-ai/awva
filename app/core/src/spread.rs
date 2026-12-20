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

#[cfg(test)]
mod tests {
	use super::*;
	use awva_host::Component;
	use awva_host::player::{Engine, Player};

	/// a burst of MIDI (a late wake-up after a dense controller: 10 notes, 880 pressures, their Note
	/// Offs) as the audio thread takes it, placed on the steps (spread.rs) and played by va
	/// through the Player, block by block: no sleeps, no threads. It comes in one buffer, and split over
	/// buffers as when it arrives while the audio thread is taking it (the first part spread past the
	/// next buffers' starts: the second part used to pile onto its last step, past the 256 a block the
	/// engine's tables take, and a Note Off there was dropped). No step gets more than PER_STEP, the
	/// order is kept, every Note Off is taken.
	#[test]
	fn a_burst_is_spread_over_the_steps() {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		let mut w: Vec<u32> = Vec::new();
		for n in 0..10u32 {
			w.push(0x2090_0000 | (1 + n) << 16 | (50 + n) << 8 | 100); // (Note On, channels 2..11)
		}
		for k in 0..88u32 {
			for n in 0..10u32 {
				w.push(0x20d0_0000 | (1 + n) << 16 | (40 + k % 60) << 8); // (pressure)
			}
		}
		for n in 0..10u32 {
			w.push(0x2080_0000 | (1 + n) << 16 | (50 + n) << 8 | 64); // (Note Off)
		}
		let total = w.len();
		let splits: [(&str, Vec<usize>); 4] = [
			("in one buffer", vec![total]),
			("in two buffers", vec![600, total - 600]),
			("700, then 70 a buffer", vec![700, 70, 70, total - 840]),
			("64 a buffer", vec![64; total.div_ceil(64)]),
		];
		let (step, period) = (96u64, 256usize); // (48 kHz: the 2 ms step; the null sink's buffer)
		for (what, parts) in splits {
			let mut p = Player::default();
			assert!(p.prepare(48000));
			let e = Engine::new(c, 48000).expect("48 kHz");
			let mut spread = StepSpread::default();
			spread.reset(e.frame());
			let _ = p.swap(Some(e));
			p.safety_mut().set_now_db(0.0);
			let mut frames: Vec<u64> = Vec::new();
			let (mut outl, mut outr) = (vec![0.0f32; period], vec![0.0f32; period]);
			let (mut at, mut ordered) = (0usize, true);
			for b in 0..48000 * 3 / period {
				let take = if b < parts.len() { parts[b].min(total - at) } else { 0 };
				for _ in 0..take {
					let f = spread.place(p.engine().expect("set").frame(), step);
					ordered = ordered && frames.last().is_none_or(|&x| f >= x);
					frames.push(f);
					p.event(f, &[w[at], 0, 0, 0]);
					at += 1;
				}
				p.render(&mut outl, &mut outr);
			}
			let mut most = 0;
			let mut i = 0;
			while i < frames.len() {
				// the most messages in one step's frames
				let mut j = i;
				while j < frames.len() && frames[j] < frames[i] + step {
					j += 1;
				}
				most = most.max(j - i);
				i = j;
			}
			let left = p.engine().expect("set").instance().active_voices();
			assert!(
				at == total && ordered && most <= PER_STEP as usize && left == 0,
				"burst of {total} messages {what}: at most {most} a step ({PER_STEP}), in order {ordered}, voices {left} after 3 s"
			);
		}
	}
}
