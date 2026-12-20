// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! memory: the component's three regions placed by the check as a host places them
//! (docs/conformance.md), each between guards:
//!   memory                     init, playing, presets, parameter writes, reset and init at other
//!                              rates write nothing outside them
//!   memory.init_writes_memory  (an engine that declares it, engine.h) init over regions of any
//!                              bytes leaves the bytes it leaves over zeros, and plays the same samples

use awva_component::abi::{NSC_BLOCK as BLOCK, NscConfig, NscGlobals, NscVoice};
use awva_host::Component;

use crate::contract::play::{Keys, Rng, SR, blocks, fuzz_controls, fuzz_param, phrase, same_bits};
use crate::contract::{Report, Subject, check};
use crate::regions::Guarded;

/// The component's state and regions in three guarded buffers, called as a host calls it
struct Placed {
	c: Component,
	hot: Guarded,
	stream: Guarded,
	bulk: Guarded,
	voices: i32,
}

impl Placed {
	/// the regions zeroed (the hot one always: a host zeroes the state before init)
	fn new(c: Component, voices: i32) -> Placed {
		let d = c.desc();
		let g = Guarded::new;
		Placed { c, hot: g(d.hot_bytes), stream: g(d.stream_bytes), bulk: g(d.bulk_bytes), voices }
	}
	fn init(&mut self, rate: i32) -> bool {
		let cfg = NscConfig { sample_rate: rate, control_hz: 0, voices: self.voices };
		// SAFETY: the regions the descriptor asks for, 64-byte aligned
		unsafe { (self.c.table().init)(self.hot.ptr(), self.stream.ptr(), self.bulk.ptr(), &cfg) == 0 }
	}
	fn set_param(&mut self, i: usize, v: f32) {
		// SAFETY: an initialized state
		unsafe { (self.c.table().set_param)(self.hot.ptr(), i as i32, v) };
	}
	fn set_preset(&mut self, p: i32) {
		// SAFETY: an initialized state
		unsafe { (self.c.table().set_preset)(self.hot.ptr(), p) };
	}
	fn reset(&mut self) {
		// SAFETY: an initialized state
		unsafe { (self.c.table().reset)(self.hot.ptr()) };
	}
	fn block(&mut self, vc: &[NscVoice], g: &NscGlobals, out: &mut Vec<f32>) {
		let mut buf = [[0.0f32; BLOCK]; 2];
		let o = [buf[0].as_mut_ptr(), buf[1].as_mut_ptr()];
		// SAFETY: an initialized state; its voices' controls; two channels of BLOCK
		unsafe { (self.c.table().process_voices)(self.hot.ptr(), vc.as_ptr(), g, o.as_ptr()) };
		out.extend_from_slice(&buf[0]);
	}
	fn intact(&self) -> bool {
		self.hot.intact() && self.stream.intact() && self.bulk.intact()
	}
	/// n blocks of the keys (each block: keys.step(), then before(b, keys, placed))
	fn run(&mut self, k: &mut Keys, n: i32, mut before: impl FnMut(i32, &mut Keys, &mut Placed)) -> Vec<f32> {
		let mut out = Vec::new();
		for b in 0..n {
			k.step();
			before(b, k, self);
			self.block(&k.vc, &k.g, &mut out);
		}
		out
	}
}

pub fn guards(s: &Subject, r: &mut Report) {
	let mut m = Placed::new(s.c, s.voices);
	if !check!(r, m.init(SR), "init at {SR} Hz") {
		return;
	}
	let (params, np) = (s.params(), s.c.presets().len() as i32);
	let mut k = Keys::new(s.voices, SR);
	let mut rng = Rng(5);
	let mut next = 0;
	m.run(&mut k, blocks(2.0, SR), |b, k, m| {
		fuzz_controls(&mut rng, k);
		if b % 3 == 0
			&& let Some((i, v)) = fuzz_param(&mut rng, params)
		{
			m.set_param(i, v);
		}
		if np > 0 && b % 200 == 0 {
			m.set_preset(next % np);
			next += 1;
		}
	});
	m.reset();
	m.run(&mut k, blocks(0.5, SR), |b, k, _| phrase(k, b, 0.0));
	for rate in [s.desc().min_rate, s.desc().max_rate] {
		// (its lowest rate and its highest)
		if !check!(r, m.init(rate), "init at {rate} Hz") {
			continue;
		}
		let mut kr = Keys::new(s.voices, rate);
		m.run(&mut kr, blocks(1.0, rate), |b, k, _| phrase(k, b, 0.0));
	}
	check!(r, m.hot.intact(), "nothing written outside the state (hot region)");
	check!(r, m.stream.intact(), "nothing written outside the stream region");
	check!(r, m.bulk.intact(), "nothing written outside the bulk region");
}

pub fn init_writes_memory(s: &Subject, r: &mut Report) {
	if !s.conformance.init_writes_memory {
		r.note(format!("{}: no init_writes_memory (a host zero-fills its regions before init)", s.name()));
		return;
	}
	let start = |m: &mut Placed, p: i32| {
		let ok = m.init(SR);
		if p >= 0 {
			m.set_preset(p);
		}
		ok
	};
	let phrase_of = |m: &mut Placed| {
		let mut k = Keys::new(s.voices, SR);
		m.run(&mut k, blocks(2.0, SR), |b, k, _| phrase(k, b, 0.0))
	};
	for p in s.ends() {
		let at = s.label(p);
		let mut zero = Placed::new(s.c, s.voices);
		if !check!(r, start(&mut zero, p), "init at {SR} Hz") {
			return;
		}
		let (stream0, bulk0) = (zero.stream.bytes().to_vec(), zero.bulk.bytes().to_vec());
		let reference = phrase_of(&mut zero);
		for fill in [0x5a, 0xff, -1] {
			// (-1: random bytes)
			let mut m = Placed::new(s.c, s.voices);
			let mut x = 1234u32;
			for b in m.stream.bytes().iter_mut().chain(m.bulk.bytes().iter_mut()) {
				x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				*b = if fill >= 0 { fill as u8 } else { (x >> 24) as u8 };
			}
			start(&mut m, p);
			let stream_same = m.stream.bytes() == &stream0[..];
			let bulk_same = m.bulk.bytes() == &bulk0[..];
			let samples_same = same_bits(&phrase_of(&mut m), &reference);
			r.conform("init_writes_memory", p, stream_same && bulk_same && samples_same, || {
				format!(
					"preset {at}, regions of {fill:#x}: the stream region as over zeros {stream_same}, the bulk {bulk_same}, the samples {samples_same}"
				)
			});
			check!(r, m.intact(), "preset {at}, regions of {fill:#x}: nothing written outside the regions");
		}
	}
}
