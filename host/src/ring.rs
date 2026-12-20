// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A single-producer single-consumer ring of T between two threads: one pushes, one pops, nothing
//! allocated or locked after it is made (an audio thread may be either side).
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Ring<T> {
	buf: Box<[UnsafeCell<MaybeUninit<T>>]>,
	w: AtomicUsize,
	r: AtomicUsize,
}

// SAFETY: one producer and one consumer; a slot is written before the release of w and read after
// its acquire, and freed by the consumer's release of r before the producer reuses it
unsafe impl<T: Send> Sync for Ring<T> {}
// SAFETY: as Sync
unsafe impl<T: Send> Send for Ring<T> {}

impl<T> Ring<T> {
	/// a ring of n places (a power of 2)
	pub fn new(n: usize) -> Self {
		assert!(n.is_power_of_two());
		Self { buf: (0..n).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect(), w: AtomicUsize::new(0), r: AtomicUsize::new(0) }
	}
	/// the producer's: Err(v) when full
	pub fn push(&self, v: T) -> Result<(), T> {
		let n = self.buf.len();
		let w = self.w.load(Ordering::Relaxed);
		if w.wrapping_sub(self.r.load(Ordering::Acquire)) == n {
			return Err(v);
		}
		// SAFETY: the slot is free (the consumer released it), only the producer writes it
		unsafe { (*self.buf[w & (n - 1)].get()).write(v) };
		self.w.store(w.wrapping_add(1), Ordering::Release);
		Ok(())
	}
	/// the consumer's
	pub fn pop(&self) -> Option<T> {
		let n = self.buf.len();
		let r = self.r.load(Ordering::Relaxed);
		if r == self.w.load(Ordering::Acquire) {
			return None;
		}
		// SAFETY: the slot was written (the producer released it), only the consumer reads it, once
		let v = unsafe { (*self.buf[r & (n - 1)].get()).assume_init_read() };
		self.r.store(r.wrapping_add(1), Ordering::Release);
		Some(v)
	}
}

impl<T> Drop for Ring<T> {
	fn drop(&mut self) {
		while self.pop().is_some() {}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_ring_keeps_order_and_bounds() {
		let r = Ring::new(4);
		for i in 0..4 {
			assert!(r.push(i).is_ok());
		}
		assert_eq!(r.push(9), Err(9));
		assert_eq!(r.pop(), Some(0));
		assert!(r.push(4).is_ok());
		assert_eq!((1..=4).map(|_| r.pop().expect("one")).collect::<Vec<_>>(), [1, 2, 3, 4]);
		assert_eq!(r.pop(), None);
	}
}
