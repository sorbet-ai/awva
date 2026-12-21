// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An instance's time, as every awva host plays it: UMP events queued at absolute frames (counted
//! from the instance's start), a 32-frame block rendered when its first frame is due with every
//! event of its frames, and the blocks played out at any host buffer size. An event that comes after
//! its block was rendered (a host buffer ending inside a block) goes to the next block at its
//! negative frame (a late event, nsc.h), so the component takes it at its own 2 ms step: any buffer
//! size gives the same samples, at any rate. Subnormal samples go out as zero.
use awva_component::abi::{NSC_BLOCK, NscEvent};

/// the events a queue holds (more ahead of the audio are refused)
const QUEUE: usize = 4096;

#[derive(Clone, Copy)]
struct Ev {
	frame: u64,
	w: [u32; 4],
	note_id: i32,
}

/// The blocks of one instance: the events waiting for theirs, and the block playing
pub struct Blocks {
	blocks: u64,
	pos: usize, // the next frame of buf to play (NSC_BLOCK: render one)
	buf: [[f32; NSC_BLOCK]; 2],
	queue: Box<[Ev]>, // a ring, in time order
	head: usize,
	count: usize,
	block_ev: Box<[NscEvent]>,
}

impl Blocks {
	/// the blocks of an instance whose component takes at most max_events events a block (its
	/// descriptor's: nsc.h's ended() guarantee holds within it; more wait for the next block)
	pub fn new(max_events: i32) -> Blocks {
		Blocks {
			blocks: 0,
			pos: NSC_BLOCK,
			buf: [[0.0; NSC_BLOCK]; 2],
			queue: vec![Ev { frame: 0, w: [0; 4], note_id: -1 }; QUEUE].into_boxed_slice(),
			head: 0,
			count: 0,
			block_ev: vec![NscEvent { frame: 0, note_id: -1, words: [0; 4] }; (max_events.max(1) as usize).min(QUEUE)].into_boxed_slice(),
		}
	}
}

/// the queue is full: the event wasn't queued
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// silence, for a host deciding an instance has nothing more to play: an idle engine's output may
/// stay at a floor its filters decay to (about 1e-36, above the subnormals), 600 dB under full scale
pub const QUIET: f32 = 1e-30;

/// a subnormal sample as zero, its sign kept: hosts and validators reject subnormals, and they are
/// below anything audible (the engine's own arithmetic is left as it is: nsc.h)
pub fn flush(x: f32) -> f32 {
	if x != 0.0 && x.abs() < f32::MIN_POSITIVE { 0.0f32.copysign(x) } else { x }
}

