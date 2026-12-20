// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-FileCopyrightText: 2012 Paul Mineiro (the fastpow2 approximation, BSD-3-Clause; PROVENANCE.md)
// SPDX-FileCopyrightText: 2020 Piers Titus van der Torren (the tan0 coefficients, Apache-2.0)
// SPDX-License-Identifier: Apache-2.0
//! Numeric helpers (dsp/include/awva/dspmath.h) and the two operations `core` has no stable form
//! of: the square root and the fused multiply-add. Each is the hardware's instruction where there
//! is one (the Cortex-M7's vsqrt.f32 and vfma.f32, AArch64's fsqrt and fmadd, x86-64's sqrtss) and
//! a correctly rounded one in software otherwise, so every target computes the same value: the
//! board's module and the PC's library give the same samples. Rust never contracts a multiply and
//! an add into a fused one by itself; an engine asks for it with mul_add where it wants it.
//!
//! ARM is the board: a Cortex-M7 with FPv5 (rust/.cargo/config.toml's target-cpu). Its FPU's
//! instructions are named by target_arch alone: stable Rust doesn't report ARM's FPU features to
//! cfg (target_feature "vfp2" is never set), so a cfg on them would pick the software fallback.

/// p within [-126, 127] (a NaN gives -126): the range of `exp2` and `fastpow2`, whose results are
/// the normal floats' exponents; and its floor w, with the fraction p - w in [0, 1)
#[inline(always)]
fn exp2_split(p: f32) -> (f32, i32, f32) {
	let p = clamp(p, -126.0, 127.0);
	let mut w = p as i32; // (toward zero)
	if w as f32 > p {
		w -= 1;
	}
	(p, w, p - w as f32)
}

/// 2^p for any p, within 1.1e-7 (relative) on [-126, 127] (clamped there): 2^w as a float's
/// exponent bits times a degree-6 polynomial of the fraction
#[inline(always)]
#[allow(clippy::excessive_precision)]
pub fn exp2(p: f32) -> f32 {
	let (_, w, z) = exp2_split(p);
	let f =
		1.0 + z * (0.693146839 + z * (0.240231090 + z * (0.0554789288 + z * (0.00968616940 + z * (0.00123824704 + z * 0.000218713408)))));
	f * f32::from_bits(((w + 127) as u32) << 23)
}

/// 2^p for any p, within 7.2e-5 (relative) on [-126, 127] (clamped there), cheaper than `exp2`: the
/// exponent bits of a float built directly, with a rational correction of the fraction. Paul
/// Mineiro's "fastpow2" (fastapprox, BSD-3-Clause: Copyright (C) 2012 Paul Mineiro; PROVENANCE.md
/// has the licence text), with his floor for p < 0 (his `offset`).
#[inline(always)]
#[allow(clippy::excessive_precision)]
pub fn fastpow2(p: f32) -> f32 {
	let (p, _, z) = exp2_split(p);
	f32::from_bits(((1 << 23) as f32 * (p + 121.2740575 + 27.7280233 / (4.84252568 - z) - 1.49012907 * z)) as u32)
}

/// tan(x) for x in [0, 1.45] (a pi f / sr up to rate::max_hz), within 1e-6 (relative): the [7/6]
/// Pade approximant (svf_pade's)
///   tan x ~ x (135135 - 17325 x^2 + 378 x^4 - x^6) / (135135 - 62370 x^2 + 3150 x^4 - 28 x^6)
#[inline(always)]
pub fn tan(x: f32) -> f32 {
	let x2 = x * x;
	x * (135135.0 + x2 * (-17325.0 + x2 * (378.0 - x2))) / (135135.0 + x2 * (-62370.0 + x2 * (3150.0 - 28.0 * x2)))
}

/// tan(a) for a in [0, pi/4]: the Faust fast.lib's tan0 (Piers Titus van der Torren, Apache-2.0)
#[inline(always)]
pub fn tan0(a: f32) -> f32 {
	let sq = a * a;
	((0.2033 * sq + 0.31755) * sq + 1.0) * a
}

