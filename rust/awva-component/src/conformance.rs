// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What the conformance checks allow an engine (dsp/include/awva/engine.h Conformance,
//! docs/conformance.md): its tuning's bounds, a preset's own, the sample rates whose pitch is a
//! known fault, and whether init() writes every byte of its regions. An engine declares them
//! (Engine::CONFORMANCE, Engine::INIT_WRITES_MEMORY); `nsc_conformance!` gives the PC's programs the
//! table as engine.h lays it out, `awva_<name>_conformance`, which the contract suite reads (linked
//! in, or a component library's export `awva_conformance()`: component/CMakeLists.txt). It is not
//! part of the component ABI: a host never needs it.
use core::ffi::{CStr, c_char};

/// The tuning a preset is checked to (engine.h Tuning)
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
	/// the sustained pitch against its note's (12-TET, A4 = 440 Hz), or an octave of it
	pub cents: f32,
	/// the notes it is checked on (MIDI numbers, inclusive)
	pub low: f32,
	pub high: f32,
	/// 0: a harmonic tone, its period is the note's; else the partial at this ratio of the note's
	/// frequency, as a spectral peak (an inharmonic one: a bell, a glass)
	pub partial: f32,
	/// why a preset is checked otherwise than by the defaults
	pub why: Option<&'static CStr>,
}

impl Tuning {
	pub const DEFAULT: Tuning = Tuning { cents: 10.0, low: 48.0, high: 84.0, partial: 0.0, why: None };
}

/// A preset's own tuning, by its name (engine.h PresetTuning)
#[derive(Clone, Copy, Debug)]
pub struct PresetTuning {
	pub preset: &'static CStr,
	pub tuning: Tuning,
}

/// A sample rate whose pitch holds a looser bound than rate_cents: a known fault, measured, with
/// its reason (engine.h RateTolerance)
#[derive(Clone, Copy, Debug)]
pub struct RateTolerance {
	pub rate: i32,
	/// the pitch within this many cents of 48 kHz there
	pub cents: f32,
	/// it may be silent or not periodic at this rate
	pub may_not_sound: bool,
	pub why: &'static CStr,
}

/// engine.h Conformance
#[derive(Clone, Copy, Debug)]
pub struct Conformance {
	pub tuning: Tuning,
	/// the sustained pitch at every rate from min_rate to max_rate against 48 kHz
	pub rate_cents: f32,
	/// the peak with extreme but legal parameter writes (at the output's scale); a louder engine
	/// declares its measured peak with a margin, and why
	pub fuzz_peak: f32,
	pub fuzz_peak_why: Option<&'static CStr>,
	pub preset_tuning: &'static [PresetTuning],
	pub rate_tolerances: &'static [RateTolerance],
}

impl Conformance {
	/// the defaults: the whole suite at its own bounds
	pub const DEFAULT: Conformance = Conformance {
		tuning: Tuning::DEFAULT,
		rate_cents: 3.0,
		fuzz_peak: 16.0,
		fuzz_peak_why: None,
		preset_tuning: &[],
		rate_tolerances: &[],
	};
}

