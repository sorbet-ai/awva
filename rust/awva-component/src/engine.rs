// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The voice engine contract (dsp/include/awva/engine.h VoiceEngine, adapter.h): what an engine in
//! Rust gives the component. An engine is plain data that lives in the host's hot region; the
//! component zeroes it and calls init() (nothing runs at startup, no constructor).
use crate::conformance::Conformance;
use awva_dsp::{BLOCK, InstrumentControls, MonoFamily, NoteControls, ParamDesc, write_param};
use core::ffi::CStr;

/// the core and the count EngineInfo::cost (nsc_desc.cost) is measured on (engine.h COST_REFERENCE)
pub const COST_REFERENCE: &str =
	"Cortex-M7 (FPv5-D16), gcc -O3, instructions counted under QEMU: 10 voices at 48 kHz, the engine's worst preset";

/// The hero parameters by name, in display order (engine.h Heroes; unused slots None)
pub type Heroes = [Option<&'static CStr>; 8];

/// What an engine declares about itself (engine.h EngineInfo, the traits of engines/<name>.h)
#[derive(Clone, Copy, Debug)]
pub struct EngineInfo {
	/// the engine's short name, its id: "sine"
	pub name: &'static CStr,
	/// a title for people ("Electric Piano"; None: the name)
	pub title: Option<&'static CStr>,
	/// 1 to 6 characters for narrow displays
	pub short_name: &'static CStr,
	/// one line for people
	pub summary: &'static CStr,
	/// the inputs it reads (awva_dsp::input bits)
	pub inputs: u32,
	/// voices it can run (a hard limit, at most 16)
	pub max_voices: i32,
	/// silent and idle this long after the last release
	pub tail_seconds: f32,
	/// instructions per voice and frame on the reference core (COST_REFERENCE), its worst preset
	pub cost: f32,
	/// its colour, 0xrrggbb, never 0
	pub led: u32,
	/// how its one voice goes note to note in mono
	pub mono: MonoFamily,
	/// its hero parameters
	pub heroes: Heroes,
	/// the lowest sample rate it is made for (11025 at the lowest)
	pub min_rate: i32,
}

/// A factory preset: its name and, if it has its own, its heroes (engine.h PresetHeroes)
#[derive(Clone, Copy, Debug)]
pub struct PresetInfo {
	pub name: &'static CStr,
	pub heroes: Option<Heroes>,
}

/// A voice engine (engine.h VoiceEngine).
///
/// # Safety
/// The type is plain data: every field a number, a bool, an array of them or a struct of them,
/// so that zeroed memory is a valid value (the component zeroes it before init()).
pub unsafe trait Engine: Sized {
	const INFO: EngineInfo;
	/// the live parameters, in their order, each with its value after init()
	const PARAMS: &'static [ParamDesc];
	/// the factory presets (none: an engine whose parameters are the sound)
	const PRESETS: &'static [PresetInfo] = &[];
	/// what the conformance checks allow it (docs/conformance.md; the defaults unless it says)
	const CONFORMANCE: Conformance = Conformance::DEFAULT;
	/// init() writes every byte of its regions (engine.h init_writes_memory): over memory another
	/// engine used it starts as over zeros (the contract suite's memory check proves it)
	const INIT_WRITES_MEMORY: bool = false;
	/// its regions (engine.h Region): `()` for one it doesn't need
	type Stream;
	type Bulk;

	/// start from silence at a sample rate with voices, 1 ..= INFO.max_voices (the component refuses
	/// any other count); the regions stay the engine's until the next init
	fn init(&mut self, stream: *mut Self::Stream, bulk: *mut Self::Bulk, sample_rate: i32, voices: usize);
	/// back to silence, the preset and the parameters kept
	fn reset(&mut self);
	/// one block at the engine's own scale: vc[voices()] the voices' controls, g the instrument's
	/// (the component scales it by OUTPUT_SCALE)
	fn process(&mut self, vc: &[NoteControls], g: &InstrumentControls, out: &mut [f32; BLOCK]);
	/// voices sounding now
	fn active_voices(&self) -> i32;
	/// the voices init() set
	fn voices(&self) -> usize;
	/// the factory preset (-1: none)
	fn preset(&self) -> i32 {
		-1
	}
	/// a factory preset, at any time between blocks
	fn set_preset(&mut self, _index: i32) {}
	/// parameter i's live value
	fn param(&self, i: usize) -> f32;
	/// parameter i's live value, to write
	fn param_mut(&mut self, i: usize) -> &mut f32;
	/// parameter i was written: derived values follow (never another parameter: the component
	/// publishes parameter i alone to the hosts' reads, published.rs)
	fn changed(&mut self, _i: usize) {}
	/// every parameter's value at once, as a preset gives them (adapter.h load_params): index the
	/// factory preset, -1 a preset by name. The values are in range (the caller clamps them).
	fn load_params(&mut self, values: &[f32], _index: i32) {
		for (k, v) in values.iter().enumerate().take(Self::PARAMS.len()) {
			*self.param_mut(k) = *v;
		}
		for k in 0..Self::PARAMS.len() {
			self.changed(k);
		}
	}
	/// a write by the rule every host uses (params.h write_param), then changed(); false: not written
	fn set_param(&mut self, i: usize, v: f32) -> bool {
		let Some(d) = Self::PARAMS.get(i) else { return false };
		if !write_param(d, self.param_mut(i), v) {
			return false;
		}
		self.changed(i);
		true
	}
}

/// the heroes of a preset by its name (engine.h heroes_of_named): its own, else the engine's
pub fn heroes_of<E: Engine>(preset: Option<&CStr>) -> Heroes {
	if let Some(name) = preset {
		for p in E::PRESETS {
			if let Some(h) = &p.heroes
				&& p.name == name
			{
				return *h;
			}
		}
	}
	E::INFO.heroes
}

#[cfg(test)]
mod tests {
	extern crate std;

	#[test]
	fn the_cost_reference_is_engine_hs() {
		let engine_h = include_str!("../../../dsp/include/awva/engine.h");
		assert!(engine_h.contains(&std::format!("COST_REFERENCE =\n    \"{}\";", super::COST_REFERENCE)));
	}
}
