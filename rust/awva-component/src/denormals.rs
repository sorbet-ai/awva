// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Subnormals flushed to zero for a scope (component/include/nsc/no_denormals.h): on x86-64 the
//! MXCSR's FTZ and DAZ, on AArch64 the FPCR's FZ; the host's mode restored when the scope ends.
//! 32-bit Arm keeps its mode (the board's arithmetic is what it is).

pub struct ScopedNoDenormals {
	#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
	flush: bool,
	#[cfg(target_arch = "x86_64")]
	saved: u32,
	#[cfg(target_arch = "aarch64")]
	saved: u64,
}

#[cfg(target_arch = "x86_64")]
const FTZ_DAZ: u32 = 0x8000 | 0x0040;
#[cfg(target_arch = "aarch64")]
const FZ: u64 = 1 << 24;

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn get_csr() -> u32 {
	let mut csr: u32 = 0;
	// SAFETY: stores the MXCSR into a local
	unsafe { core::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack, preserves_flags)) };
	csr
}
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn set_csr(csr: u32) {
	// SAFETY: loads the MXCSR from a local (only the flush bits differ from the host's)
	unsafe { core::arch::asm!("ldmxcsr [{}]", in(reg) &csr, options(nostack, preserves_flags)) };
}

impl ScopedNoDenormals {
	/// flush: false leaves the host's mode as it is (NSC_MODE_KEEP_DENORMALS)
	#[inline]
	pub fn new(flush: bool) -> Self {
		#[cfg(target_arch = "x86_64")]
		{
			let saved = if flush { get_csr() } else { 0 };
			if flush {
				set_csr(saved | FTZ_DAZ);
			}
			ScopedNoDenormals { flush, saved }
		}
		#[cfg(target_arch = "aarch64")]
		{
			let mut saved: u64 = 0;
			if flush {
				// SAFETY: reads and writes the FPCR (only FZ changes). Not `nomem`: the write is a
				// barrier the engine's loads and stores can't be moved across (as the MXCSR's is)
				unsafe {
					core::arch::asm!("mrs {0}, fpcr", out(reg) saved, options(nomem, nostack, preserves_flags));
					core::arch::asm!("msr fpcr, {0}", in(reg) saved | FZ, options(nostack, preserves_flags));
				}
			}
			ScopedNoDenormals { flush, saved }
		}
		#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
		{
			let _ = flush;
			ScopedNoDenormals {}
		}
	}
}

impl Drop for ScopedNoDenormals {
	#[inline]
	fn drop(&mut self) {
		#[cfg(target_arch = "x86_64")]
		if self.flush {
			set_csr(self.saved);
		}
		#[cfg(target_arch = "aarch64")]
		if self.flush {
			// SAFETY: the FPCR as it was (a barrier, as in new())
			unsafe { core::arch::asm!("msr fpcr, {0}", in(reg) self.saved, options(nostack, preserves_flags)) };
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
	fn flushes_then_restores() {
		let tiny = core::hint::black_box(f32::MIN_POSITIVE);
		let half = core::hint::black_box(0.5f32);
		assert!(tiny * half > 0.0);
		{
			let _s = ScopedNoDenormals::new(true);
			assert_eq!(core::hint::black_box(tiny) * core::hint::black_box(half), 0.0);
			{
				let _k = ScopedNoDenormals::new(false);
				assert_eq!(core::hint::black_box(tiny) * core::hint::black_box(half), 0.0);
			}
		}
		assert!(core::hint::black_box(tiny) * core::hint::black_box(half) > 0.0);
	}
}