/// the larger of two numbers, the other one when one is a NaN (C's fmaxf, dspmath.h rmax): on the
/// board one vmaxnm.f32. (f32::max is the same function, but LLVM expands it with NaN checks where
/// it can't prove an operand isn't a signalling NaN, such as a loop's running peak.)
#[inline(always)]
pub fn fmax(a: f32, b: f32) -> f32 {
	#[cfg(target_arch = "arm")]
	{
		let r: f32;
		// SAFETY: one FPU instruction on registers
		unsafe { core::arch::asm!("vmaxnm.f32 {0}, {1}, {2}", out(sreg) r, in(sreg) a, in(sreg) b, options(pure, nomem, nostack)) };
		r
	}
	#[cfg(not(target_arch = "arm"))]
	{
		a.max(b)
	}
}

/// the smaller of two numbers, the other one when one is a NaN (C's fminf, dspmath.h rmin): on the
/// board one vminnm.f32
#[inline(always)]
pub fn fmin(a: f32, b: f32) -> f32 {
	#[cfg(target_arch = "arm")]
	{
		let r: f32;
		// SAFETY: one FPU instruction on registers
		unsafe { core::arch::asm!("vminnm.f32 {0}, {1}, {2}", out(sreg) r, in(sreg) a, in(sreg) b, options(pure, nomem, nostack)) };
		r
	}
	#[cfg(not(target_arch = "arm"))]
	{
		a.min(b)
	}
}

/// x within [lo, hi]: fmin(fmax(x, lo), hi) (a NaN gives lo)
#[inline(always)]
pub fn clamp(x: f32, lo: f32, hi: f32) -> f32 {
	fmin(fmax(x, lo), hi)
}

/// the square root, correctly rounded (IEEE 754), in hardware
#[inline(always)]
pub fn sqrt(x: f32) -> f32 {
	#[cfg(target_arch = "arm")]
	{
		let r: f32;
		// SAFETY: one FPU instruction on registers
		unsafe { core::arch::asm!("vsqrt.f32 {0}, {1}", out(sreg) r, in(sreg) x, options(pure, nomem, nostack)) };
		r
	}
	#[cfg(target_arch = "aarch64")]
	{
		let r: f32;
		// SAFETY: one FPU instruction on registers
		unsafe { core::arch::asm!("fsqrt {0:s}, {1:s}", out(vreg) r, in(vreg) x, options(pure, nomem, nostack)) };
		r
	}
	#[cfg(target_arch = "x86_64")]
	{
		use core::arch::x86_64::{_mm_cvtss_f32, _mm_set_ss, _mm_sqrt_ss};
		// SAFETY: SSE is part of x86-64
		unsafe { _mm_cvtss_f32(_mm_sqrt_ss(_mm_set_ss(x))) }
	}
	#[cfg(not(any(target_arch = "arm", target_arch = "aarch64", target_arch = "x86_64")))]
	{
		soft_sqrt(x)
	}
}

/// a * b + c with one rounding (IEEE 754 fusedMultiplyAdd), in hardware where there is one
#[inline(always)]
pub fn mul_add(a: f32, b: f32, c: f32) -> f32 {
	#[cfg(target_arch = "arm")]
	{
		let mut acc = c;
		// SAFETY: one FPU instruction on registers (vfma: acc += a * b, fused)
		unsafe { core::arch::asm!("vfma.f32 {0}, {1}, {2}", inout(sreg) acc, in(sreg) a, in(sreg) b, options(pure, nomem, nostack)) };
		acc
	}
	#[cfg(target_arch = "aarch64")]
	{
		let r: f32;
		// SAFETY: one FPU instruction on registers
		unsafe {
			core::arch::asm!("fmadd {0:s}, {1:s}, {2:s}, {3:s}", out(vreg) r, in(vreg) a, in(vreg) b, in(vreg) c, options(pure, nomem, nostack))
		};
		r
	}
	#[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
	{
		soft_mul_add(a, b, c)
	}
}

/// a * b + c rounded once, in double: the product of two floats is exact in a double, the sum is
/// rounded to odd (its last bit set when it is inexact), and rounding that to a float is then the
/// correctly rounded result (round-to-odd at more than two extra bits of precision)
#[inline]
pub fn soft_mul_add(a: f32, b: f32, c: f32) -> f32 {
	let p = a as f64 * b as f64;
	let c = c as f64;
	let s = p + c;
	if !s.is_finite() || s == 0.0 {
		return s as f32;
	}
	// the sum's error, exactly (Knuth's two-sum)
	let bb = s - p;
	let e = (p - (s - bb)) + (c - bb);
	if e == 0.0 {
		return s as f32;
	}
	// toward zero, then odd
	let mut bits = s.to_bits();
	if (e > 0.0) != (s > 0.0) {
		bits -= 1; // (s was rounded away from zero)
	}
	(f64::from_bits(bits | 1)) as f32
}

