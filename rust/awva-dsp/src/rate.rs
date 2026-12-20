// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What a sample rate allows an engine: the highest frequency a filter or a mode may be set to
//! (max_hz), and the top of a band of modes, made in Hz at 48 kHz and brought under it at the low
//! rates (BandTop). An engine's own caps in Hz stay as they are where the rate allows them: at
//! 44.1 kHz and up these rules give the same numbers, at 48 kHz the same bits.
use crate::math::{clamp, fmin};

/// the highest frequency a filter is set to, or a mode turns at, at sample rate `sr`: 0.45 of it.
/// There the prewarped tangent (math::tan, svf_pade: a pole at a quarter turn, sr / 2) and a mode's
/// rotation by quarter turns are still accurate and stable.
#[inline(always)]
pub fn max_hz(sr: f32) -> f32 {
	0.45 * sr
}

/// The top of a band of modes: a mode at f Hz sounds fully below `lo`, not from `hi`, linearly
/// between. Made in Hz at 48 kHz; where max_hz is lower, both ends come down in proportion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BandTop {
	hi: f32,
	k: f32,
}

impl BandTop {
	pub fn new(lo: f32, hi: f32, sr: f32) -> BandTop {
		let top = fmin(hi, max_hz(sr));
		BandTop { hi: top, k: 1.0 / (top - lo * (top / hi)) }
	}
	/// a mode at f Hz: its level, 0 ..= 1
	#[inline(always)]
	pub fn level(&self, f: f32) -> f32 {
		clamp((self.hi - f) * self.k, 0.0, 1.0)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_band_top_is_its_own_at_48_khz_and_under_max_hz_below() {
		let b = BandTop::new(14000.0, 19000.0, 48000.0);
		for f in [0.0f32, 13999.0, 14000.0, 16500.0, 18999.0, 19000.0, 30000.0] {
			// (the bits of the engines' constant fade)
			assert_eq!(b.level(f).to_bits(), clamp((19000.0 - f) * (1.0 / (19000.0 - 14000.0)), 0.0, 1.0).to_bits(), "{f}");
		}
		for sr in [11025.0f32, 22050.0, 24000.0] {
			let b = BandTop::new(14000.0, 19000.0, sr);
			assert_eq!(b.level(max_hz(sr)), 0.0, "{sr}");
			assert_eq!(b.level(14000.0 / 19000.0 * max_hz(sr) * 0.999), 1.0, "{sr}");
		}
	}
}
