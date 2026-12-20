// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A factor per control step from its time constant, without a pow() (awva/step_pow.h): x^y for
//! the two factors the control rate scales (the voices' level decay, 0.998 per 2 ms, and the
//! strike's fade, 0.6 per 2 ms), as the nearest double to the exact value. In double-double
//! arithmetic (about 100 bits) with ln(x) a constant, so the result is the correctly rounded
//! power: the same on every host. At 2 ms (y = 1) it is the factor itself.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)

/// a double-double: hi + lo
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DD {
	pub hi: f64,
	pub lo: f64,
}

/// a + b exactly (Knuth)
#[inline]
pub fn two_sum(a: f64, b: f64) -> DD {
	let s = a + b;
	let bb = s - a;
	let e = (a - (s - bb)) + (b - bb);
	DD { hi: s, lo: e }
}
#[inline]
pub fn quick_two_sum(a: f64, b: f64) -> DD {
	let s = a + b;
	DD { hi: s, lo: b - (s - a) }
}
/// a * b exactly (Dekker: Veltkamp's split, no fused multiply-add needed)
#[inline]
pub fn two_prod(a: f64, b: f64) -> DD {
	const SPLIT: f64 = 134217729.0; // 2^27 + 1
	let p = a * b;
	let ta = SPLIT * a;
	let ah = ta - (ta - a);
	let al = a - ah;
	let tb = SPLIT * b;
	let bh = tb - (tb - b);
	let bl = b - bh;
	let e = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
	DD { hi: p, lo: e }
}
#[inline]
pub fn add(a: DD, b: DD) -> DD {
	let mut s = two_sum(a.hi, b.hi);
	let t = two_sum(a.lo, b.lo);
	s.lo += t.hi;
	s = quick_two_sum(s.hi, s.lo);
	s.lo += t.lo;
	quick_two_sum(s.hi, s.lo)
}
#[inline]
pub fn mul(a: DD, b: DD) -> DD {
	let mut p = two_prod(a.hi, b.hi);
	p.lo += a.hi * b.lo + a.lo * b.hi;
	quick_two_sum(p.hi, p.lo)
}
#[inline]
pub fn mul_d(a: DD, b: f64) -> DD {
	let mut p = two_prod(a.hi, b);
	p.lo += a.lo * b;
	quick_two_sum(p.hi, p.lo)
}

/// ln 2 (0x1.62e42fefa39efp-1, 0x1.abc9e3b39803fp-56)
pub const LN2: DD = DD { hi: f64::from_bits(0x3fe6_2e42_fefa_39ef), lo: f64::from_bits(0x3c7a_bc9e_3b39_803f) };
/// ln 0.998, the nearest double-double (-0x1.06680ffe7cc09p-9, 0x1.307f216c47922p-63)
pub const LN_0_998: DD = DD { hi: f64::from_bits(0xbf60_6680_ffe7_cc09), lo: f64::from_bits(0x3c03_07f2_16c4_7922) };
/// ln 0.6, the nearest double-double (-0x1.058aefa811452p-1, 0x1.c19f73d945334p-60)
pub const LN_0_6: DD = DD { hi: f64::from_bits(0xbfe0_58ae_fa81_1452), lo: f64::from_bits(0x3c3c_19f7_3d94_5334) };

/// 2^k as a double (|k| < 1000)
#[inline]
pub fn pow2(mut k: i32) -> f64 {
	let mut r = 1.0;
	while k > 0 {
		r *= 2.0;
		k -= 1;
	}
	while k < 0 {
		r *= 0.5;
		k += 1;
	}
	r
}

/// e^z, z a double-double (|z| < 700): z = k ln2 + r, |r| <= ln2 / 2, e^r by its Taylor series
pub fn exp_dd(z: DD) -> DD {
	let kf = z.hi / LN2.hi;
	let k = (if kf < 0.0 { kf - 0.5 } else { kf + 0.5 }) as i32;
	let r = add(z, mul_d(LN2, -k as f64));
	// sum of r^n / n!, n = 0 .. 30, by Horner (each term's 1/n a division in double-double)
	let mut s = DD { hi: 1.0, lo: 0.0 };
	let mut n = 30;
	while n >= 1 {
		// s = 1 + r s / n
		let mut t = mul(r, s);
		let nf = n as f64;
		let q1 = t.hi / nf;
		let back = two_prod(q1, nf);
		let q2 = ((t.hi - back.hi) - back.lo + t.lo) / nf;
		t = quick_two_sum(q1, q2);
		s = add(DD { hi: 1.0, lo: 0.0 }, t);
		n -= 1;
	}
	let m = pow2(k);
	DD { hi: s.hi * m, lo: s.lo * m }
}

/// x^y for x one of the bases above (by its log), y >= 0: the nearest double
pub fn pow_of(x: f64, ln_x: DD, y: f64) -> f64 {
	if y == 1.0 {
		return x;
	}
	if y == 0.0 {
		return 1.0;
	}
	let e = exp_dd(mul_d(ln_x, y));
	e.hi + e.lo
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;

	#[test]
	fn the_factor_itself_at_one_step() {
		assert_eq!(pow_of(0.998, LN_0_998, 1.0), 0.998);
		assert_eq!(pow_of(0.6, LN_0_6, 1.0), 0.6);
		assert_eq!(pow_of(0.6, LN_0_6, 0.0), 1.0);
	}

	#[test]
	fn within_an_ulp_of_powf() {
		for y in [0.5, 1.0 / 3.0, 32.0 / 48000.0 / 0.002, 32.0 / 44100.0 / 0.002, 2.0, 7.25, 0.01] {
			for (x, l) in [(0.998, LN_0_998), (0.6, LN_0_6)] {
				let a = pow_of(x, l, y);
				let b = x.powf(y);
				let d = (a.to_bits() as i64 - b.to_bits() as i64).abs();
				assert!(d <= 1, "{x}^{y}: {a} {b}");
			}
		}
		// 1 ms: the square root of the 2 ms factor
		let h = pow_of(0.6, LN_0_6, 0.5);
		assert!((h * h - 0.6).abs() < 1e-15);
	}

	#[test]
	fn the_correctly_rounded_power_even_where_a_libm_is_an_ulp_off() {
		// at every block of 48 kHz (a third of 2 ms) what the platform's pow() gives
		let y48 = crate::midi::timed::step_seconds(48000, 0) / 0.002;
		assert_eq!(pow_of(0.998, LN_0_998, y48), 0.998f64.powf(y48));
		assert_eq!(pow_of(0.6, LN_0_6, y48) as f32, 0.6f64.powf(y48) as f32);
		// the nearest doubles, computed to 80 digits (0x1.fe1e1459bdd38p-1, 0x1.fe93ccd981d4fp-1)
		assert_eq!(pow_of(0.998, LN_0_998, 1.8399264029438822).to_bits(), 0x3fef_e1e1_459b_dd38);
		assert_eq!(pow_of(0.998, LN_0_998, 1.389854065323141).to_bits(), 0x3fef_e93c_cd98_1d4f);
	}
}
