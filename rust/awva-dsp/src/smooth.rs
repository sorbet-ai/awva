// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! One-pole smoothing at any sample rate. The engines give their smoothers, decays and noise
//! filters as a step at 48 kHz (y += k (x - y), once a sample or once a block): a time constant in
//! samples or blocks of 48 kHz. At another rate the same time is k at r48 = 48000 / rate, here:
//! the same corner and the same time constant from 11025 to 192000 Hz, and at 48 kHz the step
//! itself, bit for bit (r48 is exactly 1 there). The steps are a rate's constants, made in init().
use crate::math::sqrt;

/// 48000 / sample_rate: how many samples (or blocks) of 48 kHz one at this rate lasts
#[inline]
pub fn r48(sample_rate: f32) -> f32 {
	48000.0 / sample_rate
}

/// a one-pole step given at 48 kHz (0 <= k <= 1), at the rate of r48: the same time constant,
/// 1 - (1 - k)^r48 (to a float's precision; exactly k at r48 = 1). A rate's constant: it computes
/// in double, for init()
pub fn step48(k: f32, r48: f32) -> f32 {
	let (k, r) = (k as f64, r48 as f64);
	// (k plus the change from the rate: nothing at r48 = 1, whatever the rounding of the powers)
	(k + (1.0 - pow(1.0 - k, r)) - (1.0 - pow(1.0 - k, 1.0))) as f32
}

/// a count of blocks given at 48 kHz (a fade's, a window's), at the rate of r48: the same time, the
/// nearest count, at least 1; exactly n at r48 = 1
pub fn blocks48(n: i32, r48: f32) -> i32 {
	((n as f32 / r48 + 0.5) as i32).max(1)
}

/// a decay given at 48 kHz (y *= d, once a sample or a block, d >= 0.5), at the rate of r48: the
/// same time constant (1 - step48(1 - d)); exactly d at r48 = 1
pub fn decay48(d: f32, r48: f32) -> f32 {
	1.0 - step48(1.0 - d, r48)
}

/// x^y for 0 <= x <= 1 and y > 0, in double: e^(y ln x) (ln by its atanh series about the
/// mantissa, e^ by its Taylor series about a multiple of ln 2; to about 1e-15)
fn pow(x: f64, y: f64) -> f64 {
	if x <= 0.0 {
		return 0.0;
	}
	// ln x = e ln 2 + ln m, m in [sqrt(1/2), sqrt(2))
	let bits = x.to_bits();
	let mut e = ((bits >> 52) & 0x7ff) as i64 - 1023;
	let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
	if m > core::f64::consts::SQRT_2 {
		m *= 0.5;
		e += 1;
	}
	let z = (m - 1.0) / (m + 1.0);
	let (z2, mut t, mut s) = (z * z, z, 0.0);
	for n in 0..20 {
		s += t / (2 * n + 1) as f64;
		t *= z2;
	}
	let l = y * (e as f64 * core::f64::consts::LN_2 + 2.0 * s);
	// e^l = 2^n e^f, |f| <= ln 2 / 2
	if l < -700.0 {
		return 0.0;
	}
	let n = (l / core::f64::consts::LN_2 + if l < 0.0 { -0.5 } else { 0.5 }) as i64;
	let f = l - n as f64 * core::f64::consts::LN_2;
	let (mut t, mut s) = (1.0, 1.0);
	for i in 1..20 {
		t *= f / i as f64;
		s += t;
	}
	s * f64::from_bits(((n + 1023) as u64) << 52)
}

/// White noise through a smoother whose step k48 at 48 kHz is k at this rate keeps its spread
/// times this gain (a one-pole's output has k / (2 - k) of its input's variance, and a cascade of
/// them nearly so while k is small): sqrt(k48 (2 - k) / (k (2 - k48))), exactly 1 at k = k48
#[inline]
pub fn noise_gain48(k48: f32, k: f32) -> f32 {
	sqrt(k48 * (2.0 - k) / (k * (2.0 - k48)))
}

/// A noise source's one-pole filter (y += k (g x - y), x white) given at 48 kHz as its step and
/// input gain, at this rate: the same corner and the same spread (plain data: zeroed is a value)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoiseStep {
	pub k: f32,
	pub g: f32,
}

