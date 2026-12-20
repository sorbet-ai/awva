// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Checks an engine's crate runs in its own tests (feature "check", which needs std: test builds
//! only). They drive the component through its C functions, as a host does.
extern crate std;
use crate::abi::{NscComponent, NscConfig};
use crate::engine::Engine;
use awva_dsp::{BLOCK, INSTRUMENT_AT_REST, InstrumentControls, NOTE_AT_REST, NoteControls, write_param};
use core::ffi::c_void;
use std::boxed::Box;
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
	/// seconds of a phrase (phrase())
	fn play(&mut self, rate: i32, voices: usize, seconds: f32) -> Vec<f32> {
		let (c, h) = (self.c, self.hot.ptr());
		phrase(rate, voices, seconds, |vc, g, buf| {
			let o = [buf.as_mut_ptr()];
			unsafe { (c.process_voices)(h, vc.as_ptr(), g, o.as_ptr()) };
		})
	}
}

/// seconds of a phrase, block by block through `process`: every voice a note, pressed, timbre
/// moving, released at 70%
fn phrase(
	rate: i32,
	voices: usize,
	seconds: f32,
	mut process: impl FnMut(&[NoteControls], &InstrumentControls, &mut [f32; BLOCK]),
) -> Vec<f32> {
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
		process(&vc, &g, &mut buf);
		out.extend_from_slice(&buf);
	}
	out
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

/// an engine as a host holds it: zeroed, its regions zero-filled
struct Held<E: Engine> {
	e: Box<E>,
	stream: Region,
	bulk: Region,
}
impl<E: Engine> Held<E> {
	fn new(rate: i32, voices: usize) -> Held<E> {
		let layout = std::alloc::Layout::new::<E>();
		// SAFETY: an Engine is plain data: zeroed memory is a value (engine.rs)
		let e = unsafe { Box::from_raw(std::alloc::alloc_zeroed(layout) as *mut E) };
		let mut h =
			Held { e, stream: Region::new(core::mem::size_of::<E::Stream>(), 0), bulk: Region::new(core::mem::size_of::<E::Bulk>(), 0) };
		let (s, b) = (h.stream.ptr() as *mut E::Stream, h.bulk.ptr() as *mut E::Bulk);
		h.e.init(s, b, rate, voices);
		h
	}
	fn play(&mut self, rate: i32, seconds: f32) -> Vec<f32> {
		let e = &mut self.e;
		phrase(rate, e.voices(), seconds, |vc, g, buf| e.process(vc, g, buf))
	}
	/// seconds of silence: no note
	fn quiet(&mut self, rate: i32, seconds: f32) {
		let vc = std::vec![NOTE_AT_REST; self.e.voices()];
		let mut buf = [0.0f32; BLOCK];
		for _ in 0..(seconds * rate as f32 / BLOCK as f32) as usize {
			self.e.process(&vc, &INSTRUMENT_AT_REST, &mut buf);
		}
	}
}

