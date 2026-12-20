// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The effects' C ABI (component/include/awva_fx.h; feature `abi`): what the board's firmware and
//! the PC's C and C++ programs (the SDK, through awva-rs) call. The caller owns the three regions,
//! of the header's sizes and alignment (the crate's HOT_BYTES, ...); the calls' rules are the
//! crate's (Fx).
use crate::{Fx, HEROES, NPARAM, PARAMS};
use awva_component::abi::{NSC_MAX_HEROES, NscParam};
use core::ffi::{c_char, c_void};

/// awva_fx_desc: the parameters (nsc_param) and the heroes
#[repr(C)]
pub struct FxDesc {
	pub num_params: i32,
	pub params: *const NscParam,
	pub heroes: [*const c_char; NSC_MAX_HEROES],
}
// SAFETY: constant data
unsafe impl Sync for FxDesc {}

static DESC: FxDesc = FxDesc {
	num_params: NPARAM as i32,
	params: PARAMS.as_ptr(),
	heroes: {
		let mut h = [core::ptr::null(); NSC_MAX_HEROES];
		let mut i = 0;
		while i < HEROES.len() {
			h[i] = HEROES[i].as_ptr();
			i += 1;
		}
		h
	},
};

#[unsafe(no_mangle)]
pub extern "C" fn awva_fx_describe() -> *const FxDesc {
	&DESC
}

/// # Safety
/// the header's: hot, stream and bulk are regions of AWVA_FX_*_BYTES at AWVA_FX_ALIGN, the
/// effect's alone until the next init (any contents)
#[unsafe(no_mangle)]
pub unsafe extern "C" fn awva_fx_init(hot: *mut c_void, stream: *mut c_void, bulk: *mut c_void, sample_rate: i32) {
	// SAFETY: the caller's regions; a zero-filled Fx is valid, and init writes what it reads
	unsafe { (*hot.cast::<Fx>()).init(stream.cast(), bulk.cast(), sample_rate) }
}

/// # Safety
/// an initialized effect
#[unsafe(no_mangle)]
pub unsafe extern "C" fn awva_fx_reset(hot: *mut c_void) {
	// SAFETY: the caller's initialized effect
	unsafe { (*hot.cast::<Fx>()).reset() }
}

/// # Safety
/// an initialized effect; in, out_l and out_r AWVA_FX_BLOCK samples each, the outputs distinct
#[unsafe(no_mangle)]
pub unsafe extern "C" fn awva_fx_process(hot: *mut c_void, input: *const f32, out_l: *mut f32, out_r: *mut f32) {
	// SAFETY: the caller's effect and buffers
	unsafe { (*hot.cast::<Fx>()).process(&*input.cast(), &mut *out_l.cast(), &mut *out_r.cast()) }
}

/// # Safety
/// an initialized effect
#[unsafe(no_mangle)]
pub unsafe extern "C" fn awva_fx_set_param(hot: *mut c_void, index: i32, value: f32) -> i32 {
	// SAFETY: the caller's initialized effect
	usize::try_from(index).is_ok_and(|i| unsafe { (*hot.cast::<Fx>()).set_param(i, value) }) as i32
}

/// # Safety
/// an initialized effect
#[unsafe(no_mangle)]
pub unsafe extern "C" fn awva_fx_param(hot: *const c_void, index: i32) -> f32 {
	// SAFETY: the caller's initialized effect
	usize::try_from(index).map_or(0.0, |i| unsafe { (*hot.cast::<Fx>()).param(i) })
}

/// a panic on the board traps (udf), as a module's
#[cfg(feature = "board")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	// SAFETY: the permanently undefined instruction
	#[cfg(target_arch = "arm")]
	unsafe {
		core::arch::asm!("udf #0", options(noreturn))
	}
	#[cfg(not(target_arch = "arm"))]
	loop {}
}
