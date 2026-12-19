// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The component ABI (awva's component/include/nsc/nsc.h, NSC_ABI 8), the host's side: the
// descriptor and the function table as the engine libraries export them, and loading one from
// its shared library (nsc/load.h's nsc_load: the library opened, nsc_entry called, the magic and
// ABI checked). A library stays loaded for the process: an instance may play from it as long as
// the app runs, so a component is `&'static`.
use std::ffi::{CStr, c_char, c_void};

pub const NSC_ABI: u32 = 8;
pub const NSC_MAGIC: u32 = 0x3143_534e; // "NSC1"
pub const NSC_BLOCK: usize = 32;
pub const NSC_MAX_HEROES: usize = 8;
pub const NSC_MODE_MONO: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
	pub sample_rate: i32,
	pub control_hz: i32,
	pub voices: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
	pub frame: i32,
	pub note_id: i32,
	pub words: [u32; 4],
}

#[repr(C)]
pub struct Param {
	pub id: u32,
	pub name: *const c_char,
	pub group: *const c_char,
	pub min: f32,
	pub max: f32,
	pub kind: i32,
	pub def: f32,
	pub label: *const c_char,
	pub hover: *const c_char,
	pub icon: *const c_char,
}

#[repr(C)]
pub struct Preset {
	pub name: *const c_char,
	pub heroes: [*const c_char; NSC_MAX_HEROES],
}

#[repr(C)]
pub struct Desc {
	pub magic: u32,
	pub abi: u32,
	pub id: *const c_char,
	pub uid: *const c_char,
	pub name: *const c_char,
	pub short_name: *const c_char,
	pub summary: *const c_char,
	pub version: *const c_char,
	pub schema_hash: u32,
	pub inputs: u32,
	pub channels: i32,
	pub colour: u32,
	pub max_voices: i32,
	pub cost: f32,
	pub tail_seconds: f32,
	pub min_rate: i32,
	pub max_rate: i32,
	pub hot_bytes: u32,
	pub stream_bytes: u32,
	pub bulk_bytes: u32,
	pub num_params: i32,
	pub num_presets: i32,
	pub params: *const Param,
	pub presets: *const Preset,
	pub heroes: [*const c_char; NSC_MAX_HEROES],
	pub max_events: i32,
	pub max_note_ids: i32,
	pub max_notes: i32,
	pub mono: i32,
}

#[repr(C)]
pub struct PresetReport {
	pub loaded: i32,
	pub exact: i32,
	pub clamped: i32,
	pub skipped: i32,
	pub missing: i32,
	pub error: *const c_char,
}

impl Default for PresetReport {
	fn default() -> Self {
		Self { loaded: 0, exact: 0, clamped: 0, skipped: 0, missing: 0, error: std::ptr::null() }
	}
}

type State = *mut c_void;
type CState = *const c_void;

#[repr(C)]
pub struct Component {
	pub desc: *const Desc,
	pub init: unsafe extern "C" fn(State, *mut c_void, *mut c_void, *const Config) -> i32,
	pub reset: unsafe extern "C" fn(State),
	pub mode: unsafe extern "C" fn(State, i32, i32) -> i32,
	pub process: unsafe extern "C" fn(State, i32, *const Event, i32, *const *mut f32),
	pub process_voices: *const c_void,
	pub active_voices: unsafe extern "C" fn(CState) -> i32,
	pub ended: unsafe extern "C" fn(State, *mut i32, i32) -> i32,
	pub voices: unsafe extern "C" fn(CState) -> i32,
	pub preset: unsafe extern "C" fn(CState) -> i32,
	pub set_preset: unsafe extern "C" fn(State, i32),
	pub param: unsafe extern "C" fn(CState, i32) -> f32,
	pub set_param: unsafe extern "C" fn(State, i32, f32) -> i32,
	pub param_index: unsafe extern "C" fn(u32) -> i32,
	pub load_preset: unsafe extern "C" fn(State, *const c_char, u32, *mut PresetReport) -> i32,
	pub save_preset: unsafe extern "C" fn(CState, *const c_char, *mut c_char, u32) -> u32,
	pub load_values: unsafe extern "C" fn(State, *const f32, i32) -> i32,
}

// SAFETY: a component's table and descriptor are immutable static data of its library, and its
// functions are safe to call from the threads nsc.h names (the host keeps to them)
unsafe impl Sync for Component {}
unsafe impl Send for Component {}

/// a C string of a descriptor as text ("" for NULL): only for a descriptor's strings (static data of
/// a library never unloaded)
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn cstr(p: *const c_char) -> &'static str {
	if p.is_null() {
		return "";
	}
	// SAFETY: the descriptors' strings are NUL-terminated static data of a library never unloaded
	unsafe { CStr::from_ptr(p) }.to_str().unwrap_or("")
}

impl Component {
	pub fn desc(&self) -> &'static Desc {
		// SAFETY: checked non-null at load; static data of the library
		unsafe { &*self.desc }
	}
	pub fn params(&self) -> &'static [Param] {
		let d = self.desc();
		if d.params.is_null() || d.num_params <= 0 {
			return &[];
		}
		// SAFETY: num_params entries, static
		unsafe { std::slice::from_raw_parts(d.params, d.num_params as usize) }
	}
	pub fn presets(&self) -> &'static [Preset] {
		let d = self.desc();
		if d.presets.is_null() || d.num_presets <= 0 {
			return &[];
		}
		// SAFETY: num_presets entries, static
		unsafe { std::slice::from_raw_parts(d.presets, d.num_presets as usize) }
	}
	pub fn id(&self) -> &'static str {
		cstr(self.desc().id)
	}
	pub fn name(&self) -> &'static str {
		cstr(self.desc().name)
	}
	pub fn version(&self) -> &'static str {
		cstr(self.desc().version)
	}
	pub fn summary(&self) -> &'static str {
		cstr(self.desc().summary)
	}
	/// the number of parameters
	pub fn num_params(&self) -> i32 {
		self.desc().num_params
	}
}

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
pub fn load(path: &std::path::Path) -> Result<&'static Component, LoadError> {
	// SAFETY: an engine library: loading runs its initialisers, as any host's nsc_load does
	let lib = unsafe { open(path) }.map_err(|_| LoadError::NoLibrary)?;
	type Entry = unsafe extern "C" fn() -> *const Component;
	// SAFETY: nsc_entry as nsc.h declares it
	let entry: Entry = match unsafe { lib.get::<Entry>(b"nsc_entry\0") } {
		Ok(f) => *f,
		Err(_) => return Err(LoadError::NoEntry),
	};
	// SAFETY: nsc_entry returns its component table, static data of the library
	let c = unsafe { entry() };
	// SAFETY: checked for NULL before each dereference
	let ok = !c.is_null() && unsafe { !(*c).desc.is_null() && (*(*c).desc).magic == NSC_MAGIC && (*(*c).desc).abi == NSC_ABI };
	if !ok {
		return Err(LoadError::WrongAbi);
	}
	std::mem::forget(lib); // (loaded for the process: the component is 'static)
	// SAFETY: checked above; the library is never unloaded
	Ok(unsafe { &*c })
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