// --- engine.h's layouts --------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CTuning {
	pub cents: f32,
	pub low: f32,
	pub high: f32,
	pub partial: f32,
	pub why: *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CPresetTuning {
	pub preset: *const c_char,
	pub tuning: CTuning,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CRateTolerance {
	pub rate: i32,
	pub cents: f32,
	pub may_not_sound: bool,
	pub why: *const c_char,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CConformance {
	pub tuning: CTuning,
	pub rate_cents: f32,
	pub fuzz_peak: f32,
	pub fuzz_peak_why: *const c_char,
	pub preset_tuning: *const CPresetTuning,
	pub num_preset_tuning: i32,
	pub rate_tolerances: *const CRateTolerance,
	pub num_rate_tolerances: i32,
	/// init() writes every byte of its regions (engine.h init_writes_memory)
	pub init_writes_memory: bool,
}
// constant data
unsafe impl Sync for CConformance {}
unsafe impl Sync for CPresetTuning {}
unsafe impl Sync for CRateTolerance {}

const fn opt(s: Option<&'static CStr>) -> *const c_char {
	match s {
		Some(s) => s.as_ptr(),
		None => core::ptr::null(),
	}
}

pub const fn c_tuning(t: &Tuning) -> CTuning {
	CTuning { cents: t.cents, low: t.low, high: t.high, partial: t.partial, why: opt(t.why) }
}

/// the preset tunings as engine.h lays them out (N: their count, 1 when there are none)
pub const fn c_preset_tuning<const N: usize>(p: &[PresetTuning]) -> [CPresetTuning; N] {
	let mut r = [CPresetTuning { preset: core::ptr::null(), tuning: c_tuning(&Tuning::DEFAULT) }; N];
	let mut i = 0;
	while i < p.len() {
		r[i] = CPresetTuning { preset: p[i].preset.as_ptr(), tuning: c_tuning(&p[i].tuning) };
		i += 1;
	}
	r
}

/// the rate tolerances as engine.h lays them out (N: their count, 1 when there are none)
pub const fn c_rate_tolerances<const N: usize>(t: &[RateTolerance]) -> [CRateTolerance; N] {
	let mut r = [CRateTolerance { rate: 0, cents: 0.0, may_not_sound: false, why: core::ptr::null() }; N];
	let mut i = 0;
	while i < t.len() {
		r[i] = CRateTolerance { rate: t[i].rate, cents: t[i].cents, may_not_sound: t[i].may_not_sound, why: t[i].why.as_ptr() };
		i += 1;
	}
	r
}

pub const fn c_conformance(
	c: &Conformance,
	preset_tuning: *const CPresetTuning,
	rate_tolerances: *const CRateTolerance,
	init_writes_memory: bool,
) -> CConformance {
	CConformance {
		tuning: c_tuning(&c.tuning),
		rate_cents: c.rate_cents,
		fuzz_peak: c.fuzz_peak,
		fuzz_peak_why: opt(c.fuzz_peak_why),
		preset_tuning,
		num_preset_tuning: c.preset_tuning.len() as i32,
		rate_tolerances,
		num_rate_tolerances: c.rate_tolerances.len() as i32,
		init_writes_memory,
	}
}

impl CConformance {
	/// engine.h's defaults: what a component library without awva_conformance() is held to
	pub const DEFAULT: CConformance = c_conformance(&Conformance::DEFAULT, core::ptr::null(), core::ptr::null(), false);

	/// the tuning a preset is checked to, by its name (engine.h tuning_of: its own, else the engine's)
	pub fn tuning_of(&self, preset: Option<&CStr>) -> &CTuning {
		// SAFETY: the table's arrays, num_* entries each (constant data of its module)
		let own = unsafe { slice(self.preset_tuning, self.num_preset_tuning) };
		// SAFETY: a preset's name in the table is a C string
		preset.and_then(|p| own.iter().find(|t| unsafe { CStr::from_ptr(t.preset) } == p)).map_or(&self.tuning, |t| &t.tuning)
	}
	/// the looser bound at a sample rate, if it has one (engine.h rate_tolerance)
	pub fn rate_tolerance(&self, rate: i32) -> Option<&CRateTolerance> {
		// SAFETY: as tuning_of
		unsafe { slice(self.rate_tolerances, self.num_rate_tolerances) }.iter().find(|t| t.rate == rate)
	}
}

/// n entries at p (none for NULL or n <= 0)
unsafe fn slice<'a, T>(p: *const T, n: i32) -> &'a [T] {
	if p.is_null() || n <= 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n as usize) } }
}

// engine.h's layouts on the PCs (component/CMakeLists.txt's awva_conformance() returns engine.h's)
#[cfg(target_pointer_width = "64")]
const _: () = {
	use core::mem::{offset_of, size_of};
	assert!(size_of::<CTuning>() == 24);
	assert!(size_of::<CPresetTuning>() == 32);
	assert!(size_of::<CRateTolerance>() == 24 && offset_of!(CRateTolerance, why) == 16);
	assert!(size_of::<CConformance>() == 72);
	assert!(offset_of!(CConformance, rate_cents) == 24 && offset_of!(CConformance, num_rate_tolerances) == 64);
	assert!(offset_of!(CConformance, init_writes_memory) == 68);
};

/// An engine's conformance table for the PC's programs: `nsc_conformance!(Engine,
/// awva_<name>_conformance)` (nothing without the feature "pc": a board module has none)
#[cfg(feature = "pc")]
#[macro_export]
macro_rules! nsc_conformance {
	($E:ty, $sym:ident) => {
		#[allow(non_upper_case_globals)]
		#[unsafe(no_mangle)]
		pub static $sym: $crate::conformance::CConformance = {
			const C: $crate::conformance::Conformance = <$E as $crate::engine::Engine>::CONFORMANCE;
			const NP: usize = if C.preset_tuning.is_empty() { 1 } else { C.preset_tuning.len() };
			const NR: usize = if C.rate_tolerances.is_empty() { 1 } else { C.rate_tolerances.len() };
			static PT: [$crate::conformance::CPresetTuning; NP] = $crate::conformance::c_preset_tuning::<NP>(C.preset_tuning);
			static RT: [$crate::conformance::CRateTolerance; NR] = $crate::conformance::c_rate_tolerances::<NR>(C.rate_tolerances);
			$crate::conformance::c_conformance(&C, PT.as_ptr(), RT.as_ptr(), <$E as $crate::engine::Engine>::INIT_WRITES_MEMORY)
		};
	};
}
#[cfg(not(feature = "pc"))]
#[macro_export]
macro_rules! nsc_conformance {
	($E:ty, $sym:ident) => {};
}
