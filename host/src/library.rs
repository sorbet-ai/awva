// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A shared library opened for the process, and a component from one (nsc.h's nsc_entry, as nsc/load.h's
//! nsc_load: the library opened, nsc_entry called, the magic and the ABI checked). A library is
//! never closed: what it holds (a component, a plugin's entry) is `'static`.
use std::ffi::{CString, c_void};
use std::path::Path;

use awva_component::abi::{NSC_ABI, NscComponent};

use crate::Component;

/// A shared library, open for the rest of the process
#[derive(Clone, Copy)]
pub struct Library(*mut c_void);

// SAFETY: a library's handle, never closed; the OS's calls on it are thread-safe
unsafe impl Send for Library {}
// SAFETY: as Send
unsafe impl Sync for Library {}

impl Library {
	/// the library at path, its initialisers run (the symbols it needs resolved now, its own kept to
	/// itself); None: it doesn't load (missing, or built for another system)
	///
	/// # Safety
	/// Loading a library runs its initialisers: the caller trusts it as any host trusts a plugin
	pub unsafe fn open(path: &Path) -> Option<Library> {
		// SAFETY: as the caller's
		let h = unsafe { os::open(path) };
		(!h.is_null()).then_some(Library(h))
	}
	/// the address of an exported symbol; None: the library has none of that name
	pub fn symbol(&self, name: &str) -> Option<*mut c_void> {
		let name = CString::new(name).ok()?;
		// SAFETY: an open library's handle, a NUL-terminated name
		let p = unsafe { os::symbol(self.0, &name) };
		(!p.is_null()).then_some(p)
	}
}

/// why a library gave no component: nsc_load's -1, -2, -3
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
	NoLibrary,
	NoEntry,
	WrongAbi,
}

impl LoadError {
	pub fn text(self) -> String {
		match self {
			LoadError::NoLibrary => "the library doesn't load (missing, or built for another system)".into(),
			LoadError::NoEntry => "not an awva component (no nsc_entry)".into(),
			LoadError::WrongAbi => format!("an awva component of another ABI (this host takes ABI {NSC_ABI})"),
		}
	}
}

impl Library {
	/// the library's component (nsc_entry's), checked
	pub fn component(&self) -> Result<Component, LoadError> {
		let entry = self.symbol("nsc_entry").ok_or(LoadError::NoEntry)?;
		type Entry = unsafe extern "C" fn() -> *const NscComponent;
		// SAFETY: nsc_entry as nsc.h declares it
		let entry: Entry = unsafe { std::mem::transmute::<*mut c_void, Entry>(entry) };
		// SAFETY: nsc_entry returns its component table, static data of the library (or NULL)
		unsafe { entry().as_ref() }.and_then(Component::new).ok_or(LoadError::WrongAbi)
	}
}

/// the component of a component library (nsc_entry's), checked; the library stays loaded
pub fn load(path: &Path) -> Result<Component, LoadError> {
	// SAFETY: an engine library: loading runs its initialisers, as any host's nsc_load does
	unsafe { Library::open(path) }.ok_or(LoadError::NoLibrary)?.component()
}

#[cfg(unix)]
mod os {
	use std::ffi::{CStr, CString, c_char, c_int, c_void};
	use std::os::unix::ffi::OsStrExt;
	use std::path::Path;

	const RTLD_NOW: c_int = 2;
	#[cfg(target_os = "macos")]
	const RTLD_LOCAL: c_int = 4;
	#[cfg(not(target_os = "macos"))]
	const RTLD_LOCAL: c_int = 0;

	#[cfg_attr(target_os = "linux", link(name = "dl"))]
	unsafe extern "C" {
		fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
		fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
	}

	pub unsafe fn open(path: &Path) -> *mut c_void {
		let Ok(p) = CString::new(path.as_os_str().as_bytes()) else { return std::ptr::null_mut() };
		// SAFETY: a NUL-terminated path (the caller's safety: the initialisers)
		unsafe { dlopen(p.as_ptr(), RTLD_NOW | RTLD_LOCAL) }
	}
	pub unsafe fn symbol(h: *mut c_void, name: &CStr) -> *mut c_void {
		// SAFETY: an open library's handle
		unsafe { dlsym(h, name.as_ptr()) }
	}
}

#[cfg(windows)]
mod os {
	use std::ffi::{CStr, c_char, c_void};
	use std::os::windows::ffi::OsStrExt;
	use std::path::Path;

	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn LoadLibraryW(path: *const u16) -> *mut c_void;
		fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
	}

	pub unsafe fn open(path: &Path) -> *mut c_void {
		let p: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
		// SAFETY: a NUL-terminated wide path (the caller's safety: the initialisers)
		unsafe { LoadLibraryW(p.as_ptr()) }
	}
	pub unsafe fn symbol(h: *mut c_void, name: &CStr) -> *mut c_void {
		// SAFETY: an open module's handle
		unsafe { GetProcAddress(h, name.as_ptr()) }
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_missing_library_and_one_without_the_entry_are_refused() {
		assert_eq!(load(Path::new("no such library")).err(), Some(LoadError::NoLibrary));
		// (this program's C library: a library, but no component)
		#[cfg(target_os = "linux")]
		let libc = "libc.so.6";
		#[cfg(target_os = "macos")]
		let libc = "/usr/lib/libSystem.B.dylib";
		#[cfg(windows)]
		let libc = "kernel32.dll";
		assert_eq!(load(Path::new(libc)).err(), Some(LoadError::NoEntry));
		// SAFETY: the system's own library
		let lib = unsafe { Library::open(Path::new(libc)) }.expect("the C library");
		assert!(lib.symbol("no_such_symbol").is_none());
	}
}
