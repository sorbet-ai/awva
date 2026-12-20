// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What any thread may read of a playing instance (nsc.h: the calls that take a const state:
//! active_voices, voices, preset, param, save_preset). The audio thread's calls publish here after
//! each change; the reads read only this, never the engine the audio thread is writing. Atomics of
//! 32 and 8 bits (lock-free on every target, the board's Cortex-M7 too: plain loads and stores).
//! A sequence count (a seqlock: odd while the audio thread writes) frames each change, so
//! snapshot() is always one moment's values, preset and heroes, never half of a preset change; the
//! audio thread never waits. (shim.h Published is the same in C++.)
use crate::abi::NSC_MAX_HEROES;
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use core::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, fence};

/// The published part of the hot region, of N values (the engine's parameters, then "output");
/// zeroed memory is a valid one: init() writes it all
#[repr(C)]
pub struct Published<const N: usize> {
	/// even: settled; odd: the audio thread is writing
	seq: AtomicU32,
	/// the parameters' values (f32 bits), the engine's, then "output"
	values: [AtomicU32; N],
	/// the factory preset (-1: none)
	preset: AtomicI32,
	voices: AtomicI32,
	active: AtomicI32,
	/// the heroes of the preset file loaded last, as parameter indices; -1: none from a file (the
	/// factory preset's, or the engine's)
	num_heroes: AtomicI32,
	heroes: [AtomicU8; NSC_MAX_HEROES],
}

/// One moment of what save_preset() writes
pub struct Snapshot<const N: usize> {
	pub values: [f32; N],
	pub preset: i32,
	/// None: no heroes from a file
	pub heroes: Option<([u8; NSC_MAX_HEROES], usize)>,
}

/// The audio thread writing (Published::write): the readers of a snapshot see every change made
/// through it, or none
pub struct Writing<'a, const N: usize>(&'a Published<N>);

impl<const N: usize> Writing<'_, N> {
	pub fn value(&self, i: usize, v: f32) {
		self.0.values[i].store(v.to_bits(), Relaxed);
	}
	pub fn preset(&self, p: i32) {
		self.0.preset.store(p, Relaxed);
	}
	pub fn voices(&self, n: i32) {
		self.0.voices.store(n, Relaxed);
	}
	/// the heroes of a preset file (parameter indices; at most NSC_MAX_HEROES), None: none from a file
	pub fn heroes(&self, h: Option<&[u8]>) {
		let Some(h) = h else {
			self.0.num_heroes.store(-1, Relaxed);
			return;
		};
		let n = h.len().min(NSC_MAX_HEROES);
		for (dst, &i) in self.0.heroes.iter().zip(&h[..n]) {
			dst.store(i, Relaxed);
		}
		self.0.num_heroes.store(n as i32, Relaxed);
	}
}

impl<const N: usize> Drop for Writing<'_, N> {
	fn drop(&mut self) {
		let s = self.0.seq.load(Relaxed);
		self.0.seq.store(s.wrapping_add(1), Release); // (even: settled)
	}
}

impl<const N: usize> Published<N> {
	/// the audio thread's change (its only writer): Writing's stores, then settled when it drops
	pub fn write(&self) -> Writing<'_, N> {
		let s = self.seq.load(Relaxed);
		self.seq.store(s.wrapping_add(1), Relaxed); // (odd: being written)
		fence(Release); // (a reader that sees a store below sees the odd count too)
		Writing(self)
	}
	/// the active voices, after a block (one value: no snapshot needs it)
	pub fn set_active(&self, n: i32) {
		self.active.store(n, Relaxed);
	}

	pub fn value(&self, i: usize) -> f32 {
		f32::from_bits(self.values[i].load(Relaxed))
	}
	pub fn preset(&self) -> i32 {
		self.preset.load(Relaxed)
	}
	pub fn voices(&self) -> i32 {
		self.voices.load(Relaxed)
	}
	pub fn active(&self) -> i32 {
		self.active.load(Relaxed)
	}
	/// every value, the preset and the heroes, all of one moment (read again while the audio thread
	/// was writing: a wait only as long as the audio thread's change in progress)
	pub fn snapshot(&self) -> Snapshot<N> {
		loop {
			let s0 = self.seq.load(Acquire);
			if s0 & 1 == 0 {
				let mut values = [0.0; N];
				for (v, a) in values.iter_mut().zip(&self.values) {
					*v = f32::from_bits(a.load(Relaxed));
				}
				let preset = self.preset.load(Relaxed);
				let nh = self.num_heroes.load(Relaxed);
				let mut h = [0u8; NSC_MAX_HEROES];
				for (d, a) in h.iter_mut().zip(&self.heroes) {
					*d = a.load(Relaxed);
				}
				fence(Acquire); // (the loads above before the count's second read)
				if self.seq.load(Relaxed) == s0 {
					let heroes = usize::try_from(nh).ok().map(|n| (h, n.min(NSC_MAX_HEROES)));
					return Snapshot { values, preset, heroes };
				}
			}
			core::hint::spin_loop();
		}
	}
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use std::sync::atomic::AtomicBool;

	const N: usize = 97;

	fn zeroed() -> std::boxed::Box<Published<N>> {
		// SAFETY: atomics of integers: zero is a value
		std::boxed::Box::new(unsafe { core::mem::zeroed() })
	}

	#[test]
	fn a_snapshot_is_one_change_or_the_other_never_half() {
		let p = zeroed();
		// two sounds: every value, the preset and the heroes differ
		let sound = |k: u32| {
			let w = p.write();
			for i in 0..N {
				w.value(i, (k % 2) as f32 + i as f32);
			}
			w.preset((k % 2) as i32);
			w.heroes(if k.is_multiple_of(2) { None } else { Some(&[1, 2, 3]) });
		};
		sound(0);
		let stop = AtomicBool::new(false);
		struct Stop<'a>(&'a AtomicBool); // (the writer stops when the reader is done, or failed)
		impl Drop for Stop<'_> {
			fn drop(&mut self) {
				self.0.store(true, Relaxed);
			}
		}
		std::thread::scope(|t| {
			t.spawn(|| {
				// the audio thread: the two in turn (a pause between: an audio thread changes the sound
				// now and then, and a reader can't finish while it writes without one)
				let mut k = 1u32;
				while !stop.load(Relaxed) {
					sound(k);
					k = k.wrapping_add(1);
					std::thread::yield_now();
				}
			});
			let _stop = Stop(&stop);
			for _ in 0..5_000 {
				let s = p.snapshot();
				let a = s.values[0];
				assert!(a == 0.0 || a == 1.0);
				for (i, &v) in s.values.iter().enumerate() {
					assert_eq!(v, a + i as f32, "value {i} of another moment");
				}
				assert_eq!(s.preset, a as i32);
				assert_eq!(s.heroes.map(|(h, n)| h[..n].to_vec()), (a == 1.0).then(|| std::vec![1, 2, 3]));
			}
		});
	}
}
