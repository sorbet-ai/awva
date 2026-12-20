// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! blocks: through awva-host's block driver (Blocks::play, as a plugin plays a component) into the
//! engine's MIDI side, the size of the host's calls makes no difference: MIDI 2.0 and MPE events at
//! their frames, played in calls of 1, 7, 32, 256 frames and of random sizes, give the same samples
//! bit for bit (an event after its block was rendered goes to the next at its negative frame, nsc.h).
//! The first and the last preset. Skipped for an engine without a MIDI side (an embedded component).
use awva_host::{Blocks, Component};

use crate::contract::play::{SR, Under, same_bits};
use crate::contract::{Report, Subject, check};

/// a UMP packet at a frame
struct Msg {
	frame: u64,
	w: [u32; 4],
}

/// MPE notes in MIDI 1.0 (in UMP) with pressure, bends and CC74, MIDI 2.0 notes with theirs, the
/// pedal: off the step grid and off block starts
fn messages() -> Vec<Msg> {
	let at = |s: f64| (s * SR as f64).round() as u64;
	let m1 = |frame, s: u32, d1: u32, d2: u32| Msg { frame, w: [0x2000_0000 | s << 16 | d1 << 8 | d2, 0, 0, 0] };
	let mut m = Vec::new();
	for n in 0..4u32 {
		let ch = 1 + n;
		let on = 0.0071 + 0.31 * n as f64;
		let off = on + 1.1;
		m.push(m1(at(on), 0x90 | ch, 50 + 5 * n, 70 + 12 * n));
		let mut k = 1;
		while on + 0.0137 * (k as f64) < off {
			let t = on + 0.0137 * k as f64;
			m.push(m1(at(t), 0xd0 | ch, (40 + (k * 3) % 80) as u32, 0));
			let bend = (8192 + (700.0 * (0.2 * k as f64).sin()) as i32) as u32;
			m.push(m1(at(t + 0.0043), 0xe0 | ch, bend & 0x7f, (bend >> 7) & 0x7f));
			if k % 4 == 0 {
				m.push(m1(at(t + 0.0091), 0xb0 | ch, 74, (64 + 3 * k as u32) & 0x7f));
			}
			k += 1;
		}
		m.push(m1(at(off), 0x80 | ch, 50 + 5 * n, 40));
	}
	for n in 0..3u32 {
		// MIDI 2.0: velocity, channel pressure, a release
		let (ch, key) = (8 + n, 60 + 4 * n);
		m.push(Msg { frame: at(1.6 + 0.013 * n as f64), w: [0x4090_0000 | ch << 16 | key << 8, (0x8000 + 0x1000 * n) << 16, 0, 0] });
		for k in 0..30u32 {
			m.push(Msg { frame: at(1.65 + 0.021 * k as f64), w: [0x40d0_0000 | ch << 16, 0x2000_0000 + 0x0300_0000 * k, 0, 0] });
		}
		m.push(Msg { frame: at(2.4 + 0.017 * n as f64), w: [0x4080_0000 | ch << 16 | key << 8, 0x4000_0000, 0, 0] });
	}
	m.push(m1(at(1.9), 0xb0, 64, 127));
	m.push(m1(at(2.7), 0xb0, 64, 0));
	m.sort_by_key(|x| x.frame); // (stable)
	m
}

/// the engine's MIDI side in calls of `call` frames (0: random 1..1024), each message queued
/// before the call its frame falls in, as a plugin's host gives them
fn through_blocks(c: Component, voices: i32, preset: i32, msgs: &[Msg], frames: usize, call: usize) -> Vec<f32> {
	let mut inst = Under::new(c, SR, voices, false);
	if preset >= 0 {
		inst.set_preset(preset);
	}
	let mut b = Blocks::new(c.desc().max_events);
	let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
	let (mut k, mut rng, mut at) = (0, 777u32, 0usize);
	while at < frames {
		rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		let n = (if call > 0 { call } else { 1 + ((rng >> 8) % 1024) as usize }).min(frames - at);
		while k < msgs.len() && msgs[k].frame < (at + n) as u64 {
			b.push(msgs[k].frame, msgs[k].w, -1).expect("a call's events fit the queue");
			k += 1;
		}
		b.play(&mut l[at..at + n], &mut r[at..at + n], |_, _, ev, out| inst.process(ev, out));
		at += n;
	}
	l
}

pub fn blocks(s: &Subject, r: &mut Report) {
	let Some(c) = s.midi else {
		r.skip("an embedded component: no MIDI side (its host gives the voices' controls)");
		return;
	};
	let msgs = messages();
	let frames = (3.2 * SR as f64) as usize;
	for p in s.ends() {
		let at = s.label(p);
		let reference = through_blocks(c, s.voices, p, &msgs, frames, 32);
		let peak = reference.iter().fold(0.0f32, |m, x| m.max(x.abs()));
		check!(r, peak > 2.5e-4, "preset {at}: the events sound");
		for call in [1, 7, 256, 0] {
			check!(
				r,
				same_bits(&through_blocks(c, s.voices, p, &msgs, frames, call), &reference),
				"preset {at}: calls of {call} frames as of 32"
			);
		}
	}
}
