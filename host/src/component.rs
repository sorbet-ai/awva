// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The component (awva-component's ABI types): its descriptor read as Rust, and its heroes. A
//! component is constant data of its module (linked in, or a library never unloaded): `'static`.
use std::ffi::{CStr, c_char};

use awva_component::abi::{NSC_ABI, NSC_MAGIC, NSC_MAX_HEROES, NscComponent, NscDesc, NscParam, NscPreset};

use crate::load::LoadError;

/// a C string of a descriptor as text ("" for NULL)
#[allow(clippy::not_unsafe_ptr_arg_deref, reason = "only a descriptor's strings: constant, or NULL")]
pub fn text(s: *const c_char) -> &'static str {
	cstr(s).and_then(|c| c.to_str().ok()).unwrap_or("")
}

/// a C string of a descriptor (None for NULL)
#[allow(clippy::not_unsafe_ptr_arg_deref, reason = "only a descriptor's strings: constant, or NULL")]
pub fn cstr(s: *const c_char) -> Option<&'static CStr> {
	// SAFETY: a descriptor's strings are constant, NUL-terminated and live as long as the module
	(!s.is_null()).then(|| unsafe { CStr::from_ptr(s) })
}

/// The component: its calls and its descriptor. Two are equal when they are the same table.
#[derive(Clone, Copy)]
pub struct Component(&'static NscComponent);

impl PartialEq for Component {
	fn eq(&self, o: &Self) -> bool {
		std::ptr::eq(self.0, o.0)
	}
}
impl Eq for Component {}

impl std::fmt::Debug for Component {
	fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
		write!(f, "Component({} {})", self.id(), self.version())
	}
}

// SAFETY: a component is the static descriptor and function table of a module linked in, or of a
// library loaded for the process and never unloaded: constant data, read from any thread (its
// calls on an instance's state follow nsc.h's threading, which Instance and View hold)
unsafe impl Send for Component {}
// SAFETY: as Send
unsafe impl Sync for Component {}

