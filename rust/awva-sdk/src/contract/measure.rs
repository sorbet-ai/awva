// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What the checks measure in a render: a tone's detune (its period, or an inharmonic tone's
//! partial), a held note's frequency, clicks, a level over time, and a sample as 24-bit PCM.
use std::f64::consts::PI;

pub fn subnormal(x: f32) -> bool {
	x != 0.0 && x.abs() < f32::MIN_POSITIVE
}

/// a sample as a 24-bit PCM file or DAC gets it (the deepest output a host gives)
pub fn pcm24(x: f32) -> i32 {
	let c = (x as f64).clamp(-1.0, 1.0 - 1.0 / 8_388_608.0);
	(c * 8_388_608.0).round_ties_even() as i32
}

/// The deviation in cents of x's period from a note's frequency f, or from an octave of it
/// (f 2^j, j = -2..2: an organ register sounds an octave or two away): over each octave's lags
/// within 60 cents of its period, the best normalized autocorrelation, refined by a parabola; the
/// highest octave whose correlation is within 0.9 of the best wins (a lower octave's period is a
/// multiple of the true one and correlates as well). Also that correlation (below 0.5: no pitch).
pub fn cents_from(x: &[f32], rate: i32, f: f64) -> (f64, f64) {
	let n0 = x.len() as i32;
	let ac = |lag: i32| {
		let (mut s, mut ea, mut eb) = (0.0f64, 0.0f64, 0.0f64);
		for i in 0..(n0 - lag).max(0) as usize {
			let (a, b) = (x[i] as f64, x[i + lag as usize] as f64);
			s += a * b;
			ea += a * a;
			eb += b * b;
		}
		if ea > 0.0 && eb > 0.0 { s / (ea * eb).sqrt() } else { 0.0 }
	};
	let (mut best, mut c, mut cents) = (0.0f64, [0.0f64; 5], [0.0f64; 5]);
	for j in -2i32..=2 {
		let period = rate as f64 / (f * 2.0f64.powf(j as f64));
		let lo = 2.max((period * 2.0f64.powf(-60.0 / 1200.0)).floor() as i32);
		let hi = (period * 2.0f64.powf(60.0 / 1200.0)).ceil() as i32;
		if hi + 1 >= n0 / 2 {
			continue;
		}
		let (mut at, mut v) = (lo, -2.0f64);
		for lag in lo..=hi {
			let r = ac(lag);
			if r > v {
				v = r;
				at = lag;
			}
		}
		let (a, b) = (ac(at - 1), ac(at + 1));
		let d = a - 2.0 * v + b;
		let off = if d != 0.0 { 0.5 * (a - b) / d } else { 0.0 };
		c[(j + 2) as usize] = v;
		cents[(j + 2) as usize] = 1200.0 * (period / (at as f64 + off)).log2();
		best = best.max(v);
	}
	for j in (0..5).rev() {
		if c[j] > 0.0 && c[j] >= 0.9 * best {
			return (cents[j], c[j]);
		}
	}
	(0.0, 0.0)
}

/// The deviation in cents of the spectral peak nearest f (within 60 cents) from f: an inharmonic
/// tone's partial, where there is no period to measure. A Hann-windowed DFT scanned in 0.5-cent
/// steps, the peak refined by a parabola on the log magnitude. None: no peak inside the range (not
/// at its edge) standing at least 20 dB above the range's quietest point.
pub fn partial_cents(x: &[f32], rate: i32, f: f64) -> Option<f64> {
	let n = x.len();
	let magnitude = |hz: f64| {
		let w = 2.0 * PI * hz / rate as f64;
		let (mut re, mut im) = (0.0f64, 0.0f64);
		for (i, &s) in x.iter().enumerate() {
			let hann = 0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos();
			let v = hann * s as f64;
			re += v * (w * i as f64).cos();
			im -= v * (w * i as f64).sin();
		}
		((re * re + im * im).sqrt() + 1e-30).ln()
	};
	const STEPS: i32 = 240; // -60 .. +60 cents in 0.5-cent steps
	let m: Vec<f64> = (0..=STEPS).map(|k| magnitude(f * 2.0f64.powf((k - STEPS / 2) as f64 * 0.5 / 1200.0))).collect();
	let mut at = 0;
	for k in 0..=STEPS as usize {
		if m[k] > m[at] {
			at = k;
		}
	}
	let low = m.iter().copied().fold(f64::INFINITY, f64::min);
	if at == 0 || at == STEPS as usize || m[at] - low <= 10.0f64.ln() {
		return None;
	}
	let (a, b, c) = (m[at - 1], m[at], m[at + 1]);
	let d = a - 2.0 * b + c;
	Some(((at as i32 - STEPS / 2) as f64 + if d != 0.0 { 0.5 * (a - c) / d } else { 0.0 }) * 0.5)
}

