// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// ioquay's C API (../third_party/ioquay/include: ioquay.h, ioquay_midi.h, ioquay_util.h; with the
// feature "testing", ioquay_test.h too), as bindgen declares it from those headers at build time
// (build.rs): the structs, functions and numbers are ioquay's own, never written here. Its numbers
// (#define) are i32, as its functions take them; its callback types are Options.

mod sys {
	#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, clippy::all)]
	include!(concat!(env!("OUT_DIR"), "/ioquay.rs"));
}
pub use sys::*;

use std::ffi::c_char;

/// a fixed C string field as text (up to its NUL)
pub fn text(f: &[c_char]) -> String {
	let bytes: Vec<u8> = f.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
	String::from_utf8_lossy(&bytes).into_owned()
}

/// text into a fixed C string field, cut to fit, NUL-terminated (snprintf's "%s")
pub fn set_text(f: &mut [c_char], s: &str) {
	let n = s.len().min(f.len().saturating_sub(1));
	for (d, b) in f.iter_mut().zip(s.as_bytes()[..n].iter()) {
		*d = *b as c_char;
	}
	if let Some(z) = f.get_mut(n) {
		*z = 0;
	}
}
