// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A single-producer single-consumer ring of T between two threads, nothing allocated or locked
//! after it is made (an audio thread may be either end). Single-producer single-consumer by its
//! types: new() makes the two ends, each one thread's at a time (`&mut` to push or pop, neither
//! Clone), so two threads can't push at once:
//! ```compile_fail,E0499
//! let (mut tx, _rx) = awva_host::ring::new::<i32>(4);
//! std::thread::scope(|s| {
//!     s.spawn(|| tx.push(1));
//!     s.spawn(|| tx.push(2));
//! });
//! ```
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Ring<T> {
	buf: Box<[UnsafeCell<MaybeUninit<T>>]>,
	w: AtomicUsize,
	r: AtomicUsize,
}

// SAFETY: one Producer and one Consumer (new() makes one of each, neither Clone, each `&mut` to
// use): a slot is written before the release of w and read after its acquire, and freed by the
// consumer's release of r before the producer reuses it
unsafe impl<T: Send> Sync for Ring<T> {}
// SAFETY: as Sync
unsafe impl<T: Send> Send for Ring<T> {}

/// The ring's pushing end
pub struct Producer<T>(Arc<Ring<T>>);
/// The ring's popping end
pub struct Consumer<T>(Arc<Ring<T>>);

/// a ring of n places (a power of 2): its two ends
pub fn new<T: Send>(n: usize) -> (Producer<T>, Consumer<T>) {
	assert!(n.is_power_of_two());
	let r = Arc::new(Ring {
		buf: (0..n).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect(),
		w: AtomicUsize::new(0),
		r: AtomicUsize::new(0),
	});
	(Producer(r.clone()), Consumer(r))
}

impl<T> Producer<T> {
	/// Err(v) when full
	pub fn push(&mut self, v: T) -> Result<(), T> {
		let q = &*self.0;
		let n = q.buf.len();
		let w = q.w.load(Ordering::Relaxed);
		if w.wrapping_sub(q.r.load(Ordering::Acquire)) == n {
			return Err(v);
		}
		// SAFETY: the slot is free (the consumer released it), only the producer writes it
		unsafe { (*q.buf[w & (n - 1)].get()).write(v) };
		q.w.store(w.wrapping_add(1), Ordering::Release);
		Ok(())
	}
}

impl<T> Consumer<T> {
	pub fn pop(&mut self) -> Option<T> {
		let q = &*self.0;
		let n = q.buf.len();
		let r = q.r.load(Ordering::Relaxed);
		if r == q.w.load(Ordering::Acquire) {
			return None;
		}
		// SAFETY: the slot was written (the producer released it), only the consumer reads it, once
		let v = unsafe { (*q.buf[r & (n - 1)].get()).assume_init_read() };
		q.r.store(r.wrapping_add(1), Ordering::Release);
		Some(v)
	}
}

impl<T> Drop for Ring<T> {
	fn drop(&mut self) {
		// (both ends gone: what was pushed and not popped)
		let n = self.buf.len();
		let (mut r, w) = (*self.r.get_mut(), *self.w.get_mut());
		while r != w {
			// SAFETY: a slot written and not read
			unsafe { self.buf[r & (n - 1)].get_mut().assume_init_drop() };
			r = r.wrapping_add(1);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_ring_keeps_order_and_bounds() {
		let (mut tx, mut rx) = new(4);
		for i in 0..4 {
			assert!(tx.push(i).is_ok());
		}
		assert_eq!(tx.push(9), Err(9));
		assert_eq!(rx.pop(), Some(0));
		assert!(tx.push(4).is_ok());
		assert_eq!((1..=4).map(|_| rx.pop().expect("one")).collect::<Vec<_>>(), [1, 2, 3, 4]);
		assert_eq!(rx.pop(), None);
	}

	#[test]
	fn the_ends_work_from_two_threads_and_what_is_left_is_dropped() {
		let (mut tx, mut rx) = new::<Box<u64>>(64);
		let pushed = std::thread::spawn(move || {
			for i in 0..10_000u64 {
				let mut v = Box::new(i);
				while let Err(back) = tx.push(v) {
					v = back;
					std::thread::yield_now();
				}
			}
			tx
		});
		let mut next = 0;
		while next < 9_990 {
			if let Some(v) = rx.pop() {
				assert_eq!(*v, next);
				next += 1;
			}
		}
		let tx = pushed.join().expect("pushed");
		drop((tx, rx)); // (ten left in the ring: freed)
	}
}
