// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Every engine in Rust for the PC in one static library: a program that links several engines
//! (the SDK's registry, a host) has one copy of core. Each engine crate exports its components'
//! tables (awva_<name>_full, awva_<name>_package, awva_<name>_embedded); component/CMakeLists.txt
//! gives each component library its nsc_entry. The master effects' C ABI (awva_fx_*,
//! component/include/awva_fx.h) is here too: the SDK's Effect.
#![no_std]

pub use awva_accordion;
pub use awva_bowed;
pub use awva_brass;
pub use awva_clarinet;
pub use awva_ep;
pub use awva_fx;
pub use awva_modal;
pub use awva_reed;
pub use awva_sine;
pub use awva_va;
pub use awva_wind;

/// A panic aborts the program (panic = "abort"; the engines have no panicking path in their calls)
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
	// SAFETY: the trap instruction
	#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
	unsafe {
		core::arch::asm!("ud2", options(noreturn))
	}
	// SAFETY: the trap instruction
	#[cfg(target_arch = "aarch64")]
	unsafe {
		core::arch::asm!("brk #0x1", options(noreturn))
	}
	#[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")))]
	loop {}
}

/// The unwinder's personality, which a precompiled core and compiler_builtins name in their unwind
/// tables on some targets (Linux's DW.ref): never called, nothing unwinds (panic = "abort")
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
