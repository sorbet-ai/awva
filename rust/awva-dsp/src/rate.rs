// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What a sample rate allows an engine: the highest frequency a filter or a mode may be set to
//! (max_hz), and the top of a band of modes, made in Hz at 48 kHz and brought under it at the low
//! rates (BandTop); a delay line's memory (delay_len) and its longest delay (delay_max) at a rate.
//! An engine's own caps in Hz stay as they are where the rate allows them: at 44.1 kHz and up
//! these rules give the same numbers, at 48 kHz the same bits.
use crate::math::{clamp, fmin};

/// The highest sample rate an engine's delay lines hold their longest delay at: twice 48 kHz on a
/// PC, whose regions an embedded host's memory still takes (bowed's strings: 200 KB of fast RAM,
/// awva_sdk's example profile 256 KB); the board's 48 kHz in a board module (feature "board"),
/// whose memory is the board's. Above it the longest delays are cut to the memory (at 192 kHz on a
/// PC: a period of 4096 samples at most, notes down to about 30).
pub const DELAY_RATE: i32 = if cfg!(feature = "board") { 48_000 } else { 96_000 };

/// a delay line made as `len48` samples at 48 kHz (a power of two): its memory, at DELAY_RATE
/// (still a power of two)
pub const fn delay_len(len48: usize) -> usize {
	const K: usize = (DELAY_RATE / 48_000) as usize;
	const _: () = assert!(K * 48_000 == DELAY_RATE as usize && K.is_power_of_two());
	len48 * K
}

/// the longest delay a line made as `len48` samples at 48 kHz, less `margin`, allows at the rate
/// `x48` times 48 kHz: the same time as at 48 kHz, within its memory (delay_len)
#[inline(always)]
pub fn delay_max(len48: usize, margin: usize, x48: f32) -> f32 {
	fmin((len48 - margin) as f32 * x48, (delay_len(len48) - margin) as f32)
}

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
