// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What the checks play, and how: performances as UMP events at frames, and the checks' host,
//! which renders a component block by block the way it takes them. A component with a MIDI side
//! takes a block's events in process(); one without (an embedded host's: max_events 0) takes a
//! host's voices: the events through awva's MIDI side (awva-component's, every awva host's) into
//! process_voices().
use std::collections::VecDeque;

use awva_component::abi::{NSC_BLOCK, NscEvent};
use awva_component::shim::FullMidi;

use crate::input::midi_side;

use super::subject::{Out, Subject};

/// a render's silence (the checks' "it stopped sounding")
pub const SILENT: f32 = 2.5e-5;
/// a blow-up (the output's nominal level is +-1)
pub const PEAK: f32 = 8.0;
const BLOCK: i64 = NSC_BLOCK as i64;

/// A UMP packet (two words) at a frame, with the note id of a Note On (-1: none)
#[derive(Clone, Copy, Debug)]
pub struct Ev {
	pub frame: i64,
	pub w0: u32,
	pub w1: u32,
	pub note_id: i32,
}

impl Ev {
	/// as nsc_event, at its frame from a call that starts at `start`
	pub fn at(&self, start: i64) -> NscEvent {
		NscEvent { frame: (self.frame - start) as i32, note_id: self.note_id, words: [self.w0, self.w1, 0, 0] }
	}
}

/// a MIDI 2.0 channel voice message's first word (status, channel, index)
pub const fn ump2(status: u32, ch: u32, index: u32) -> u32 {
	0x4000_0000 | status << 20 | ch << 16 | index << 8
}

/// a MIDI 1.0 channel voice message in UMP (type 2)
const fn ump1(status: u32, d1: u32, d2: u32) -> u32 {
	0x2000_0000 | status << 16 | d1 << 8 | d2
}

/// the frame `seconds` in, at a rate
pub fn frames_of(seconds: f64, rate: i32) -> i64 {
	(seconds * rate as f64) as i64
}