/// A preset and reset() as hosts use them (engine.rs):
/// - a factory preset set while silent takes effect at once: whatever preset was before it (a
///   second of silence before the change), the engine plays the same samples (no glide from it);
/// - reset() is back to silence with the preset and the parameters kept: an engine reset after a
///   phrase has the preset and every parameter it had, and plays the phrase bit for bit as one
///   fresh from init with them loaded at once (no glide from another preset or from its own
///   earlier values, nothing of the phrase left). For the first and the last factory preset,
///   values loaded by name (index -1), and live writes of those values after the last preset.
pub fn presets_and_reset<E: Engine>() {
	let (rate, voices) = (48000, E::INFO.max_voices.min(10) as usize);
	let last = E::PRESETS.len() as i32 - 1;
	for k in [0, last].into_iter().filter(|_| last > 0) {
		let mut a = Held::<E>::new(rate, voices);
		a.e.set_preset(k);
		a.quiet(rate, 1.0);
		a.e.set_preset(k);
		let mut b = Held::<E>::new(rate, voices);
		b.e.set_preset(if k == 0 { last } else { 0 });
		b.quiet(rate, 1.0);
		b.e.set_preset(k);
		let (ra, rb) = (a.play(rate, 2.0), b.play(rate, 2.0));
		let first = ra.iter().zip(&rb).position(|(x, y)| x.to_bits() != y.to_bits());
		assert!(first.is_none(), "preset {k} set while silent: as at once (first difference at sample {first:?})");
	}
	// the last preset's values (the defaults without presets), each moved by a quarter of its range
	let values: Vec<f32> = {
		let mut h = Held::<E>::new(rate, voices);
		h.e.set_preset(last.max(0));
		E::PARAMS
			.iter()
			.enumerate()
			.map(|(i, d)| {
				let (mut v, x) = (h.e.param(i), 0.25 * (d.max - d.min));
				let to = if v + x <= d.max { v + x } else { v - x };
				write_param(d, &mut v, to);
				v
			})
			.collect()
	};
	#[derive(Clone, Copy, Debug)]
	enum Case {
		Preset(i32),
		ByName,
		Edits,
	}
	let mut cases = std::vec![Case::ByName, Case::Edits];
	if last >= 0 {
		cases.extend([Case::Preset(0), Case::Preset(last)]);
	}
	for case in cases {
		// a: fresh from init with the sound loaded at once; b: the same sound (written live for
		// Edits), a phrase, reset()
		let mut a = Held::<E>::new(rate, voices);
		let mut b = Held::<E>::new(rate, voices);
		match case {
			Case::Preset(k) => {
				a.e.set_preset(k);
				b.e.set_preset(k);
			}
			Case::ByName => {
				a.e.load_params(&values, -1);
				b.e.load_params(&values, -1);
			}
			Case::Edits => {
				a.e.set_preset(last.max(0));
				a.e.load_params(&values, a.e.preset());
				b.e.set_preset(last.max(0));
				for (i, v) in values.iter().enumerate() {
					b.e.set_param(i, *v);
				}
			}
		}
		assert!(b.play(rate, 2.0).iter().any(|x| *x != 0.0), "{case:?}: the phrase sounds");
		b.e.reset();
		assert_eq!(b.e.active_voices(), 0, "{case:?}: silent after reset()");
		assert_eq!(b.e.preset(), a.e.preset(), "{case:?}: the preset kept");
		if let Case::ByName = case {
			assert_eq!(b.e.preset(), -1, "{case:?}: a preset by name stays one");
		}
		for i in 0..E::PARAMS.len() {
			assert_eq!(b.e.param(i).to_bits(), a.e.param(i).to_bits(), "{case:?}: parameter {i} kept");
		}
		let (ra, rb) = (a.play(rate, 2.0), b.play(rate, 2.0));
		let first = ra.iter().zip(&rb).position(|(x, y)| x.to_bits() != y.to_bits());
		assert!(first.is_none(), "{case:?}: after reset() the phrase as from init (first difference at sample {first:?})");
	}
}

/// a chord held at a sample rate: `notes` pressed together (0.8) for `seconds`, the samples
fn chord(c: &NscComponent, rate: i32, preset: i32, notes: &[f32], seconds: f32) -> Vec<f32> {
	let mut m = Instance::new(c, 0);
	m.init(rate, notes.len() as i32, preset);
	let blocks = (seconds * rate as f32 / BLOCK as f32) as usize;
	let mut vc = std::vec![NOTE_AT_REST; notes.len()];
	let g = INSTRUMENT_AT_REST;
	let mut buf = [0.0f32; BLOCK];
	let mut out = Vec::with_capacity(blocks * BLOCK);
	for _ in 0..blocks {
		for (c, &n) in vc.iter_mut().zip(notes) {
			let p = (c.pressure + 0.1).min(0.8);
			(c.pitch, c.pressure_rate, c.pressure, c.velocity, c.gate) = (n, p - c.pressure, p, 0.7, 1);
		}
		let o = [buf.as_mut_ptr()];
		unsafe { (c.process_voices)(m.hot.ptr(), vc.as_ptr(), &g, o.as_ptr()) };
		out.extend_from_slice(&buf);
	}
	out
}

