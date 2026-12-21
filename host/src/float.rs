// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Floats as awva's C++ has them: std::min, std::max and std::clamp, the comparisons as they are
//! written (a NaN goes through as they leave it, unlike f32::min's); and an f32 in an atomic, for
//! the values one thread gives another.
use std::sync::atomic::{AtomicU32, Ordering};

/// std::min: b if b < a, else a
#[inline]
pub fn min<T: PartialOrd>(a: T, b: T) -> T {
	if b < a { b } else { a }
}
/// std::max: b if a < b, else a
#[inline]
pub fn max<T: PartialOrd>(a: T, b: T) -> T {
	if a < b { b } else { a }
}
/// std::clamp: lo if v < lo, hi if hi < v, else v
#[inline]
pub fn clamp<T: PartialOrd>(v: T, lo: T, hi: T) -> T {
	if v < lo {
		lo
	} else if hi < v {
		hi
	} else {
		v
	}
}

/// An f32 in an atomic (its bits): stored with Release, loaded with Acquire
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
	pub const fn new(v: f32) -> Self {
		Self(AtomicU32::new(v.to_bits()))
	}
	pub fn load(&self) -> f32 {
		f32::from_bits(self.0.load(Ordering::Acquire))
	}
	pub fn store(&self, v: f32) {
		self.0.store(v.to_bits(), Ordering::Release)
	}
	/// v stored, the value it had returned
	pub fn swap(&self, v: f32) -> f32 {
		f32::from_bits(self.0.swap(v.to_bits(), Ordering::AcqRel))
	}
	/// new stored if it is current (bit for bit); Ok: the value it had, Err: the value it has
	pub fn compare_exchange(&self, current: f32, new: f32) -> Result<f32, f32> {
		self.0
			.compare_exchange(current.to_bits(), new.to_bits(), Ordering::AcqRel, Ordering::Acquire)
			.map(f32::from_bits)
			.map_err(f32::from_bits)
	}
	/// the larger of it and v
	pub fn max(&self, v: f32) {
		let _ = self.0.try_update(Ordering::AcqRel, Ordering::Acquire, |c| (v > f32::from_bits(c)).then_some(v.to_bits()));
	}
	/// the smaller of it and v
	pub fn min(&self, v: f32) {
		let _ = self.0.try_update(Ordering::AcqRel, Ordering::Acquire, |c| (v < f32::from_bits(c)).then_some(v.to_bits()));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn as_cpp_compares_and_an_atomic_keeps_its_bits() {
		assert!(min(f32::NAN, 1.0).is_nan() && min(1.0, f32::NAN) == 1.0, "std::min's NaN");
		assert!(max(f32::NAN, 1.0).is_nan() && max(1.0, f32::NAN) == 1.0, "std::max's NaN");
		assert!(clamp(f32::NAN, -1.0, 1.0).is_nan() && clamp(2.0, -1.0, 1.0) == 1.0 && clamp(-0.5f64, 0.0, 1.0) == 0.0);
		let a = AtomicF32::new(f32::NAN);
		assert!(a.load().is_nan());
		a.store(-0.0);
		assert_eq!(a.swap(2.0).to_bits(), (-0.0f32).to_bits());
		assert_eq!(a.compare_exchange(1.0, 4.0), Err(2.0));
		assert_eq!(a.compare_exchange(2.0, 2.0), Ok(2.0));
		a.max(1.0);
		a.min(3.0);
		assert_eq!(a.load(), 2.0);
		a.max(5.0);
		a.min(-1.0);
		assert_eq!(a.load(), -1.0);
	}
}
