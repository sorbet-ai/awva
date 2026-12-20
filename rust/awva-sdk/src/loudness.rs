// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A render measured for ears (ITU-R BS.1770-4): its integrated loudness and its true peak.
use std::f64::consts::PI;

/// the integrated loudness, LUFS, of interleaved channels (weights 1): K-weighting, 400 ms blocks
/// every 100 ms, gated at -70 LUFS and 10 LU under the ungated mean; -inf for silence
pub fn loudness(x: &[f32], channels: usize, rate: i32) -> f64 {
	let sr = rate as f64;
	let mut k = (PI * 1681.974450955533 / sr).tan();
	let vh = 10f64.powf(3.999843853973347 / 20.0);
	let vb = vh.powf(0.4996667741545416);
	let q1 = 0.7071752369554196;
	let a0 = 1.0 + k / q1 + k * k;
	let b1 = [(vh + vb * k / q1 + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q1 + k * k) / a0];
	let a1 = [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q1 + k * k) / a0];
	k = (PI * 38.13547087602444 / sr).tan();
	let q2 = 0.5003270373238773;
	let d = 1.0 + k / q2 + k * k;
	let (b2, a2) = ([1.0, -2.0, 1.0], [1.0, 2.0 * (k * k - 1.0) / d, (1.0 - k / q2 + k * k) / d]);
	let n = x.len() / channels;
	let mut e = vec![0.0f64; n]; // the K-weighted energy per frame, summed over the channels
	for c in 0..channels {
		let (mut sx1, mut sx2, mut sy1, mut sy2, mut hx1, mut hx2, mut hy1, mut hy2) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
		for (i, ei) in e.iter_mut().enumerate() {
			let v = x[i * channels + c] as f64;
			let y = b1[0] * v + b1[1] * sx1 + b1[2] * sx2 - a1[1] * sy1 - a1[2] * sy2;
			(sx2, sx1, sy2, sy1) = (sx1, v, sy1, y);
			let z = b2[0] * y + b2[1] * hx1 + b2[2] * hx2 - a2[1] * hy1 - a2[2] * hy2;
			(hx2, hx1, hy2, hy1) = (hx1, y, hy1, z);
			*ei += z * z;
		}
	}
	let blk = (0.4 * sr).round() as usize;
	let step = (0.1 * sr).round() as usize;
	if n < blk {
		return f64::NEG_INFINITY;
	}
	let mut cum = vec![0.0f64; n + 1];
	for i in 0..n {
		cum[i + 1] = cum[i] + e[i];
	}
	let z: Vec<f64> = (0..).map(|j| j * step).take_while(|a| a + blk <= n).map(|a| (cum[a + blk] - cum[a]) / blk as f64).collect();
	let lk = |v: f64| if v > 0.0 { -0.691 + 10.0 * v.log10() } else { f64::NEG_INFINITY };
	let gated: Vec<f64> = z.iter().copied().filter(|&v| lk(v) > -70.0).collect();
	if gated.is_empty() {
		return f64::NEG_INFINITY;
	}
	let rel = lk(gated.iter().sum::<f64>() / gated.len() as f64) - 10.0;
	let kept: Vec<f64> = z.iter().copied().filter(|&v| lk(v) > -70.0 && lk(v) > rel).collect();
	if kept.is_empty() { f64::NEG_INFINITY } else { lk(kept.iter().sum::<f64>() / kept.len() as f64) }
}

/// the true peak, dBTP, of interleaved channels: 4x oversampled by a windowed-sinc polyphase filter
/// (12 taps a phase), as ITU-R BS.1770-4 annex 2 describes
pub fn true_peak_db(x: &[f32], channels: usize) -> f64 {
	const P: usize = 4;
	const T: usize = 12;
	const N: usize = P * T;
	let h: [f64; N] = core::array::from_fn(|i| {
		let t = (i as f64 - (N - 1) as f64 / 2.0) / P as f64;
		let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
		sinc * (0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / N as f64).cos())
	});
	let n = x.len() / channels;
	let mut peak = 0.0f64;
	for c in 0..channels {
		for i in 0..n {
			peak = peak.max((x[i * channels + c] as f64).abs());
			for p in 0..P {
				let mut y = 0.0;
				for k in 0..T {
					// (j = i + T/2 - k, in range)
					if let Some(j) = (i + T / 2).checked_sub(k).filter(|&j| j < n) {
						y += h[p + P * k] * x[j * channels + c] as f64;
					}
				}
				peak = peak.max(y.abs());
			}
		}
	}
	if peak > 0.0 { 20.0 * peak.log10() } else { f64::NEG_INFINITY }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_full_scale_1k_sine_is_about_minus_3_lufs_and_0_dbtp() {
		let rate = 48000;
		let x: Vec<f32> = (0..rate * 2).map(|i| (2.0 * PI * 997.0 * i as f64 / rate as f64).sin() as f32).collect();
		let l = loudness(&x, 1, rate);
		assert!((l - -3.01).abs() < 0.1, "{l}");
		let tp = true_peak_db(&x, 1);
		assert!(tp.abs() < 0.1, "{tp}");
		assert_eq!(loudness(&vec![0.0; 48000], 1, rate), f64::NEG_INFINITY);
		assert_eq!(loudness(&[0.5; 100], 1, rate), f64::NEG_INFINITY, "shorter than a block");
	}
}