/// the square root in software, correctly rounded (a target without a hardware one)
#[inline]
pub fn soft_sqrt(x: f32) -> f32 {
	if x.is_nan() || x < 0.0 {
		return f32::NAN;
	}
	if x == 0.0 || x.is_infinite() {
		return x;
	}
	// in double: Newton from a bit-level estimate, then the double's root rounded to a float is
	// the float's (a double carries more than 2 x 24 + 2 bits)
	let d = x as f64;
	let mut r = f64::from_bits((d.to_bits() >> 1) + (1023u64 << 51));
	for _ in 0..6 {
		r = 0.5 * (r + d / r);
	}
	let f = r as f32;
	// the nearest float: compare the neighbours' squares, exactly in double
	let best = |a: f32, b: f32| if ((a as f64) * (a as f64) - d).abs() <= ((b as f64) * (b as f64) - d).abs() { a } else { b };
	best(best(f, f32::from_bits(f.to_bits() - 1)), f32::from_bits(f.to_bits() + 1))
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;

	// a small generator, the same every run
	struct Rng(u64);
	impl Rng {
		fn next(&mut self) -> f32 {
			self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
			let e = ((self.0 >> 33) % 60) as i32 - 30;
			let m = ((self.0 >> 11) & 0x7fffff) as u32;
			let s = if self.0 & 1 == 1 { 0x8000_0000 } else { 0 };
			f32::from_bits(s | (((127 + e) as u32) << 23) | m)
		}
	}

	#[test]
	fn mul_add_is_fused_and_correctly_rounded() {
		let mut r = Rng(1);
		for _ in 0..1_000_000 {
			let (a, b, c) = (r.next(), r.next(), r.next());
			assert_eq!(mul_add(a, b, c).to_bits(), a.mul_add(b, c).to_bits(), "{a} {b} {c}");
			assert_eq!(soft_mul_add(a, b, c).to_bits(), a.mul_add(b, c).to_bits(), "{a} {b} {c}");
		}
		// the case double rounding gets wrong: 1 + 2^-24 + 2^-60 rounds up as a float
		let (a, b, c) = (1.0f32 + f32::EPSILON, 1.0f32, f32::from_bits(0x2380_0000)); // c = 2^-56
		assert_eq!(soft_mul_add(a, b, c).to_bits(), a.mul_add(b, c).to_bits());
	}

	#[test]
	fn sqrt_is_correctly_rounded() {
		let mut r = Rng(2);
		for _ in 0..1_000_000 {
			let x = r.next().abs();
			assert_eq!(sqrt(x).to_bits(), x.sqrt().to_bits(), "{x}");
			assert_eq!(soft_sqrt(x).to_bits(), x.sqrt().to_bits(), "{x}");
		}
		assert!(sqrt(-1.0).is_nan() && soft_sqrt(-1.0).is_nan());
		assert_eq!(sqrt(0.0), 0.0);
	}

	#[test]
	fn tan_is_within_its_error_to_max_hz() {
		let mut x = 0.0f32;
		while x <= 1.45 {
			assert!((tan(x) as f64 / (x as f64).tan() - 1.0).abs() < 1e-6 || x == 0.0, "tan({x}) = {}", tan(x));
			x += 1e-4;
		}
	}

	/// exp2 and fastpow2 within their errors of 2^p over [-126, 127] (negative p and the integers
	/// included), clamped outside it (no infinity, no NaN)
	#[test]
	fn exp2_and_fastpow2_hold_their_error_for_any_p() {
		let mut k = -126 * 1024;
		while k <= 127 * 1024 {
			let p = k as f32 / 1024.0;
			let t = (p as f64).exp2();
			assert!((exp2(p) as f64 / t - 1.0).abs() < 1.1e-7, "exp2({p}) = {}", exp2(p));
			assert!((fastpow2(p) as f64 / t - 1.0).abs() < 7.2e-5, "fastpow2({p}) = {}", fastpow2(p));
			k += 1;
		}
		for (p, want) in [(1e9f32, 127), (128.0, 127), (-1e9, -126), (f32::NAN, -126), (f32::INFINITY, 127)] {
			let t = (want as f64).exp2();
			assert!((exp2(p) as f64 / t - 1.0).abs() < 1.1e-7 && (fastpow2(p) as f64 / t - 1.0).abs() < 7.2e-5, "{p}");
		}
	}
}