impl Component {
	/// a component whose descriptor is one these hosts read (nsc.h's magic and ABI) and whose
	/// sample rates are within 11025 ..= 192000, where the hosts' master effects run (nsc.h); Err:
	/// LoadError::WrongAbi, LoadError::Rates
	pub fn new(c: &'static NscComponent) -> Result<Component, LoadError> {
		// SAFETY: a component's descriptor is constant data of its module, checked for NULL first
		let ok = !c.desc.is_null() && unsafe { (*c.desc).magic == NSC_MAGIC && (*c.desc).abi == NSC_ABI };
		if !ok {
			return Err(LoadError::WrongAbi);
		}
		// SAFETY: as above
		let (min, max) = unsafe { ((*c.desc).min_rate, (*c.desc).max_rate) };
		let rates = crate::fx::RATES;
		if !(rates.contains(&min) && rates.contains(&max) && min <= max) {
			return Err(LoadError::Rates { min, max });
		}
		Ok(Component(c))
	}
	/// the component's function table
	pub fn table(&self) -> &'static NscComponent {
		self.0
	}
	pub fn desc(&self) -> &'static NscDesc {
		// SAFETY: checked non-null by new(); constant data of the module
		unsafe { &*self.0.desc }
	}
	pub fn params(&self) -> &'static [NscParam] {
		let d = self.desc();
		if d.num_params <= 0 || d.params.is_null() {
			return &[];
		}
		// SAFETY: num_params entries (nsc.h)
		unsafe { std::slice::from_raw_parts(d.params, d.num_params as usize) }
	}
	pub fn presets(&self) -> &'static [NscPreset] {
		let d = self.desc();
		if d.num_presets <= 0 || d.presets.is_null() {
			return &[];
		}
		// SAFETY: num_presets entries (nsc.h)
		unsafe { std::slice::from_raw_parts(d.presets, d.num_presets as usize) }
	}
	pub fn id(&self) -> &'static str {
		text(self.desc().id)
	}
	pub fn name(&self) -> &'static str {
		text(self.desc().name)
	}
	pub fn version(&self) -> &'static str {
		text(self.desc().version)
	}
	pub fn summary(&self) -> &'static str {
		text(self.desc().summary)
	}
	/// a parameter's index by its stable id
	pub fn param_index(&self, id: u32) -> Option<usize> {
		// SAFETY: the component's call, no state
		usize::try_from(unsafe { (self.0.param_index)(id) }).ok()
	}
	/// a parameter's index by its name
	pub fn param_named(&self, name: &str) -> Option<usize> {
		self.params().iter().position(|p| text(p.name) == name)
	}
	/// a factory preset's index by its name (a preset's identity: its index may change from one
	/// version of the engine to the next)
	pub fn preset_named(&self, name: &str) -> Option<i32> {
		self.presets().iter().position(|p| text(p.name) == name).map(|i| i as i32)
	}
	/// the names of the heroes of factory preset `preset` (its own, else the engine's; -1: the engine's)
	pub fn hero_names(&self, preset: i32) -> Vec<&'static str> {
		let d = self.desc();
		let own = usize::try_from(preset).ok().and_then(|p| self.presets().get(p)).filter(|p| !p.heroes[0].is_null());
		let names = own.map_or(&d.heroes, |p| &p.heroes);
		names.iter().take(NSC_MAX_HEROES).take_while(|n| !n.is_null()).map(|&n| text(n)).collect()
	}
	/// the parameters shown first: those named, else the first eight
	pub fn heroes<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
		let v: Vec<usize> = names.into_iter().filter_map(|n| self.param_named(n)).collect();
		if v.is_empty() { (0..self.params().len().min(NSC_MAX_HEROES)).collect() } else { v }
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_heroes_are_the_presets_else_the_engines() {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		let engine = c.heroes(c.hero_names(-1));
		assert!(!engine.is_empty() && engine.len() <= NSC_MAX_HEROES);
		for (i, p) in c.presets().iter().enumerate() {
			let h = c.heroes(c.hero_names(i as i32));
			if p.heroes[0].is_null() {
				assert_eq!(h, engine, "preset {i} has none of its own");
			} else {
				assert_eq!(h.len(), p.heroes.iter().take_while(|n| !n.is_null()).count(), "preset {i}: every name a parameter");
			}
		}
		assert_eq!(c.heroes(["no such parameter"]), (0..c.params().len().min(8)).collect::<Vec<_>>());
		assert!(Component::new(&awva_va::awva_va_full) == Ok(c));
	}

	/// va's component with its rates edited
	fn va_rates(min_rate: i32, max_rate: i32) -> &'static NscComponent {
		let va = &awva_va::awva_va_full;
		// SAFETY: va's descriptor, constant data
		let desc = Box::leak(Box::new(NscDesc { min_rate, max_rate, ..unsafe { *va.desc } }));
		Box::leak(Box::new(NscComponent { desc, ..*va }))
	}

	#[test]
	fn a_component_whose_rates_leave_the_effects_range_is_refused() {
		// (final review awva-rest 2) nsc.h: min_rate ..= max_rate within 11025 ..= 192000, where the
		// hosts' master effects run; a component outside it is refused when it is read, not at a rate
		for (min, max, ok) in [
			(11025, 192000, true),
			(44100, 96000, true),
			(48000, 48000, true),
			(11025, 384000, false),
			(11025, 192001, false),
			(8000, 48000, false),
			(11024, 192000, false),
			(96000, 48000, false),
			(0, 0, false),
		] {
			let r = Component::new(va_rates(min, max)).map(|_| ());
			if ok {
				assert_eq!(r, Ok(()), "{min} to {max} Hz");
			} else {
				assert_eq!(r, Err(LoadError::Rates { min, max }), "{min} to {max} Hz");
			}
		}
		assert_eq!(
			LoadError::Rates { min: 11025, max: 384000 }.to_string(),
			"it runs at 11025 to 384000 Hz, not within 11025 to 192000 Hz (nsc.h)"
		);
	}
}
