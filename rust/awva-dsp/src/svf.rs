// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engines' state-variable filter (dsp/include/awva/svf.h), in its trapezoidal
//! (topology-preserving transform) form: V. Zavalishin, "The Art of VA Filter Design" (2012),
//! chapter 4, and A. Simper, "Linear Trapezoidal Integrated State Variable Filter" (Cytomic, 2013),
//! whose update this follows.
//!
//! With the prewarped integrator gain g = tan(pi F / SR) and the damping k = 1/Q, one sample of
//! input v0 and integrator states ic1, ic2 is
//!   v1 = (ic1 + g (v0 - ic2)) / (1 + g (g + k)),   v2 = ic2 + g v1,
//!   ic1' = 2 v1 - ic1,   ic2' = 2 v2 - ic2.
//! With a = 1 / (1 + g (g + k)) the two outputs need no division per sample:
//!   v1 = a ic1 + g a (v0 - ic2),   v2 = ic2 + g a ic1 + g^2 a (v0 - ic2).
//! v2 is the lowpass, v1 the bandpass (gain Q at the centre; k v1 has unity gain), and
//! v0 - k v1 - v2 the highpass.

/// a, g a, g^2 a, k
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvfCoef {
	pub a: f32,
	pub ga: f32,
	pub g2a: f32,
	pub k: f32,
}

/// the coefficients from g and Q (svf.h svf_from_g)
#[inline(always)]
pub fn svf_from_g(g: f32, q: f32) -> SvfCoef {
	let k = 1.0 / q;
	let a = 1.0 / (1.0 + g * (g + k));
	SvfCoef { a, ga: g * a, g2a: g * g * a, k }
}

/// the coefficients for a centre (or corner) at hz, within 20 Hz .. rate::max_hz(sr), its g the
/// exact prewarp tan(pi hz / sr) (math::tan)
#[inline(always)]
pub fn svf_hz(hz: f32, sr: f32, q: f32) -> SvfCoef {
	svf_from_g(crate::math::tan(crate::math::clamp(hz, 20.0, crate::rate::max_hz(sr)) * core::f32::consts::PI / sr), q)
}

/// the coefficients from x = pi F / SR, with tan(x) as its [7/6] Pade approximant
///   tan x ~ x (135135 - 17325 x^2 + 378 x^4 - x^6) / (135135 - 62370 x^2 + 3150 x^4 - 28 x^6),
/// g = gN / D, and a, g a, g^2 a over one common denominator, so a modulated cutoff costs one
/// division per sample (svf.h svf_pade; k is left 0: the lowpass and the raw bandpass don't use it)
#[inline(always)]
pub fn svf_pade(x: f32, q: f32) -> SvfCoef {
	let x2 = x * x;
	let gn = x * (135135.0 + x2 * (-17325.0 + x2 * (378.0 - x2)));
	let d = 135135.0 + x2 * (-62370.0 + x2 * (3150.0 - 28.0 * x2));
	let qd = q * d;
	let r = 1.0 / (qd * d + gn * (gn * q + d));
	SvfCoef { a: qd * d * r, ga: gn * qd * r, g2a: gn * gn * q * r, k: 0.0 }
}

/// one sample (svf.h SVF_TICK): input v0, states s1, s2 (updated); (v1, v2): the bandpass and the
/// lowpass
#[inline(always)]
pub fn svf_tick(v0: f32, s1: &mut f32, s2: &mut f32, c: &SvfCoef) -> (f32, f32) {
	let e = v0 - *s2;
	let out1 = c.a * *s1 + c.ga * e;
	let out2 = *s2 + c.ga * *s1 + c.g2a * e;
	*s1 = 2.0 * out1 - *s1;
	*s2 = 2.0 * out2 - *s2;
	(out1, out2)
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;

	/// a centre lands where it is asked for at every rate, up to max_hz (tan0's [0, pi/4] put 4.63 kHz
	/// at 4.33 kHz at 11025 Hz), and no higher
	#[test]
	fn svf_hz_lands_on_its_frequency_up_to_max_hz() {
		for sr in [11025.0f32, 22050.0, 48000.0, 192000.0] {
			let g_of = |hz: f32| {
				let c = svf_hz(hz, sr, 0.7);
				c.ga / c.a // g
			};
			let mut hz = 20.0f32;
			while hz <= crate::rate::max_hz(sr) {
				let back = (g_of(hz) as f64).atan() * sr as f64 / core::f64::consts::PI;
				assert!((back / hz as f64 - 1.0).abs() < 1e-5, "{sr} Hz: {hz} lands at {back}");
				hz *= 1.05;
			}
			assert_eq!(g_of(0.49 * sr), g_of(crate::rate::max_hz(sr)), "{sr} Hz: capped at max_hz");
		}
	}
}