/// the fundamental in Hz by autocorrelation (the first lag with at least 0.9 of the best
/// correlation over 100..2000 Hz, interpolated); 0 if nothing periodic (best below 0.5)
pub fn pitch_hz(x: &[f32], rate: i32) -> f32 {
	let (lo, hi) = (rate / 2000, rate / 100);
	let n = x.len() as i32 - hi;
	if n <= 0 {
		return 0.0;
	}
	let n = n as usize;
	let mut r = vec![0.0f64; (hi + 2) as usize];
	let e0 = x[..n].iter().fold(0.0f64, |e, &v| e + v as f64 * v as f64);
	if e0 <= 0.0 {
		return 0.0;
	}
	let mut best = 0.0f64;
	for lag in lo..=hi + 1 {
		let l = lag as usize;
		let mut s = 0.0f64;
		for i in 0..n.min(x.len() - l) {
			// (lag hi + 1 has one product fewer: the C++ suite's read one sample past the end)
			s += x[i] as f64 * x[i + l] as f64;
		}
		r[l] = s / e0;
		if lag <= hi {
			best = best.max(r[l]);
		}
	}
	if best < 0.5 {
		return 0.0;
	}
	for lag in lo + 1..=hi {
		let k = lag as usize;
		let (a, b, c) = (r[k - 1], r[k], r[k + 1]);
		if b >= 0.9 * best && b >= a && b >= c {
			let d = a - 2.0 * b + c;
			let off = if d != 0.0 { 0.5 * (a - c) / d } else { 0.0 };
			return (rate as f64 / (lag as f64 + off)) as f32;
		}
	}
	0.0
}

#[cfg(test)]
mod tests {
	use super::*;

	/// the measures read a tone's detune: a tone 7 cents sharp of A3 (220 Hz), harmonics 1..4, and
	/// with an inharmonic partial at 2.32
	#[test]
	fn the_measures_read_a_tones_detune() {
		let rate = 48000;
		let f = 220.0 * 2.0f64.powf(7.0 / 1200.0);
		let (mut harmonic, mut inharmonic) = (vec![0.0f32; 36000], vec![0.0f32; 36000]);
		for i in 0..harmonic.len() {
			let t = i as f64 / rate as f64;
			let h: f64 = (1..=4).map(|k| (2.0 * PI * k as f64 * f * t).sin() / k as f64).sum();
			harmonic[i] = (0.3 * h) as f32;
			inharmonic[i] = (0.3 * (2.0 * PI * f * t).sin() + 0.4 * (2.0 * PI * 2.32 * f * t).sin()) as f32;
		}
		let (cents, corr) = cents_from(&harmonic, rate, 220.0);
		assert!((cents - 7.0).abs() < 0.2 && corr > 0.9, "{cents} cents, correlation {corr}");
		let p = partial_cents(&inharmonic, rate, 220.0).expect("a partial");
		assert!((p - 7.0).abs() < 0.2, "{p} cents");
		assert!((pitch_hz(&harmonic, rate) as f64 / f - 1.0).abs() < 1e-3);
		assert_eq!((pcm24(1.0), pcm24(-1.0), pcm24(0.5 / 8_388_608.0)), (8_388_607, -8_388_608, 0));
		assert!(subnormal(1e-40) && !subnormal(0.0) && !subnormal(f32::MIN_POSITIVE));
	}
}
