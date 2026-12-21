// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva's engines checked as their Rust types and their embedded components, for every engine
//! linked in (the list below is LINKED's: a test holds it): a preset and reset() as hosts use them
//! (the Engine contract, engine.rs), the low rates, and the low notes' pitch at the high rates.
use std::mem::MaybeUninit;

use awva_component::abi::NscComponent;
use awva_component::dsp::{BLOCK, INSTRUMENT_AT_REST, InstrumentControls, NOTE_AT_REST, NoteControls, write_param};
use awva_component::engine::Engine;
use awva_host::{Component, Instance};
use awva_sdk::engines::LINKED;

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
	let mut vc = vec![NOTE_AT_REST; voices];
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
			let gate = (p > 0.0) as u8;
			c.starts = c.starts.wrapping_add((gate > c.gate) as u32); // (a press: a new note)
			c.gate = gate;
		}
		process(&vc, &g, &mut buf);
		out.extend_from_slice(&buf);
	}
	out
}

/// an engine as a host holds it: zeroed, its regions zero-filled
struct Held<E: Engine> {
	e: Box<E>,
	_stream: Box<MaybeUninit<E::Stream>>,
	_bulk: Box<MaybeUninit<E::Bulk>>,
}
impl<E: Engine> Held<E> {
	fn new(rate: i32, voices: usize) -> Held<E> {
		// SAFETY: an Engine is plain data: zeroed memory is a value (engine.rs)
		let e = unsafe { Box::<E>::new_zeroed().assume_init() };
		let mut h = Held { e, _stream: Box::new_zeroed(), _bulk: Box::new_zeroed() };
		let (s, b) = (h._stream.as_mut_ptr(), h._bulk.as_mut_ptr());
		h.e.init(s, b, rate, voices);
		h
	}
	fn play(&mut self, rate: i32, seconds: f32) -> Vec<f32> {
		let e = &mut self.e;
		phrase(rate, e.voices(), seconds, |vc, g, buf| e.process(vc, g, buf))
	}
	/// seconds of silence: no note
	fn quiet(&mut self, rate: i32, seconds: f32) {
		let vc = vec![NOTE_AT_REST; self.e.voices()];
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
fn presets_and_reset<E: Engine>() {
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
	let mut cases = vec![Case::ByName, Case::Edits];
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
fn chord(c: Component, rate: i32, preset: i32, notes: &[f32], seconds: f32) -> Vec<f32> {
	let mut m = Instance::new(c, rate, notes.len() as i32).expect("a rate the component takes");
	if preset >= 0 {
		m.set_preset(preset);
	}
	let blocks = (seconds * rate as f32 / BLOCK as f32) as usize;
	let mut vc = vec![NOTE_AT_REST; notes.len()];
	let mut buf = [[0.0f32; BLOCK]; 2];
	let mut out = Vec::with_capacity(blocks * BLOCK);
	for _ in 0..blocks {
		for (c, &n) in vc.iter_mut().zip(notes) {
			let p = (c.pressure + 0.1).min(0.8);
			(c.pitch, c.pressure_rate, c.pressure, c.velocity, c.gate) = (n, p - c.pressure, p, 0.7, 1);
		}
		m.process_voices(&vc, &INSTRUMENT_AT_REST, &mut buf);
		out.extend_from_slice(&buf[0]);
	}
	out
}

fn presets(c: Component) -> Vec<i32> {
	let n = c.presets().len() as i32;
	if n > 0 { (0..n).collect() } else { vec![-1] }
}

fn rms(x: &[f32]) -> f32 {
	(x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// the low rates a component takes (11025, 22050, 24000): every preset plays chords of three notes
/// up the keyboard, each finite, within awva's bound (8 at the output's scale) and, where its notes
/// are well below the rate's Nyquist frequency, within 12 dB of the same chord at 48 kHz (a
/// filter or a mode past Nyquist blows up, or a guard silences the voice)
fn low_rates_hold(c: Component) {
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

/// the lowest note an engine holds at 192 kHz, where it doesn't hold every note: bowed's strings
/// are in the stream region (fast RAM), made for 96 kHz (awva_dsp::DELAY_RATE: 200 KB for 10
/// voices); at 192 kHz they hold a loop of 4088 samples, note 30.3, and the double bass's notes 28
/// to 30 play sharp (28: +227 cents). Every note at 192 kHz would take 400 KB, over the example
/// profile's 256 KB of fast RAM (awva_sdk::contract::profile), for every host at every rate.
fn lowest_at_192_khz(engine: &str) -> f32 {
	if engine == "bowed" { 31.0 } else { 0.0 }
}

/// the low notes keep their pitch at the high rates: every preset's notes 28 and 33 (and the
/// engine's lowest_at_192_khz) at 96 and 192 kHz (at 192 kHz from lowest_at_192_khz), held, within
/// 10 cents of 48 kHz where 48 kHz plays them (within 50 cents of the note: a preset's range may not
/// reach so low), as a delay line sized for 48 kHz did not
fn low_notes_hold_their_pitch(c: Component, engine: &str) {
	let lowest = lowest_at_192_khz(engine);
	for p in presets(c) {
		for note in [28.0f32, 33.0, lowest] {
			if note == 0.0 {
				continue;
			}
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
			for rate in if note < lowest_at_192_khz(engine) { &[96000][..] } else { &[96000, 192000][..] } {
				let pr = at(*rate).unwrap_or(0.0);
				let cents = 1200.0 * (p48 / pr).log2();
				assert!(cents.abs() < 10.0, "preset {p}, note {note} at {rate} Hz: {cents:.1} cents from 48 kHz");
			}
		}
	}
}

/// for each engine: its type, its embedded component (a board's: process_voices)
macro_rules! engines {
	($($name:ident $ty:ty, $embedded:expr;)*) => {
		const NAMES: &[&str] = &[$(stringify!($name)),*];
		mod presets_and_reset {
			$(#[test]
			fn $name() {
				super::presets_and_reset::<$ty>();
			})*
		}
		mod low_rates_hold {
			$(#[test]
			fn $name() {
				super::low_rates_hold(super::embedded(&$embedded));
			})*
		}
		mod low_notes_hold_their_pitch {
			$(#[test]
			fn $name() {
				super::low_notes_hold_their_pitch(super::embedded(&$embedded), stringify!($name));
			})*
		}
	};
}
engines! {
	accordion awva_accordion::Accordion, awva_accordion::awva_accordion_embedded;
	bowed awva_bowed::Bowed, awva_bowed::awva_bowed_embedded;
	brass awva_brass::Brass, awva_brass::awva_brass_embedded;
	clarinet awva_clarinet::Clarinet, awva_clarinet::awva_clarinet_embedded;
	ep awva_ep::Ep, awva_ep::awva_ep_embedded;
	modal awva_modal::Modal, awva_modal::awva_modal_embedded;
	reed awva_reed::Reed, awva_reed::awva_reed_embedded;
	sine awva_sine::Sine, awva_sine::awva_sine_embedded;
	va awva_va::Va, awva_va::awva_va_embedded;
	wind awva_wind::Wind, awva_wind::awva_wind_embedded;
}

fn embedded(c: &'static NscComponent) -> Component {
	Component::new(c).expect("a linked engine's embedded component is this ABI's")
}

#[test]
fn every_linked_engine_is_checked() {
	let linked: Vec<&str> = LINKED.iter().map(|e| e.name).collect();
	assert_eq!(NAMES, linked, "the engines! list is LINKED");
}

/// one note held at a rate, a factory preset with parameters set over it: its first channel
fn held(c: Component, rate: i32, preset: i32, set: &[(&str, f32)], note: f32, seconds: f32) -> Vec<f32> {
	let mut m = Instance::new(c, rate, 1).expect("a rate the component takes");
	m.set_preset(preset);
	for &(n, v) in set {
		assert!(m.set_param(c.param_named(n).expect("a parameter"), v), "{n} set");
	}
	let blocks = (seconds * rate as f32 / BLOCK as f32) as usize;
	let mut vc = NOTE_AT_REST;
	let mut buf = [[0.0f32; BLOCK]; 2];
	let mut out = Vec::with_capacity(blocks * BLOCK);
	for _ in 0..blocks {
		let p = (vc.pressure + 0.1).min(0.8);
		(vc.pitch, vc.pressure_rate, vc.pressure, vc.velocity, vc.gate) = (note, p - vc.pressure, p, 0.7, 1);
		m.process_voices(&[vc], &INSTRUMENT_AT_REST, &mut buf);
		out.extend_from_slice(&buf[0]);
	}
	out
}

/// brass's bore holds the low notes' pitch at 96 and 192 kHz in every preset, the mutes too: notes
/// 28 to 34, each within 10 cents of 48 kHz (low_notes_hold_their_pitch's bound; the final review
/// read the harmon preset's note 31 at -30.5 cents at 96 kHz). The pitch is read with the mute out:
/// the mute is a filter on the radiated sound after the bore (audio_body, its coefficients constant
/// while the timbre holds), so it can't move the period, but the harmon's narrow band (Q 5 at
/// 1.7 kHz) leaves a low note as its 35th harmonic and the period read through it wanders by up to
/// 28 cents from one quarter second to the next at every rate, 48 kHz too: that was the -30.5
#[test]
fn brass_low_notes_hold_their_pitch_with_every_mute() {
	let c = embedded(&awva_brass::awva_brass_embedded);
	for p in presets(c) {
		for note in [28.0f32, 29.0, 30.0, 31.0, 32.0, 33.0, 34.0] {
			let nominal = 48000.0 / (440.0 * 2f32.powf((note - 69.0) / 12.0));
			let at = |rate: i32| {
				let x = held(c, rate, p, &[("mute", 0.0)], note, 1.0);
				let k = (rate / 48000) as usize; // (the period at 48 kHz's scale)
				let x: Vec<f32> = x[x.len() / 2..].chunks(k).map(|s| s.iter().sum::<f32>()).collect();
				period(&x, (nominal * 0.6) as usize, (nominal * 1.6) as usize)
			};
			let p48 = at(48000);
			assert!((1200.0 * (nominal / p48).log2()).abs() < 10.0, "preset {p}, note {note} at 48 kHz: off its pitch");
			for rate in [96000, 192000] {
				let cents = 1200.0 * (p48 / at(rate)).log2();
				assert!(cents.abs() < 10.0, "preset {p}, note {note} at {rate} Hz: {cents:.1} cents from 48 kHz");
			}
		}
	}
}
