// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engines a program reaches: awva's, linked in (every rust/engines/<name>: the test
//! `every_engine_crate_is_linked` holds the list to the folder), and any other as its component
//! library (nsc.h's nsc_entry: an engine of another project, built by awva_add_component). Each is
//! an nsc_component; a program plays it through awva-host. What the conformance checks allow it
//! comes with it: a linked engine's table, or the library's export awva_conformance() (engine.h's
//! Conformance, as awva_add_component builds it).
use std::path::Path;

use awva_component::abi::NscComponent;
use awva_component::conformance::CConformance;
use awva_host::{Component, Library, LoadError};

/// An engine linked in: its component's profiles and what the conformance checks allow it
pub struct Linked {
	pub name: &'static str,
	/// a PC's component: the MIDI side, the preset files
	pub full: &'static NscComponent,
	/// an embedded host's (a board module's): no MIDI side, no preset files
	pub embedded: &'static NscComponent,
	/// what the conformance checks allow it (not part of the ABI: a host never needs it)
	pub conformance: &'static CConformance,
}

impl Linked {
	pub fn component(&self) -> Component {
		Component::new(self.full).expect("a linked engine's component is this ABI's")
	}
}

macro_rules! linked {
	($($name:literal $krate:ident $full:ident $embedded:ident $conformance:ident;)*) => {
		/// awva's engines, by name
		pub static LINKED: &[Linked] = &[$(Linked {
			name: $name,
			full: &$krate::$full,
			embedded: &$krate::$embedded,
			conformance: &$krate::$conformance,
		}),*];
	};
}
linked! {
	"accordion" awva_accordion awva_accordion_full awva_accordion_embedded awva_accordion_conformance;
	"bowed" awva_bowed awva_bowed_full awva_bowed_embedded awva_bowed_conformance;
	"brass" awva_brass awva_brass_full awva_brass_embedded awva_brass_conformance;
	"clarinet" awva_clarinet awva_clarinet_full awva_clarinet_embedded awva_clarinet_conformance;
	"ep" awva_ep awva_ep_full awva_ep_embedded awva_ep_conformance;
	"modal" awva_modal awva_modal_full awva_modal_embedded awva_modal_conformance;
	"reed" awva_reed awva_reed_full awva_reed_embedded awva_reed_conformance;
	"sine" awva_sine awva_sine_full awva_sine_embedded awva_sine_conformance;
	"va" awva_va awva_va_full awva_va_embedded awva_va_conformance;
	"wind" awva_wind awva_wind_full awva_wind_embedded awva_wind_conformance;
}

/// an engine linked in, by name
pub fn linked(name: &str) -> Option<&'static Linked> {
	LINKED.iter().find(|e| e.name == name)
}

/// An engine as a program takes it: a linked engine's name, or a component library's path
pub struct Engine {
	/// its component: a linked engine's PC component (full), else the library's
	pub c: Component,
	/// where it is: a linked engine's crate (rust/engines/<name>), else the library's path
	pub source: String,
	pub linked: Option<&'static Linked>,
	/// what the conformance checks allow it (None: a library without awva_conformance())
	pub conformance: Option<&'static CConformance>,
}

/// the engine `name_or_path` names: a path (it has a folder, or the OS's library suffix) is a
/// component library, loaded; anything else a linked engine's name. Err: why there is none
pub fn engine(name_or_path: &str) -> Result<Engine, String> {
	let is_path = name_or_path.contains(['/', '\\']) || name_or_path.ends_with(std::env::consts::DLL_SUFFIX);
	if is_path {
		let why = |e: LoadError| format!("the component library {name_or_path}: {e}");
		// SAFETY: an engine library: loading runs its initialisers, as any host's nsc_load does
		let lib = unsafe { Library::open(Path::new(name_or_path)) }.ok_or(LoadError::NoLibrary).map_err(why)?;
		let c = match lib.component() {
			Ok(c) => c,
			Err(e) => {
				// SAFETY: refused: nothing of it is used (nsc_load closes it too)
				unsafe { lib.close() };
				return Err(why(e));
			}
		};
		let source = std::path::absolute(name_or_path).map_or_else(|_| name_or_path.to_string(), |p| p.display().to_string());
		return Ok(Engine { c, source, linked: None, conformance: library_conformance(lib) });
	}
	let e = linked(name_or_path).ok_or_else(|| {
		let known: Vec<&str> = LINKED.iter().map(|e| e.name).collect();
		format!("no engine \"{name_or_path}\" in this program (there are: {}; or a component library's path)", known.join(", "))
	})?;
	Ok(Engine { c: e.component(), source: format!("rust/engines/{}", e.name), linked: Some(e), conformance: Some(e.conformance) })
}

/// a library's awva_conformance(): engine.h's Conformance, constant data of the library
fn library_conformance(lib: Library) -> Option<&'static CConformance> {
	type Export = unsafe extern "C" fn() -> *const CConformance;
	let f = lib.symbol("awva_conformance")?;
	// SAFETY: awva_conformance as awva_add_component defines it (component/CMakeLists.txt)
	let f: Export = unsafe { std::mem::transmute::<*mut std::ffi::c_void, Export>(f) };
	// SAFETY: it returns its table, static data of the library (which is never unloaded)
	unsafe { f().as_ref() }
}

/// preset `number_or_name` of a component ("5", "pad"): None if there is none
pub fn find_preset(c: Component, number_or_name: &str) -> Option<i32> {
	let n = c.presets().len();
	if let Ok(i) = number_or_name.parse::<usize>() {
		return (i < n).then_some(i as i32);
	}
	c.presets().iter().position(|p| awva_host::text(p.name) == number_or_name).map(|i| i as i32)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_engine_crate_is_linked() {
		let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engines");
		let mut crates: Vec<String> = std::fs::read_dir(&dir)
			.expect("rust/engines")
			.filter_map(|d| d.ok())
			.filter(|d| d.path().join("Cargo.toml").exists())
			.map(|d| d.file_name().to_string_lossy().into_owned())
			.collect();
		crates.sort();
		let names: Vec<&str> = LINKED.iter().map(|e| e.name).collect();
		assert_eq!(crates, names, "LINKED lists every rust/engines/<name>, in order");
		for e in LINKED {
			assert_eq!(e.component().id(), e.name);
			assert_eq!(Component::new(e.embedded).expect("embedded").id(), e.name);
		}
	}

	#[test]
	fn an_engine_by_name_or_library_and_a_preset_by_number_or_name() {
		let e = engine("va").expect("va");
		assert_eq!((e.c.id(), e.source.as_str()), ("va", "rust/engines/va"));
		let last = e.c.presets().len() - 1;
		assert_eq!(find_preset(e.c, &last.to_string()), Some(last as i32));
		assert_eq!(find_preset(e.c, awva_host::text(e.c.presets()[last].name)), Some(last as i32));
		assert_eq!(find_preset(e.c, &(last + 1).to_string()), None);
		assert_eq!(find_preset(e.c, "no such preset"), None);
		assert!(engine("nosuch").err().is_some_and(|m| m.contains("there are: accordion, bowed")));
		assert!(engine("./nosuch.lib").err().is_some_and(|m| m.contains("doesn't load")));
	}
}