impl Blocks {
	/// from the instance's start again (frame 0), nothing queued: the next frame starts a block
	pub fn clear(&mut self) {
		self.blocks = 0;
		self.pos = NSC_BLOCK;
		self.head = 0;
		self.count = 0;
	}
	/// nothing queued, and the rest of the block playing silent: nothing the instance played before
	/// sounds after (a panic, an init at another rate); its clock goes on
	pub fn stop(&mut self) {
		self.count = 0;
		self.buf = [[0.0; NSC_BLOCK]; 2];
	}
	/// nothing to play until a new event: none queued, and the rest of the block playing is silence
	/// (under QUIET: a host may then stop calling, CLAP's sleep)
	pub fn idle(&self) -> bool {
		self.count == 0 && self.buf.iter().all(|c| c[self.pos..].iter().all(|&x| x.abs() < QUIET))
	}
	/// the events the queue can take before it is full
	pub fn room(&self) -> usize {
		QUEUE - self.count
	}
	/// the absolute frame of the next sample out
	pub fn frame(&self) -> u64 {
		self.blocks * NSC_BLOCK as u64 - (NSC_BLOCK - self.pos) as u64
	}
	/// an event at an absolute frame (events in time order), with its note id (nsc_event.note_id;
	/// -1 none); Err when 4096 wait ahead of the audio (nothing queued: the host plays the audio up
	/// to the event, which takes its blocks' events, or drops it)
	pub fn push(&mut self, frame: u64, w: [u32; 4], note_id: i32) -> Result<(), Full> {
		if self.count == QUEUE {
			return Err(Full);
		}
		self.queue[(self.head + self.count) % QUEUE] = Ev { frame, w, note_id };
		self.count += 1;
		Ok(())
	}
	/// the next l.len() frames into l and r (the same length). A block is rendered by
	/// `render(i, block, events, out)` when its first frame is due, at frame i of l: block and events
	/// as next_block() gives them, out its two channels.
	pub fn play(&mut self, l: &mut [f32], r: &mut [f32], mut render: impl FnMut(usize, u64, &[NscEvent], &mut [[f32; NSC_BLOCK]; 2])) {
		for (i, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
			if self.pos == NSC_BLOCK {
				let (block, n) = self.take_block();
				render(i, block, &self.block_ev[..n], &mut self.buf);
				self.pos = 0;
			}
			*l = flush(self.buf[0][self.pos]);
			*r = flush(self.buf[1][self.pos]);
			self.pos += 1;
		}
	}
	/// the next block, for a host that renders whole blocks itself (an offline render: its samples
	/// as the component gives them, nothing flushed): its index since the start, and its events
	/// (frames -31 .. 31: before 0 a late one). Not with play(): a block is either's.
	pub fn next_block(&mut self) -> (u64, &[NscEvent]) {
		let (block, n) = self.take_block();
		(block, &self.block_ev[..n])
	}
	/// the next block's index and its events, into block_ev (how many)
	fn take_block(&mut self) -> (u64, usize) {
		let n = self.take_block_events();
		self.blocks += 1;
		(self.blocks - 1, n)
	}
	/// the queued events before the next block's end, into block_ev: how many
	fn take_block_events(&mut self) -> usize {
		let b0 = self.blocks * NSC_BLOCK as u64;
		let mut n = 0;
		while self.count > 0 && n < self.block_ev.len() {
			let e = self.queue[self.head];
			if e.frame >= b0 + NSC_BLOCK as u64 {
				break;
			}
			// (an event that came after its block was rendered: before this block, a late event)
			self.block_ev[n] = NscEvent { frame: (e.frame as i64 - b0 as i64) as i32, note_id: e.note_id, words: e.w };
			n += 1;
			self.head = (self.head + 1) % QUEUE;
			self.count -= 1;
		}
		n
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// a block's events, as the render call is given them: (block, frame in it)
	fn blocks_seen(buffers: &[usize], events: &[u64]) -> Vec<(u64, i32)> {
		let mut b = Blocks::new(1024);
		let mut seen = Vec::new();
		let (mut at, mut k) = (0u64, 0);
		for &n in buffers {
			// (the events of this buffer, queued before it plays, as a host gives them)
			while k < events.len() && events[k] < at + n as u64 {
				b.push(events[k], [0x2090_4000, 0, 0, 0], -1).expect("room");
				k += 1;
			}
			let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
			b.play(&mut l, &mut r, |_, block, ev, _| seen.extend(ev.iter().map(|e| (block, e.frame))));
			at += n as u64;
			assert_eq!(b.frame(), at);
		}
		seen
	}

	#[test]
	fn an_event_plays_in_its_block_or_late_in_the_next() {
		// one buffer: every event in its own block
		assert_eq!(blocks_seen(&[128], &[0, 31, 32, 70]), [(0, 0), (0, 31), (1, 0), (2, 6)]);
		// buffers of 40 frames: block 1 (frames 32 .. 63) is rendered at frame 32, in the first buffer,
		// before the events of frames 40 .. 63 come: they go to block 2, late
		assert_eq!(blocks_seen(&[40, 40, 48], &[0, 31, 35, 45, 70]), [(0, 0), (0, 31), (1, 3), (2, -19), (2, 6)]);
	}

	#[test]
	fn idle_is_nothing_queued_and_the_rest_of_the_block_silent() {
		let mut b = Blocks::new(1024);
		assert!(b.idle());
		b.push(40, [0x2090_4000, 0, 0, 0], -1).expect("room");
		assert!(!b.idle(), "an event waits for its block");
		let (mut l, mut r) = ([0.0; 40], [0.0; 40]);
		b.play(&mut l, &mut r, |_, block, _, out| out[1][31] = block as f32); // (block 1: its last frame sounds)
		assert!(!b.idle(), "the rest of block 1 isn't silence");
		let (mut l, mut r) = ([0.0; 24], [0.0; 24]);
		b.play(&mut l, &mut r, |_, _, _, _| unreachable!("no block starts in frames 40 .. 63"));
		assert_eq!(r[23], 1.0);
		assert!(b.idle(), "block 1 played out");
	}

	#[test]
	fn a_full_queue_refuses_an_event_until_its_blocks_take_theirs() {
		let mut b = Blocks::new(1024);
		for _ in 0..QUEUE {
			b.push(0, [0x2090_4000, 0, 0, 0], -1).expect("room");
		}
		assert_eq!(b.push(40, [0x2080_4000, 0, 0, 0], -1), Err(Full));
		let (mut l, mut r) = ([0.0; 1], [0.0; 1]);
		b.play(&mut l, &mut r, |_, _, ev, _| assert_eq!(ev.len(), 1024, "the component's max_events"));
		assert_eq!(b.push(40, [0x2080_4000, 0, 0, 0], -1), Ok(()), "block 0 took its 1024");
	}

	#[test]
	fn a_block_takes_at_most_the_components_max_events() {
		// (a package's component takes 256 a block: nsc.h's ended() guarantee holds within it)
		let mut b = Blocks::new(256);
		for _ in 0..600 {
			b.push(0, [0x2090_4000, 0, 0, 0], -1).expect("room");
		}
		let mut seen = Vec::new();
		let (mut l, mut r) = ([0.0; 96], [0.0; 96]);
		b.play(&mut l, &mut r, |_, _, ev, _| seen.push(ev.len()));
		assert_eq!(seen, [256, 256, 88]);
	}

	#[test]
	fn next_block_is_plays_block_grid() {
		let mut b = Blocks::new(1024);
		for f in [0, 31, 32, 70] {
			b.push(f, [0x2090_4000, 0, 0, 0], -1).expect("room");
		}
		let seen: Vec<(u64, Vec<i32>)> = (0..3)
			.map(|_| {
				let (block, ev) = b.next_block();
				(block, ev.iter().map(|e| e.frame).collect())
			})
			.collect();
		assert_eq!(seen, [(0, vec![0, 31]), (1, vec![0]), (2, vec![6])]);
		assert_eq!(b.frame(), 96);
	}

	#[test]
	fn subnormals_go_out_as_zero() {
		assert_eq!(flush(1e-40).to_bits(), 0.0f32.to_bits());
		assert_eq!(flush(-1e-40).to_bits(), (-0.0f32).to_bits());
		assert_eq!(flush(0.5), 0.5);
	}
}
