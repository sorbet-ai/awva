// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Checks an engine's crate runs in its own tests (feature "check", which needs std: test builds
//! only). They drive the component through its C functions, as a host does.
extern crate std;
use crate::abi::{NscComponent, NscConfig};
use awva_dsp::{BLOCK, INSTRUMENT_AT_REST, NOTE_AT_REST};
use core::ffi::c_void;
use std::vec::Vec;

/// n bytes, 64-byte aligned (as a host places a region), each `fill` (-1: a fixed random pattern)
struct Region {
	buf: Vec<u8>,
	off: usize,
	n: usize,
}
impl Region {
	fn new(n: usize, fill: i32) -> Region {
		let mut buf = std::vec![0u8; n + 64];
		let off = (64 - buf.as_ptr() as usize % 64) % 64;
		let mut s = 1234u32;
		for b in &mut buf[off..off + n] {
			s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			*b = if fill >= 0 { fill as u8 } else { (s >> 24) as u8 };
		}
		Region { buf, off, n }
	}
	fn ptr(&mut self) -> *mut c_void {
		self.buf[self.off..].as_mut_ptr() as *mut c_void
	}
	fn bytes(&self) -> &[u8] {
		&self.buf[self.off..self.off + self.n]
	}
}

/// an instance: its hot region zeroed (a host zeroes the object), stream and bulk filled
struct Instance<'a> {
	c: &'a NscComponent,
	hot: Region,
	stream: Region,
	bulk: Region,
}
impl<'a> Instance<'a> {
	fn new(c: &'a NscComponent, fill: i32) -> Instance<'a> {
		let d = unsafe { &*c.desc };
		Instance {
			c,
			hot: Region::new(d.hot_bytes as usize, 0),
			stream: Region::new(d.stream_bytes as usize, fill),
			bulk: Region::new(d.bulk_bytes as usize, fill),
		}
	}
	fn init(&mut self, rate: i32, voices: i32, preset: i32) {
		let cfg = NscConfig { sample_rate: rate, control_hz: 0, voices };
		let (h, s, b) = (self.hot.ptr(), self.stream.ptr(), self.bulk.ptr());
		assert_eq!(unsafe { (self.c.init)(h, s, b, &cfg) }, 0);
		if preset >= 0 {
			unsafe { (self.c.set_preset)(h, preset) };
		}
	}
	/// seconds of a phrase: every voice a note, pressed, timbre moving, released at 70%
	fn play(&mut self, rate: i32, voices: usize, seconds: f32) -> Vec<f32> {
		let blocks = (seconds * rate as f32 / BLOCK as f32) as usize;
		let mut out = Vec::with_capacity(blocks * BLOCK);
		let mut vc = std::vec![NOTE_AT_REST; voices];
		let g = INSTRUMENT_AT_REST;
		let mut buf = [0.0f32; BLOCK];
		for b in 0..blocks {
			let t = b as f32 / blocks as f32;
			for (v, c) in vc.iter_mut().enumerate() {
				c.pitch = 48.0 + 5.0 * v as f32;
				let p = if t < 0.7 { (t * 8.0).min(0.8) } else { 0.0 };
				c.pressure_rate = p - c.pressure;
				c.pressure = p;
				c.timbre = (t * 6.0 - 1.0).clamp(-1.0, 1.0);
				c.velocity = 0.7;
				c.gate = (p > 0.0) as u8;
			}
			let o = [buf.as_mut_ptr()];
			unsafe { (self.c.process_voices)(self.hot.ptr(), vc.as_ptr(), &g, o.as_ptr()) };
			out.extend_from_slice(&buf);
		}
		out
	}
}

/// engine.h init_writes_memory: init() over regions of any bytes leaves the bytes it leaves over
/// zeros, and the engine plays the same samples (the first and the last preset)
pub fn init_writes_memory(c: &NscComponent) {
	let d = unsafe { &*c.desc };
	let (rate, voices) = (48000, d.max_voices.min(10));
	let presets = if d.num_presets > 0 { std::vec![0, d.num_presets - 1] } else { std::vec![-1] };
	for p in presets {
		let mut zero = Instance::new(c, 0);
		zero.init(rate, voices, p);
		let (stream0, bulk0) = (zero.stream.bytes().to_vec(), zero.bulk.bytes().to_vec());
		let ref_out = zero.play(rate, voices as usize, 2.0);
		assert!(ref_out.iter().any(|x| *x != 0.0), "preset {p}: the phrase sounds");
		for fill in [0x5a, 0xff, -1] {
			let mut m = Instance::new(c, fill);
			m.init(rate, voices, p);
			assert!(m.stream.bytes() == &stream0[..], "preset {p}, fill {fill}: the stream region as over zeros");
			assert!(m.bulk.bytes() == &bulk0[..], "preset {p}, fill {fill}: the bulk region as over zeros");
			let out = m.play(rate, voices as usize, 2.0);
			assert!(out.iter().zip(&ref_out).all(|(a, b)| a.to_bits() == b.to_bits()), "preset {p}, fill {fill}: the same samples");
		}
	}
}