/// the linear congruential step every random choice here takes
pub fn lcg(s: u32) -> u32 {
	s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

fn sorted(mut v: Vec<Ev>) -> Vec<Ev> {
	v.sort_by_key(|e| e.frame); // (stable: events of one frame in their order)
	v
}

/// The standard performance at a rate: MIDI 2.0 notes on channels 1..8 with their velocities,
/// pressure, pitch bends and CC74, a key struck again while held, MIDI 1.0 notes in UMP (MPE), one
/// with a Note On of velocity 0 for its Note Off, the sustain pedal; every Note On with an id (from
/// *next_id). The events are off the control grids and off block starts; the last release is at 3.2 s.
pub fn performance(rate: i32, next_id: &mut i32) -> Vec<Ev> {
	let at = |s: f64| (s * rate as f64).round() as i64;
	let mut id = || {
		*next_id += 1;
		*next_id - 1
	};
	let mut v = Vec::new();
	let keys: [u32; 8] = [48, 55, 60, 64, 67, 71, 74, 79];
	for (n, &key) in (0u32..).zip(&keys) {
		let ch = 1 + n;
		let on = 0.013 + 0.29 * n as f64;
		let off = on + 1.2 - 0.07 * n as f64;
		v.push(Ev { frame: at(on), w0: ump2(0x9, ch, key), w1: (0x5000 + 0x1400 * n) << 16, note_id: id() });
		let mut k = 1u32;
		while on + 0.0113 * (k as f64) < off {
			let t = on + 0.0113 * k as f64;
			v.push(Ev { frame: at(t), w0: ump2(0xd, ch, 0), w1: 0x3000_0000 + 0x0100_0000 * ((k * 7 + n) % 64), note_id: -1 });
			let bend = (0x0200_0000 as f64 * (0.31 * k as f64 + n as f64).sin()) as i32;
			v.push(Ev { frame: at(t + 0.0031), w0: ump2(0xe, ch, 0), w1: 0x8000_0000u32.wrapping_add(bend as u32), note_id: -1 });
			if k.is_multiple_of(3) {
				v.push(Ev { frame: at(t + 0.0057), w0: ump2(0xb, ch, 74), w1: 0x4000_0000 + 0x0080_0000 * (k % 64), note_id: -1 });
			}
			k += 1;
		}
		v.push(Ev { frame: at(off), w0: ump2(0x8, ch, key), w1: (0x3000 + 0x0800 * n) << 16, note_id: -1 });
	}
	// a key struck again while it sounds (its first note is taken by the second)
	v.push(Ev { frame: at(0.5011), w0: ump2(0x9, 1, keys[0]), w1: 0xe000 << 16, note_id: id() });
	// MPE in MIDI 1.0: a chord on channels 10..12, channel pressure, the pedal
	v.push(Ev { frame: at(2.3), w0: ump1(0xb0, 64, 127), w1: 0, note_id: -1 });
	for n in 0u32..3 {
		let (ch, key) = (9 + n, 52 + 4 * n);
		v.push(Ev { frame: at(2.4 + 0.017 * n as f64), w0: ump1(0x90 | ch, key, 90 + 10 * n), w1: 0, note_id: id() });
		for k in 0u32..20 {
			v.push(Ev { frame: at(2.45 + 0.023 * k as f64 + 0.003 * n as f64), w0: ump1(0xd0 | ch, 30 + 4 * k, 0), w1: 0, note_id: -1 });
		}
		let release = if n == 1 { ump1(0x90 | ch, key, 0) } else { ump1(0x80 | ch, key, 40) };
		v.push(Ev { frame: at(2.95 + 0.01 * n as f64), w0: release, w1: 0, note_id: -1 });
	}
	v.push(Ev { frame: at(3.2), w0: ump1(0xb0, 64, 0), w1: 0, note_id: -1 });
	sorted(v)
}

/// the standard performance, its ids from 0
pub fn standard(rate: i32) -> Vec<Ev> {
	performance(rate, &mut 0)
}

/// a chord on channels 1..3, pressed and bent, released at 1 s
pub fn chord(rate: i32) -> Vec<Ev> {
	let mut v = Vec::new();
	for n in 0u32..3 {
		let key = 57 + 5 * n;
		v.push(Ev { frame: frames_of(0.01 * n as f64, rate), w0: ump2(0x9, 1 + n, key), w1: 0xa000 << 16, note_id: -1 });
		v.push(Ev { frame: frames_of(0.3, rate), w0: ump2(0xd, 1 + n, 0), w1: 0x9000_0000, note_id: -1 });
		v.push(Ev { frame: frames_of(0.5, rate), w0: ump2(0xe, 1 + n, 0), w1: 0x8800_0000, note_id: -1 });
		v.push(Ev { frame: frames_of(1.0, rate), w0: ump2(0x8, 1 + n, key), w1: 0x8000_0000, note_id: -1 });
	}
	sorted(v)
}

/// random events: notes on and off on 16 channels and many keys, pressure, bends, CC74, the pedal
pub fn random_events(seed: u32, rate: i32, seconds: f64) -> Vec<Ev> {
	let mut s = seed;
	let mut next = || {
		s = lcg(s);
		s
	};
	let mut v = Vec::new();
	let mut f = 0i64;
	while f < frames_of(seconds, rate) {
		let (u, ch) = (next() % 100, next() % 16);
		let key = 20 + next() % 90;
		let (w0, w1) = match u {
			0..12 => (ump2(0x9, ch, key), next() & 0xffff_0000),
			12..24 => (ump2(0x8, ch, key), next() & 0xffff_0000),
			24..55 => (ump2(0xd, ch, 0), next()),
			55..75 => (ump2(0xe, ch, 0), next()),
			75..92 => (ump2(0xb, ch, 74), next()),
			_ => (ump2(0xb, ch, 64), if next() % 2 != 0 { 0xffff_ffff } else { 0 }),
		};
		v.push(Ev { frame: f, w0, w1, note_id: -1 });
		f += 1 + (next() % 97) as i64;
	}
	v
}

/// a Note On (MIDI 2.0, velocity 0xc000) or its Note Off for note i: channel i % 16, key i / 16
pub fn note(frame: i64, on: bool, i: i32, id: i32) -> Ev {
	let (ch, key) = ((i % 16) as u32, (i / 16) as u32);
	Ev { frame, w0: ump2(if on { 0x9 } else { 0x8 }, ch, key), w1: if on { 0xc000_0000 } else { 0x4000_0000 }, note_id: id }
}

/// The note ids that came back from ended(), drained after every process() as the guarantee asks
pub struct NoteIds {
	count: Vec<u32>, // by id
	pub unknown: u32,
}

impl NoteIds {
	pub fn new(ids: usize) -> NoteIds {
		NoteIds { count: vec![0; ids], unknown: 0 }
	}
	/// ended() until it has no more: how many it gave
	pub fn drain(&mut self, s: &mut Subject) -> usize {
		let mut buf = [0i32; 64];
		let mut got = 0;
		loop {
			let n = s.ended(&mut buf);
			for &id in &buf[..n] {
				match usize::try_from(id).ok().and_then(|i| self.count.get_mut(i)) {
					Some(c) => *c += 1,
					None => self.unknown += 1,
				}
			}
			got += n;
			if n < buf.len() {
				return got;
			}
		}
	}
	pub fn back(&self, id: usize) -> u32 {
		self.count[id]
	}
	pub fn missing(&self) -> usize {
		self.count.iter().filter(|&&k| k == 0).count()
	}
	pub fn twice(&self) -> usize {
		self.count.iter().filter(|&&k| k > 1).count()
	}
	pub fn each_once(&self) -> bool {
		self.unknown == 0 && self.missing() == 0 && self.twice() == 0
	}
	pub fn describe(&self) -> String {
		format!("{} missing, {} twice, {} unknown", self.missing(), self.twice(), self.unknown)
	}
}

/// How an instance takes a block's events: in process(), or with no MIDI side (max_events 0) as
/// a host's voices, from awva's MIDI side (one for the render: a host's own, its time from 0)
pub struct Way {
	voices: Option<Box<FullMidi>>,
	out: Out,
}

impl Way {
	pub fn new(s: &Subject) -> Way {
		let c = s.config;
		let voices = (s.c.desc().max_events == 0).then(|| midi_side(c.sample_rate, c.control_hz, c.voices));
		Way { voices, out: Out::new(s.channels(), NSC_BLOCK) }
	}
	/// the block that starts at frame b0, with its events (at their frames in it), into out
	pub fn block(&mut self, s: &mut Subject, b0: i64, events: &[NscEvent]) -> &Out {
		match &mut self.voices {
			None => s.process(NSC_BLOCK, events, &mut self.out),
			Some(m) => {
				for e in events {
					let queued = m.ump((b0 + e.frame as i64) as u64, &e.words, e.note_id);
					debug_assert!(queued, "the checks' performances never fill the MIDI side's queue");
				}
				m.advance(b0 as u64);
				s.process_voices(m.midi().voices(), &m.midi().globals(), &mut self.out);
			}
		}
		&self.out
	}
}

/// A render: every block's channels, one after the other, and what the checks read of it
#[derive(Default)]
pub struct Rendered {
	pub out: Vec<f32>,
	pub peak: f32,
	pub nonfinite: usize,
	/// the last frame above SILENT (-1: none)
	pub last_loud: i64,
}

impl Rendered {
	pub fn finite(&self) -> bool {
		self.nonfinite == 0
	}
	fn take(&mut self, b0: i64, block: &Out) {
		for (i, &x) in block.buf.iter().enumerate() {
			if !x.is_finite() {
				self.nonfinite += 1;
			} else {
				self.peak = self.peak.max(x.abs());
				if x.abs() > SILENT {
					self.last_loud = b0 + (i % NSC_BLOCK) as i64;
				}
			}
		}
		self.out.extend_from_slice(&block.buf);
	}
}

/// The checks' host: `frames` of the performance in host blocks of `host_block` frames (0: random
/// sizes 1 .. 1024). Each of the component's blocks is rendered when its first frame is due, with
/// the events the host has seen; one seen after its block was rendered goes to the next at its
/// negative frame (late). Host blocks of 32 give every event on time. before(block) runs before
/// each block (a preset, a parameter, a reset); ids, if given, drains ended() after each.
pub fn render(
	s: &mut Subject,
	perf: &[Ev],
	frames: i64,
	host_block: i64,
	mut ids: Option<&mut NoteIds>,
	mut before: impl FnMut(&mut Subject, i64),
) -> Rendered {
	let mut way = Way::new(s);
	let mut r = Rendered { last_loud: -1, ..Rendered::default() };
	let mut seen: VecDeque<Ev> = VecDeque::new();
	let (mut k, mut block, mut at, mut rng) = (0, 0i64, 0i64, 12345u32);
	let mut ev = Vec::new();
	while at < frames {
		rng = lcg(rng);
		let n = if host_block > 0 { host_block } else { 1 + (rng >> 8) as i64 % 1024 }.min(frames - at);
		while k < perf.len() && perf[k].frame < at + n {
			seen.push_back(perf[k]);
			k += 1;
		}
		while block * BLOCK < at + n {
			let b0 = block * BLOCK;
			ev.clear();
			while let Some(e) = seen.front().filter(|e| e.frame < b0 + BLOCK) {
				ev.push(e.at(b0));
				seen.pop_front();
			}
			before(s, block);
			r.take(b0, way.block(s, b0, &ev));
			if let Some(ids) = ids.as_deref_mut() {
				ids.drain(s);
			}
			block += 1;
		}
		at += n;
	}
	r
}

/// `frames` of the performance, every event on time (host blocks of 32)
pub fn play(s: &mut Subject, perf: &[Ev], frames: i64) -> Rendered {
	render(s, perf, frames, BLOCK, None, |_, _| {})
}

/// the events of perf from *k due before frame `end` (in time), at their frames from `start`
pub fn on_time(perf: &[Ev], k: &mut usize, start: i64, end: i64) -> Vec<NscEvent> {
	let mut ev = Vec::new();
	while *k < perf.len() && perf[*k].frame < end {
		ev.push(perf[*k].at(start));
		*k += 1;
	}
	ev
}

/// bit for bit the same samples
pub fn same_bits(a: &[f32], b: &[f32]) -> bool {
	a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}