fn presets(c: &NscComponent) -> Vec<i32> {
	let n = unsafe { (*c.desc).num_presets };
	if n > 0 { (0..n).collect() } else { std::vec![-1] }
}

fn rms(x: &[f32]) -> f32 {
	(x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// the low rates a component takes (11025, 22050, 24000): every preset plays chords of three notes
/// up the keyboard, each finite, within awva's bound (8 at the output's scale) and, where its notes
/// are well below the rate's Nyquist frequency, within 12 dB of the same chord at 48 kHz (a
/// filter or a mode past Nyquist blows up, or a guard silences the voice)
pub fn low_rates_hold(c: &NscComponent) {
	for p in presets(c) {
		for base in (24..=108).step_by(12) {
			let notes = [base as f32, base as f32 + 4.0, base as f32 + 7.0];
			let r48 = rms(&chord(c, 48000, p, &notes, 0.2)[2400..]);
			for rate in [11025, 22050, 24000] {
				let x = chord(c, rate, p, &notes, 0.2);
				assert!(
					x.iter().all(|v| v.is_finite() && v.abs() <= 8.0),
					"preset {p}, notes {notes:?} at {rate} Hz: non-finite or over 8"
				);
				let top_hz = 440.0 * 2f32.powf((notes[2] - 69.0) / 12.0);
				if top_hz < 0.1 * rate as f32 && r48 > 1e-3 {
					let db = 20.0 * (rms(&x[x.len() / 4..]) / r48).log10();
					assert!((-12.0..=12.0).contains(&db), "preset {p}, notes {notes:?} at {rate} Hz: {db:.1} dB from 48 kHz");
				}
			}
		}
	}
}

/// the fundamental's period in samples, by autocorrelation over lags lo..hi (parabolic peak)
fn period(x: &[f32], lo: usize, hi: usize) -> f32 {
	let n = x.len() - hi - 1;
	let r = |lag: usize| (0..n).map(|i| x[i] as f64 * x[i + lag] as f64).sum::<f64>();
	let rs: Vec<f64> = (lo - 1..=hi + 1).map(r).collect();
	let best = (1..rs.len() - 1).max_by(|&a, &b| rs[a].total_cmp(&rs[b])).unwrap();
	let (a, b, c) = (rs[best - 1], rs[best], rs[best + 1]);
	let d = a - 2.0 * b + c;
	(lo - 1 + best) as f32 + if d != 0.0 { (0.5 * (a - c) / d) as f32 } else { 0.0 }
}

/// the low notes keep their pitch at the high rates: every preset's notes 28 and 33 at 96 kHz and
/// 33 at 192 kHz (where the delay lines reach down to about note 30: awva_dsp::DELAY_RATE), held,
/// within 10 cents of 48 kHz where 48 kHz plays them (within 50 cents of the note: a preset's range
/// may not reach so low), as a delay line sized for 48 kHz did not
pub fn low_notes_hold_their_pitch(c: &NscComponent) {
	for p in presets(c) {
		for note in [28.0f32, 33.0] {
			let nominal = 48000.0 / (440.0 * 2f32.powf((note - 69.0) / 12.0)); // the period at 48 kHz
			let at = |rate: i32| {
				let x = chord(c, rate, p, &[note], 0.6);
				let k = (rate / 48000) as usize; // (every k-th sample: the period at 48 kHz's scale)
				let x: Vec<f32> = x[x.len() / 2..].chunks(k).map(|s| s.iter().sum::<f32>()).collect();
				if rms(&x) < 1e-4 { None } else { Some(period(&x, (nominal * 0.6) as usize, (nominal * 1.6) as usize)) }
			};
			let Some(p48) = at(48000) else { continue };
			if (1200.0 * (nominal / p48).log2()).abs() > 50.0 {
				continue;
			}
			for rate in if note < 33.0 { &[96000][..] } else { &[96000, 192000][..] } {
				let pr = at(*rate).unwrap_or(0.0);
				let cents = 1200.0 * (p48 / pr).log2();
				assert!(cents.abs() < 10.0, "preset {p}, note {note} at {rate} Hz: {cents:.1} cents from 48 kHz");
			}
		}
	}
}