impl NoiseStep {
	/// the step k48 and the gain g48 at 48 kHz, at the rate of r48 (at 48 kHz exactly them)
	#[inline]
	pub fn at(k48: f32, g48: f32, r48: f32) -> NoiseStep {
		let k = step48(k48, r48);
		NoiseStep { k, g: g48 * noise_gain48(k48, k) }
	}
	/// one step of y with the noise sample x
	#[inline(always)]
	pub fn tick(&self, y: &mut f32, x: f32) {
		*y += self.k * (self.g * x - *y);
	}
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;

	#[test]
	fn the_step_at_48_khz_is_the_step() {
		for k in [0.002f32, 0.003, 0.0045, 0.005, 0.01, 0.016, 0.025, 0.03, 0.05, 0.08, 0.1, 0.15, 0.2, 0.25, 0.3, 0.32, 0.6] {
			assert_eq!(step48(k, r48(48000.0)).to_bits(), k.to_bits(), "{k}");
			assert_eq!(noise_gain48(k, step48(k, 1.0)), 1.0);
			assert_eq!(NoiseStep::at(k, 6.0, 1.0), NoiseStep { k, g: 6.0 });
		}
		for n in 1..10 {
			assert_eq!(blocks48(n, r48(48000.0)), n);
		}
		assert_eq!((blocks48(3, r48(11025.0)), blocks48(3, r48(192000.0)), blocks48(4, r48(44100.0))), (1, 12, 4));
		for d in [0.94f32, 0.95, 0.96, 0.99871] {
			assert_eq!(decay48(d, r48(48000.0)).to_bits(), d.to_bits(), "{d}");
		}
	}

	#[test]
	fn the_time_constant_holds_at_every_rate() {
		// the steps to fall to 1/e of the start, in seconds, at the rate against 48 kHz's
		let tau = |k: f32, rate: f32| {
			let (mut y, mut n) = (1.0f64, 0u32);
			let k = step48(k, r48(rate)) as f64;
			while y > (-1.0f64).exp() {
				y *= 1.0 - k;
				n += 1;
			}
			n as f64 / rate as f64
		};
		for k in [0.002f32, 0.01, 0.05] {
			let t48 = tau(k, 48000.0);
			for rate in [11025.0f32, 22050.0, 44100.0, 96000.0, 192000.0] {
				let t = tau(k, rate);
				// (within a step of either rate, and 1%)
				assert!((t - t48).abs() <= 0.01 * t48 + 1.0 / rate as f64 + 1.0 / 48000.0, "k {k} at {rate}: {t} s against {t48} s");
			}
		}
		// 1 - (1 - k)^r48 to a float's precision
		for (k, rate, want) in
			[(0.3f32, 11025.0f32, 0.788360f32), (0.6, 11025.0, 0.981487), (0.05, 192000.0, 0.0127415), (0.002, 44100.0, 0.00217668)]
		{
			let got = step48(k, r48(rate));
			assert!((got / want - 1.0).abs() < 1e-4, "{k} at {rate}: {got}, not {want}");
		}
		assert_eq!(step48(1.0, 4.0), 1.0);
		assert_eq!(step48(0.0, 4.0), 0.0);
	}

	#[test]
	fn the_noise_keeps_its_spread() {
		// white noise of unit spread through the step at 11025 and 192000 Hz, against 48 kHz's
		let spread = |k48: f32, rate: f32| {
			let n1 = NoiseStep::at(k48, 1.0, r48(rate));
			let (k, g) = (n1.k, n1.g);
			let (mut y, mut s, mut r) = (0.0f64, 0.0f64, 1u32);
			let n = 4_000_000;
			for _ in 0..n {
				r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				let x = (r as i32 as f64) / 2147483648.0 * 3f64.sqrt(); // (unit variance)
				y += k as f64 * (g as f64 * x - y);
				s += y * y;
			}
			(s / n as f64).sqrt()
		};
		for k48 in [0.003f32, 0.15] {
			let s48 = spread(k48, 48000.0);
			for rate in [11025.0f32, 192000.0] {
				let s = spread(k48, rate);
				assert!((s / s48 - 1.0).abs() < 0.05, "k {k48} at {rate}: {s} against {s48}");
			}
		}
	}
}
