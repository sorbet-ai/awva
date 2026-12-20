// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A component's region placed by a check as a host places it (nsc.h: 64-byte aligned), between
//! guards of a known pattern: a byte the component writes outside the region shows in them. The
//! component keeps pointers into a region (its state's, the stream and bulk it holds from init()),
//! so its memory is reached only through one raw pointer, never through a Rust reference that
//! would outlive one of the component's writes.
use std::ffi::c_void;

const GUARD: usize = 1024;
const PATTERN: u8 = 0xa5;

/// One region inside its guards, zero-filled
pub struct Guarded {
	mem: *mut [u8],
	at: usize, // where the region starts in mem (64-byte aligned)
	size: usize,
}

impl Guarded {
	pub fn new(size: u32) -> Guarded {
		let size = size as usize;
		let mem = Box::into_raw(vec![PATTERN; size + 2 * GUARD + 64].into_boxed_slice());
		let base = mem.cast::<u8>() as usize + GUARD;
		let at = GUARD + (64 - base % 64) % 64;
		// SAFETY: at + size is inside mem (its 2 GUARD + 64 bytes beyond size)
		unsafe { std::ptr::write_bytes(mem.cast::<u8>().add(at), 0, size) };
		Guarded { mem, at, size }
	}
	/// the region, for the component's calls
	pub fn ptr(&self) -> *mut c_void {
		// SAFETY: at is inside mem
		unsafe { self.mem.cast::<u8>().add(self.at).cast() }
	}
	/// the region's bytes, while no call of the component runs
	pub fn bytes(&mut self) -> &mut [u8] {
		// SAFETY: at .. at + size is inside mem; &mut self: no other reference to it now
		unsafe { std::slice::from_raw_parts_mut(self.mem.cast::<u8>().add(self.at), self.size) }
	}
	/// nothing written outside the region
	pub fn intact(&self) -> bool {
		// SAFETY: mem is live; no call of the component runs while the guards are read
		let mem = unsafe { &*self.mem };
		mem[..self.at].iter().chain(&mem[self.at + self.size..]).all(|&b| b == PATTERN)
	}
}

impl Drop for Guarded {
	fn drop(&mut self) {
		// SAFETY: made by Box::into_raw in new(), dropped once
		drop(unsafe { Box::from_raw(self.mem) });
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn aligned_zeroed_and_a_write_outside_shows() {
		let mut g = Guarded::new(100);
		assert_eq!(g.ptr() as usize % 64, 0);
		assert!(g.bytes().iter().all(|&b| b == 0) && g.intact());
		g.bytes()[99] = 1;
		assert!(g.intact());
		// SAFETY: one byte past the region, inside the guard
		unsafe { *g.ptr().cast::<u8>().add(100) = 0 };
		assert!(!g.intact());
	}
}
