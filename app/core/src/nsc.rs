// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A component loaded from its shared library (nsc/load.h's nsc_load: the library opened, nsc_entry
// called, the magic and ABI checked). A library stays loaded for the process: an instance may play
// from it as long as the app runs, so a component is `'static`. The ABI's types are awva-component's
// (NSC_ABI 8), the component as a host has it awva-host's.
use awva_host::Component;
use awva_host::abi::{NSC_ABI, NscComponent};

/// why a library didn't load: nsc_load's -1, -2, -3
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
			LoadError::WrongAbi => format!("an awva component of another ABI (this app takes ABI {NSC_ABI})"),
		}
	}
}

/// a component library opened and checked (nsc_load); it stays loaded for the process
pub fn load(path: &std::path::Path) -> Result<Component, LoadError> {
	// SAFETY: an engine library: loading runs its initialisers, as any host's nsc_load does
	let lib = unsafe { open(path) }.map_err(|_| LoadError::NoLibrary)?;
	type Entry = unsafe extern "C" fn() -> *const NscComponent;
	// SAFETY: nsc_entry as nsc.h declares it
	let entry: Entry = *unsafe { lib.get::<Entry>(b"nsc_entry\0") }.map_err(|_| LoadError::NoEntry)?;
	// SAFETY: nsc_entry returns its component table, static data of the library (or NULL)
	let c = unsafe { entry().as_ref() }.and_then(Component::new).ok_or(LoadError::WrongAbi)?;
	std::mem::forget(lib); // (loaded for the process: the component is 'static)
	Ok(c)
}

#[cfg(unix)]
unsafe fn open(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
	use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
	// SAFETY: as load()'s
	unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }.map(Into::into)
}

#[cfg(windows)]
unsafe fn open(path: &std::path::Path) -> Result<libloading::Library, libloading::Error> {
	// SAFETY: as load()'s
	unsafe { libloading::Library::new(path) }
}
