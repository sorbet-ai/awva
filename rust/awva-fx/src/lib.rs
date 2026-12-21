// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The master effects after an engine: mono in, stereo out, in 32-frame blocks, at the output's
//! scale (nominal +-1; inside, the effects run at the engines' own scale, x4, exact both ways).
//! The board's firmware links this crate (feature `board`: the C ABI of component/include/awva_fx.h
//! and a panic handler), the PC's C and C++ programs through awva-rs (feature `abi`), the Rust
//! hosts (awva-host: the app and the plugins) as a crate. One effect everywhere: a preset sounds
//! the same on the board, in the app and in a DAW.
//!
//! Chain (mono -> stereo):
//!   1. drive   gentle cubic saturation with a little asymmetry (DC-blocked), and a tilt EQ
//!   2. phaser  classic 4-stage allpass phaser with feedback, exponential sine sweep (mono)
//!   3. chorus  3-tap ensemble (taps 120 degrees apart, panned L / centre / R), slow sine plus an
//!      optional fast "ensemble" shimmer, cubic interpolated, wet path high-passed
//!   4. trem    stereo tremolo / auto-pan like a Rhodes Suitcase (stereo = phase offset L/R)
//!   5. delay   ping-pong echo (one line, taps at T and 2T), filtered feedback with a soft limit,
//!      time changes glide (small) or crossfade (large)
//!   6. reverb  Dattorro plate (size 0.87): pre-delay, low cut, 4 input diffusers, figure-eight
//!      tank whose allpasses and long delays are modulated by two slow LFOs (smooth tail,
//!      persistent modes within ~1.5 dB of ideal diffuse noise), damping, RT60 decay
//!   7. out     stereo width (M/S), level, look-ahead soft-knee limiter (knee 3.2, peaks <= 4.0 at
//!      the engines' scale, 0 dBFS out; 16 samples = 0.33 ms latency for the whole output), final
//!      clamp at 4.0: the output never passes full scale, on every host (CEILING)
//!
//! Delay and reverb run at half rate between 6-coefficient polyphase IIR half-band filters
//! (passband to 10.2 kHz at 48.8 kHz, 74 dB image/alias rejection): half the CPU and memory. The
//! delay feeds the reverb (echoes are reverberated), both are added to the dry stereo signal.
//!
//! Rates: a component's (11025 .. 192000 Hz). Up to 48 kHz the effects run at the host's rate;
//! above it, at a half (up to 96 kHz) or a quarter of it, between the same half-band filters (one
//! or two stages each way; the output a block's parts later), so their memory is sized once and
//! every rate sounds the same.
//!
//! Every stage has a mix/depth parameter; at 0 the stage fades out and is skipped entirely (its
//! delay memory is then cleared in the background, so turning it on again never replays old
//! audio). A (re)started chorus/delay/reverb fades its input in, so its wet path never starts with
//! a jump. Parameter writes are clamped and smoothed per block (~20 ms) and ramped per sample;
//! delay times glide with a slew limit or crossfade, so writes at any rate never click, blow up or
//! produce NaN. The first block after init or reset takes the values as they are (nothing has
//! played yet to glide from), so a host's values written before it sound from the first sample. All feedback paths are passive (allpasses, one-pole filters, gains < 1) or soft
//! limited; a per-block guard resets everything if a non-finite value ever appears.
//! Defaults: chorus 0.25 (a touch of width) and a light plate (mix 0.15, 2 s); unity level.
//! A parameter's name is a short code for programs and files ("phfb", "chens"); its words for
//! people are its label and hover text (PARAMS, param_desc: "Phaser feedback").
//!
//! Memory (the regions, as an engine's: nsc.h): the state `Fx` (6.6 KB, hot: it holds the chorus
//! line); `Stream`, the delay line (64 KB, int16) and the pre-delay (16 KB); `Bulk`, the reverb
//! ring (64 KB). No libm, no per-sample divisions or transcendentals: the LFOs are polynomials
//! evaluated per block or per 8 samples and interpolated. Rust never contracts a multiply and an
//! add, so every target computes the same samples (the board's are the PC's).
#![no_std]
// (the constants as the C++ had them: 6.2831853 and the like)
#![allow(clippy::approx_constant, clippy::excessive_precision)]
// (!(x < bound): true for a NaN too, on purpose)
#![allow(clippy::neg_cmp_op_on_partial_ord)]

// (tests: the C ABI's checks run in every test build)
#[cfg(any(feature = "abi", test))]
pub mod abi;

use awva_component::abi::{NscParam, fnv1a};
use awva_component::denormals::ScopedNoDenormals;
use awva_component::shim::{MAX_RATE, MIN_RATE};
use awva_dsp::math::{clamp, fmax, fmin, tan0};
use awva_dsp::{ParamDesc, ParamKind, ParamText, write_rule};
use core::ffi::CStr;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// frames a block
pub const BLOCK: usize = awva_dsp::BLOCK;
const HB: usize = BLOCK / 2; // half-rate samples a block
const LSEG: usize = 16; // limiter segment = look-ahead
const PH_CTRL: usize = 8; // phaser coefficient update interval

// ---------------------------------------------------------------------------------------------
// Buffers

const CH_LEN: usize = 1024; // chorus, full rate (in Fx)
const CH_MASK: u32 = CH_LEN as u32 - 1;
const DL_LEN: usize = 32768; // delay, half rate, int16
const DL_MASK: u32 = DL_LEN as u32 - 1;
const PD_LEN: usize = 4096; // reverb pre-delay, half rate
const PD_MASK: u32 = PD_LEN as u32 - 1;
const RV_LEN: usize = 16384; // reverb ring, half rate
const RV_MASK: u32 = RV_LEN as u32 - 1;
const DL_SCALE: f32 = 4096.0; // int16 full scale = +-8
/// the delay line's step (int16) at the output's scale: an echo under it is gone (84 dB down)
pub const DELAY_FLOOR: f32 = SCALE / DL_SCALE;

/// the effects run at the host's rate up to this; above it at a half or a quarter of it (the
/// lines, the chorus's and the reverb's geometry are sized for it: every rate sounds the same)
const MAX_INNER_RATE: i32 = 48000;

/// the regions' sizes the C ABI's header promises (component/include/awva_fx.h AWVA_FX_HOT_BYTES,
/// ...: at least each one's size, on every target) and their alignment (AWVA_FX_ALIGN)
pub const HOT_BYTES: usize = 6784;
pub const STREAM_BYTES: usize = 81920;
pub const BULK_BYTES: usize = 65536;
pub const ALIGN: usize = 64;
const _: () = assert!(size_of::<Fx>() <= HOT_BYTES && size_of::<Stream>() <= STREAM_BYTES && size_of::<Bulk>() <= BULK_BYTES);
const _: () = assert!(align_of::<Fx>() <= ALIGN && align_of::<Stream>() <= ALIGN && align_of::<Bulk>() <= ALIGN);

/// The stream region: the delay line and the reverb's pre-delay (80 KB)
#[repr(C, align(32))]
pub struct Stream {
	dl: [i16; DL_LEN],
	pd: [f32; PD_LEN],
}

/// The bulk region: the reverb ring (64 KB)
#[repr(C, align(32))]
pub struct Bulk {
	rv: [f32; RV_LEN],
}

// ---------------------------------------------------------------------------------------------
// Parameters

const P_DRIVE: usize = 0;
const P_TILT: usize = 1;
const P_PH_MIX: usize = 2;
const P_PH_RATE: usize = 3;
const P_PH_DEPTH: usize = 4;
const P_PH_FB: usize = 5;
const P_PH_FREQ: usize = 6;
const P_CH_MIX: usize = 7;
const P_CH_RATE: usize = 8;
const P_CH_DEPTH: usize = 9;
const P_CH_ENS: usize = 10;
const P_TR_DEPTH: usize = 11;
const P_TR_RATE: usize = 12;
const P_TR_STEREO: usize = 13;
const P_DL_MIX: usize = 14;
const P_DL_TIME: usize = 15;
const P_DL_FB: usize = 16;
const P_DL_TONE: usize = 17;
const P_DL_PP: usize = 18;
const P_RV_MIX: usize = 19;
const P_RV_PRE: usize = 20;
const P_RV_DECAY: usize = 21;
const P_RV_DAMP: usize = 22;
const P_RV_LOWCUT: usize = 23;
const P_RV_MOD: usize = 24;
const P_LEVEL: usize = 25;
const P_WIDTH: usize = 26;
const P_BYPASS: usize = 27;
/// the parameters
pub const NPARAM: usize = 28;

/// a parameter: its description (its words for people: a label and a hover text, no icon), the
/// value forced while bypassed (NO_OFF: kept), and whether a write is smoothed per block (rates,
/// times and switches are used directly)
struct ParamInfo {
	d: ParamDesc,
	off: f32,
	smooth: bool,
}
const NO_OFF: f32 = -1e9;

struct Row(&'static CStr, &'static CStr, f32, f32, ParamKind, f32, f32, bool, &'static CStr, &'static CStr);
const fn p(r: Row) -> ParamInfo {
	let Row(name, group, min, max, kind, def, off, smooth, label, hover) = r;
	ParamInfo { d: ParamDesc { name, group, min, max, kind, def, text: ParamText { label, hover, icon: c"" } }, off, smooth }
}
use ParamKind::{Continuous as C, Toggle};
#[rustfmt::skip]
const INFO: [ParamInfo; NPARAM] = [
	p(Row(c"drive", c"drive", 0.0, 1.0, C, 0.0, 0.0, true, c"Drive", c"Gentle saturation with a little asymmetry. 0 off.")),
	p(Row(c"tilt", c"drive", -1.0, 1.0, C, 0.0, 0.0, true, c"Tilt", c"A tilt around 700 Hz: down darker, up brighter, up to 6 dB at each end. 0 flat.")),
	p(Row(c"phmix", c"phaser", 0.0, 1.0, C, 0.0, 0.0, true, c"Phaser", c"The phaser's amount: 1 is the classic half and half, the deepest notches. 0 off.")),
	p(Row(c"phrate", c"phaser", 0.05, 8.0, C, 0.5, NO_OFF, false, c"Phaser rate", c"How fast the phaser sweeps, Hz.")),
	p(Row(c"phdepth", c"phaser", 0.0, 1.0, C, 0.7, NO_OFF, true, c"Phaser depth", c"How far the phaser sweeps: 1.5 octaves each way at 1.")),
	p(Row(c"phfb", c"phaser", 0.0, 0.85, C, 0.3, NO_OFF, true, c"Phaser feedback", c"The phaser's resonance.")),
	p(Row(c"phfreq", c"phaser", 100.0, 4000.0, C, 600.0, NO_OFF, true, c"Phaser centre", c"The middle of the phaser's sweep, Hz.")),
	p(Row(c"chmix", c"chorus", 0.0, 1.0, C, 0.25, 0.0, true, c"Chorus", c"The chorus's amount: three voices spread left, centre and right. 0 off.")),
	p(Row(c"chrate", c"chorus", 0.05, 5.0, C, 0.3, NO_OFF, false, c"Chorus rate", c"How fast the chorus moves, Hz.")),
	p(Row(c"chdepth", c"chorus", 0.0, 1.0, C, 0.25, NO_OFF, true, c"Chorus depth", c"How far the chorus moves: up to 3 ms.")),
	p(Row(c"chens", c"chorus", 0.0, 1.0, C, 0.0, NO_OFF, true, c"Ensemble", c"A fast shimmer on the chorus, like a string ensemble.")),
	p(Row(c"trdepth", c"trem", 0.0, 1.0, C, 0.0, 0.0, true, c"Tremolo", c"The tremolo's depth. 0 off.")),
	p(Row(c"trrate", c"trem", 0.5, 12.0, C, 4.5, NO_OFF, false, c"Tremolo rate", c"How fast the tremolo goes, Hz.")),
	p(Row(c"trstereo", c"trem", 0.0, 1.0, C, 1.0, NO_OFF, true, c"Auto-pan", c"0 a tremolo on both sides, 1 the sound panned from side to side.")),
	p(Row(c"dlmix", c"delay", 0.0, 1.0, C, 0.0, 0.0, true, c"Delay", c"The echoes' level. 0 off.")),
	p(Row(c"dltime", c"delay", 20.0, 650.0, C, 330.0, NO_OFF, false, c"Delay time", c"The time between echoes, ms.")),
	p(Row(c"dlfb", c"delay", 0.0, 0.95, C, 0.35, NO_OFF, true, c"Delay feedback", c"How much of each echo comes back as the next.")),
	p(Row(c"dltone", c"delay", 0.0, 1.0, C, 0.5, NO_OFF, true, c"Delay tone", c"The echoes' brightness: 1 kHz at 0, 12 kHz near 1, open at 1.")),
	p(Row(c"dlpp", c"delay", 0.0, 1.0, C, 1.0, NO_OFF, true, c"Ping-pong", c"0 the echoes in the middle, 1 bouncing between the sides.")),
	p(Row(c"rvmix", c"reverb", 0.0, 1.0, C, 0.15, 0.0, true, c"Reverb", c"The plate reverb's level. 0 off.")),
	p(Row(c"rvpre", c"reverb", 0.0, 150.0, C, 12.0, NO_OFF, false, c"Pre-delay", c"The gap before the reverb starts, ms.")),
	p(Row(c"rvdecay", c"reverb", 0.2, 15.0, C, 2.0, NO_OFF, true, c"Reverb decay", c"How long the reverb rings: its fall by 60 dB, s.")),
	p(Row(c"rvdamp", c"reverb", 0.0, 1.0, C, 0.45, NO_OFF, true, c"Reverb damping", c"How dark the reverb gets as it rings: 12 kHz at 0, 375 Hz at 1.")),
	p(Row(c"rvlowcut", c"reverb", 20.0, 600.0, C, 150.0, NO_OFF, true, c"Reverb low cut", c"The lows kept out of the reverb, Hz.")),
	p(Row(c"rvmod", c"reverb", 0.0, 1.0, C, 0.5, NO_OFF, true, c"Reverb motion", c"A slow movement inside the reverb that smooths its tail.")),
	p(Row(c"level", c"out", 0.0, 2.0, C, 1.0, 1.0, true, c"Level", c"The level after the effects: 1 unity. A limiter keeps the peaks in.")),
	p(Row(c"width", c"out", 0.0, 2.0, C, 1.0, 1.0, true, c"Width", c"The stereo width: 0 mono, 1 as it is, 2 wider.")),
	p(Row(c"bypass", c"out", 0.0, 1.0, Toggle, 0.0, NO_OFF, false, c"Bypass", c"Every effect fades out, the level and the width go to 1 (the limiter stays); their settings are kept.")),
];

/// a glide's snap: within 1e-4 of its range from the target, the target (per parameter, as the
/// C++ computed it every block)
const TOL: [f32; NPARAM] = {
	let mut t = [0.0; NPARAM];
	let mut i = 0;
	while i < NPARAM {
		t[i] = 1e-4 * (INFO[i].d.max - INFO[i].d.min);
		i += 1;
	}
	t
};

/// the parameters as the component ABI has them (nsc_param: their stable ids are their names'
/// FNV-1a; a label and a hover text, no icon: NULL), for every host: the board's console (target 1 of its
/// parameter protocol), the app's screen and the plugins' parameters
pub static PARAMS: [NscParam; NPARAM] = {
	const fn nsc(d: &ParamDesc) -> NscParam {
		NscParam {
			id: fnv1a(d.name.to_bytes()),
			name: d.name.as_ptr(),
			group: d.group.as_ptr(),
			min: d.min,
			max: d.max,
			kind: d.kind as i32,
			def: d.def,
			label: d.text.label.as_ptr(),
			hover: d.text.hover.as_ptr(),
			icon: core::ptr::null(),
		}
	}
	let mut t = [nsc(&INFO[0].d); NPARAM];
	let mut i = 1;
	while i < NPARAM {
		t[i] = nsc(&INFO[i].d);
		i += 1;
	}
	t
};

/// the effect amounts a host shows first
pub const HEROES: [&CStr; 2] = [c"rvmix", c"dlmix"];

/// a parameter's description (None past the last)
pub fn param_desc(i: usize) -> Option<&'static ParamDesc> {
	INFO.get(i).map(|p| &p.d)
}

/// the value a write of v leaves stored in parameter i (Fx::set_param's rule: clamped, rounded
/// unless continuous; for a host that keeps the values itself); None: nothing written (NaN, no
/// parameter i)
pub fn stored_value(i: usize, v: f32) -> Option<f32> {
	INFO.get(i).filter(|_| !v.is_nan()).map(|p| write_rule(&p.d, v))
}

// ---------------------------------------------------------------------------------------------
// Math helpers (no libm)

#[inline(always)]
fn floorf(x: f32) -> f32 {
	let t = x as i32 as f32;
	if t > x { t - 1.0 } else { t }
}

/// 2^x, |x| < 100, relative error ~1e-5
#[inline(always)]
fn exp2(x: f32) -> f32 {
	let x = clamp(x, -100.0, 100.0);
	let fl = floorf(x);
	let f = x - fl;
	let p = 1.0 + f * (0.69314718 + f * (0.24022651 + f * (0.05550411 + f * (0.00961813 + f * (0.00133336 + f * 0.00015404)))));
	p * f32::from_bits((((fl as i32) + 127) << 23) as u32)
}

/// sin(2 pi x) for any |x| < 2^22, error < 4e-6
#[inline(always)]
fn sin2pi(x: f32) -> f32 {
	let x = x - floorf(x + 0.5); // [-0.5, 0.5)
	let ax = x.abs();
	let u = if ax > 0.25 { 0.5 - ax } else { ax }; // sin(pi - a) = sin(a)
	let u = if x < 0.0 { -u } else { u };
	let u2 = u * u;
	u * (6.2831853 + u2 * (-41.341702 + u2 * (81.605249 + u2 * (-76.705860 + u2 * 42.058694))))
}

/// sqrt(x) for 0 <= x < 1e18 (control rate): bit-level estimate + 3 Newton steps, rel. error < 1e-6
#[inline(always)]
fn sqrt(x: f32) -> f32 {
	let x = fmax(x, 0.0);
	let mut y = f32::from_bits((0x1fbd1df5 + ((x.to_bits() as i32) >> 1)) as u32);
	for _ in 0..3 {
		y = 0.5 * (y + x / fmax(y, 1e-30));
	}
	if x > 0.0 { y } else { 0.0 }
}

/// one-pole low-pass coefficient for cutoff fc at rate sr: 1 - exp(-2 pi fc / sr)
#[inline(always)]
fn onepole(fc: f32, sr: f32) -> f32 {
	1.0 - exp2(-9.0647202 * fc / sr) // 2 pi / ln 2
}

/// 4-point cubic Hermite interpolation between y1 (f = 0) and y2 (f = 1)
#[inline(always)]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, f: f32) -> f32 {
	let c1 = 0.5 * (y2 - y0);
	let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
	let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
	((c3 * f + c2) * f + c1) * f + y1
}

/// linear below k, smooth quadratic knee above, flat at k + c (C1 continuous, branch free)
#[inline(always)]
fn softlimit(x: f32, k: f32, c: f32) -> f32 {
	let xp = fmax(x - k, 0.0);
	let xn = fmin(x + k, 0.0);
	let up = fmin(xp, 2.0 * c);
	let un = fmax(xn, -2.0 * c);
	let q = 0.25 / c;
	(x - xp - xn) + up - up * up * q + un + un * un * q
}

// ---------------------------------------------------------------------------------------------
// Polyphase IIR half-band filters (two allpass paths, 3 first-order sections each, coefficients
// from the HIIR design method for 6 coefficients, transition 0.04): passband 0..10.25 kHz,
// stopband from 14.6 kHz at -74.5 dB (at 48.8 kHz).

const HB_C: [f32; 6] = [0.0682040760, 0.2402703580, 0.4486762359, 0.6411223671, 0.7999975637, 0.9344822355];

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct HbState {
	x: [f32; 6],
	y: [f32; 6],
}

impl HbState {
	/// one sample through the two paths' six sections: (path 0's output, path 1's)
	#[inline(always)]
	fn step(x: &mut [f32; 6], y: &mut [f32; 6], mut s0: f32, mut s1: f32) -> (f32, f32) {
		for k in 0..3 {
			let t = x[2 * k];
			x[2 * k] = s0;
			s0 = (s0 - y[2 * k]) * HB_C[2 * k] + t;
			y[2 * k] = s0;
			let t = x[2 * k + 1];
			x[2 * k + 1] = s1;
			s1 = (s1 - y[2 * k + 1]) * HB_C[2 * k + 1] + t;
			y[2 * k + 1] = s1;
		}
		(s0, s1)
	}
	/// 2:1 decimation of 2n samples into n
	fn down(&mut self, input: &[f32], out: &mut [f32]) {
		let (mut x, mut y) = (self.x, self.y);
		for (o, [a, b]) in out.iter_mut().zip(input.as_chunks::<2>().0) {
			let (s0, s1) = Self::step(&mut x, &mut y, *b, *a);
			*o = 0.5 * (s0 + s1);
		}
		self.x = x;
		self.y = y;
	}
	/// 1:2 interpolation of n samples, added into 2n
	fn up_add(&mut self, input: &[f32], out: &mut [f32]) {
		let (mut x, mut y) = (self.x, self.y);
		for (&s, [a, b]) in input.iter().zip(out.as_chunks_mut::<2>().0) {
			let (s0, s1) = Self::step(&mut x, &mut y, s, s);
			*a += s0;
			*b += s1;
		}
		self.x = x;
		self.y = y;
	}
}

// ---------------------------------------------------------------------------------------------
// Reverb geometry: Dattorro's plate (J. Dattorro, "Effect Design Part 1", JAES 1997), lengths
// given at 29761 Hz, scaled to the half rate and RV_SIZE. All lines share one ring buffer with a
// single decrementing pointer: line k is written at ring[p + off[k]] and read at delay d from
// ring[p + off[k] + d].

const RV_SIZE: f32 = 0.87;
const RV_EXC: i32 = 13; // max modulation excursion of the tank allpasses (samples)
const RV_DEXC: f32 = 0.6; // relative excursion of the long delays
const RV_AP1: usize = 0;
const RV_AP2: usize = 1;
const RV_AP3: usize = 2;
const RV_AP4: usize = 3;
const RV_LAP1: usize = 4;
const RV_LD1: usize = 5;
const RV_LAP2: usize = 6;
const RV_LD2: usize = 7;
const RV_RAP1: usize = 8;
const RV_RD1: usize = 9;
const RV_RAP2: usize = 10;
const RV_RD2: usize = 11;
const RV_NLINES: usize = 12;
const RV_LEN0: [i16; RV_NLINES] = [142, 107, 379, 277, 672, 4453, 1800, 3720, 908, 4217, 2656, 3163];
// output taps: line, position at 29761 Hz (the signs, + + - + - - -, are in stage_reverb)
const RV_NTAPS: usize = 7;
const RV_TAPS_L: [(usize, i16); RV_NTAPS] =
	[(RV_RD1, 266), (RV_RD1, 2974), (RV_RAP2, 1913), (RV_RD2, 1996), (RV_LD1, 1990), (RV_LAP2, 187), (RV_LD2, 1066)];
const RV_TAPS_R: [(usize, i16); RV_NTAPS] =
	[(RV_LD1, 353), (RV_LD1, 3627), (RV_LAP2, 1228), (RV_LD2, 2673), (RV_RD1, 2111), (RV_RAP2, 335), (RV_RD2, 121)];
/// the lines' scale at half rate sr2
const fn rv_scale(sr2: f32) -> f32 {
	sr2 / 29761.0 * RV_SIZE
}
/// line k's length at scale f
const fn rv_line(k: usize, f: f32) -> i32 {
	(RV_LEN0[k] as f32 * f + 0.5) as i32
}
/// the room after line k: a modulated line's excursion and its Hermite taps, else one slot
const fn rv_extra(k: usize) -> i32 {
	if matches!(k, RV_LAP1 | RV_RAP1 | RV_LD1 | RV_RD1) { RV_EXC + 4 } else { 1 }
}
// the ring holds every line at the highest rate the effects run at
const _: () = {
	let f = rv_scale(0.5 * MAX_INNER_RATE as f32);
	let (mut total, mut k) = (0, 0);
	while k < RV_NLINES {
		total += rv_line(k, f) + rv_extra(k);
		k += 1;
	}
	assert!(total <= RV_LEN as i32, "rv_ring_fits");
};
// and the chorus line its longest delay (10 + 3 + 0.4 ms), the delay line twice its longest time
// (650 ms: the second tap), the pre-delay 150 ms
const _: () = assert!(0.0134 * MAX_INNER_RATE as f32 <= (CH_LEN - BLOCK - 8) as f32);
const _: () = assert!(0.65 * 0.5 * MAX_INNER_RATE as f32 <= 0.5 * DL_LEN as f32 - 8.0);
const _: () = assert!(0.15 * 0.5 * MAX_INNER_RATE as f32 <= (PD_LEN - 4) as f32);

// wet gain: Dattorro's 0.6 per tap, scaled so an undamped 2 s decay has an impulse response energy of ~1
const RV_OUT: f32 = 0.6 * 1.2;

// the reverb loop's ring accesses (reads, W: writes; M: the modulated Hermite reads)
const RA_AP0: usize = 0;
const RA_AP0W: usize = 1;
const RA_AP1: usize = 2;
const RA_AP1W: usize = 3;
const RA_AP2: usize = 4;
const RA_AP2W: usize = 5;
const RA_AP3: usize = 6;
const RA_AP3W: usize = 7;
const RA_FROML: usize = 8;
const RA_FROMR: usize = 9;
const RA_LAM: usize = 10;
const RA_LAW: usize = 11;
const RA_LDM: usize = 12;
const RA_LDW: usize = 13;
const RA_LB: usize = 14;
const RA_LBW: usize = 15;
const RA_LEW: usize = 16;
const RA_RAM: usize = 17;
const RA_RAW: usize = 18;
const RA_RDM: usize = 19;
const RA_RDW: usize = 20;
const RA_RB: usize = 21;
const RA_RBW: usize = 22;
const RA_REW: usize = 23;
const RA_TL: usize = 24;
const RA_TR: usize = RA_TL + RV_NTAPS;
const RA_N: usize = RA_TR + RV_NTAPS;

// ---------------------------------------------------------------------------------------------

/// The effects (the hot region): the parameters' values and the audio thread's state. One exists
/// only once init() has written it (a region of any contents, zero-filled too, is not an Fx before
/// that); it keeps the stream and bulk regions init() got until the next init().
#[repr(C)]
pub struct Fx {
	values: Values,
	core: Core,
}

/// The parameters' live values, written between blocks (set_param, on the audio thread), read by
/// the blocks and by any thread (param, the C ABI's awva_fx_param): atomic words, apart from the
/// state the audio thread holds mutably while it plays
#[repr(C)]
pub(crate) struct Values([AtomicU32; NPARAM]);

impl Values {
	/// parameter i's value (0 past the last)
	pub(crate) fn get(&self, i: usize) -> f32 {
		self.0.get(i).map_or(0.0, |w| f32::from_bits(w.load(Relaxed)))
	}
	/// a write by the one rule (stored_value); false: nothing written
	pub(crate) fn set(&self, i: usize, v: f32) -> bool {
		stored_value(i, v).map(|w| self.0[i].store(w.to_bits(), Relaxed)).is_some()
	}
}

/// the audio thread's state: everything but the values
#[repr(C)]
pub(crate) struct Core {
	stream: *mut Stream,
	bulk: *mut Bulk,
	rate: i32,
	s: [f32; NPARAM],  // smoothed parameters (this block)
	sp: [f32; NPARAM], // smoothed parameters of the previous block
	sr: f32,
	sr2: f32,
	inv_sr: f32,   // sample rate, half rate, 1/sr
	smooth_a: f32, // per block smoothing coefficient

	// stage state: on = running this block
	on_drive: bool,
	on_tilt: bool,
	on_phaser: bool,
	on_chorus: bool,
	on_trem: bool,
	on_delay: bool,
	on_reverb: bool,
	fresh: bool, // nothing played since init or reset: the next block takes the values as they are
	clr_dl: i32, // background clear cursors (-1: clean)
	clr_pd: i32,
	clr_rv: i32,
	guard_trips: u32,

	m: [f32; BLOCK],        // mono working buffer
	l: [f32; LSEG + BLOCK], // stereo working buffer behind the limiter look-ahead
	r: [f32; LSEG + BLOCK],

	// drive / tilt
	dr_k: f32, // block-end values (ramped from these)
	dr_mk: f32,
	dr_b: f32,
	dr_yb: f32,
	dr_w: f32,
	dr_dcx: f32,
	dr_dcy: f32,
	dr_dc_r: f32,
	tl_lp: f32,
	tl_c: f32,
	tl_gl: f32,
	tl_gh: f32,

	// phaser
	ph_phase: f32,
	ph_a: f32,
	ph_y: f32,
	ph_s: [f32; 4],

	// chorus
	ch_w: u32,
	ch_ps: f32,
	ch_pf: f32,
	ch_d: [f32; 3],
	ch_hp: f32,
	ch_hp_c: f32,
	ch_in: f32,
	ch_buf: [f32; CH_LEN],

	// tremolo
	tr_phase: f32,
	tr_gl: f32,
	tr_gr: f32,

	// half rate
	hb_dn: HbState,
	hb_upl: HbState,
	hb_upr: HbState,
	h: [f32; HB],
	wl: [f32; HB],
	wr: [f32; HB],

	// delay
	dl_w: u32,
	dl_t: f32,
	dl_told: f32,
	dl_xf: f32,
	dl_in: f32,
	dl_tc: f32,
	dl_hp: f32,
	dl_lp: f32,
	dl_hp_c: f32,
	dl_a: f32,
	dl_b: f32,

	// reverb
	rv_p: u32,
	pd_w: u32,
	rv_off: [i32; RV_NLINES],
	rv_len: [i32; RV_NLINES],
	rv_tl: [i32; RV_NTAPS], // tap ring offsets (off + position)
	rv_tr: [i32; RV_NTAPS],
	pd_t: f32,
	rv_lc: f32,
	rv_dl: f32,
	rv_dr: f32,
	rv_in: f32,
	rv_k: [f32; 7], // tank coefficients of the previous block (ramped per sample)
	rv_ph: [f32; 2],
	rv_m: [f32; 4],
	rv_ao: [i32; RA_N], // ring accesses: offset + rlo, rlo, rhi - rlo (rv_accesses)
	rv_lo: [i32; RA_N],
	rv_sp: [i32; RA_N],

	// limiter
	lim_g0: f32,
	lim_b: f32,
	lim_rel: f32,

	// the host's rate over the effects' (Rate)
	stages: u32, // half-band stages each way: 0, 1 or 2 (a factor of 1, 2 or 4)
	part: u32,   // the call within the 2^stages that make one block
	rc_dn: [HbState; 2],
	rc_upl: [HbState; 2],
	rc_upr: [HbState; 2],
	yl: [f32; BLOCK], // the last block's output at the effects' rate
	yr: [f32; BLOCK],
}

// SAFETY: the regions' pointers are the effect's own (init), used by whoever owns the Fx
unsafe impl Send for Fx {}

/// a (re)started chorus, delay or reverb fades its input in over 32 blocks (21 ms)
const FADE_STEP: f32 = 1.0 / 32.0;
/// the delay's crossfade over 48 blocks (31 ms)
const DL_XF_STEP: f32 = 1.0 / 48.0;
/// the engines' scale against the output's (awva_dsp::OUTPUT_SCALE: x0.25)
const SCALE: f32 = awva_dsp::OUTPUT_SCALE;

/// a slot of a buffer the loop proved in range (a debug build checks it): slot! to write it, get! to
/// read it
macro_rules! slot {
	($b:expr, $i:expr) => {{
		let i = $i;
		debug_assert!((i as usize) < $b.len());
		// SAFETY: in range: the block's slots were checked before its loop
		unsafe { $b.get_unchecked_mut(i as usize) }
	}};
}
macro_rules! get {
	($b:expr, $i:expr) => {{
		let i = $i;
		debug_assert!((i as usize) < $b.len());
		// SAFETY: in range: the block's slots were checked before its loop
		unsafe { *$b.get_unchecked(i as usize) }
	}};
}

impl Core {
	// ---------------------------------------------------------------------------------------------
	// Stages

	#[inline(never)]
	fn stage_drive(&mut self) {
		let r = 1.0 / BLOCK as f32;
		if self.on_drive {
			let [k1, mk1, b1, yb1, w1] = drive_shape(self.s[P_DRIVE]);
			let (mut k, mut mk, mut b, mut yb, mut w) = (self.dr_k, self.dr_mk, self.dr_b, self.dr_yb, self.dr_w);
			let (dk, dmk, db, dyb, dw) = ((k1 - k) * r, (mk1 - mk) * r, (b1 - b) * r, (yb1 - yb) * r, (w1 - w) * r);
			let (mut dcx, mut dcy) = (self.dr_dcx, self.dr_dcy);
			let rr = self.dr_dc_r;
			for m in self.m.iter_mut() {
				k += dk;
				mk += dmk;
				b += db;
				yb += dyb;
				w += dw;
				let x = *m;
				let u = clamp(k * x + b, -1.5, 1.5);
				let y = ((u - 0.14814815 * u * u * u) - yb) * mk;
				// DC blocker (8 Hz) on the difference, so fading the stage out leaves the dry signal exact
				let dlt = y - x;
				dcy = dlt - dcx + rr * dcy;
				dcx = dlt;
				*m = x + w * dcy;
			}
			self.dr_k = k1;
			self.dr_mk = mk1;
			self.dr_b = b1;
			self.dr_yb = yb1;
			self.dr_w = w1;
			self.dr_dcx = dcx;
			self.dr_dcy = dcy;
		}
		if self.on_tilt {
			let t = self.s[P_TILT];
			let (gl1, gh1) = (exp2(-t), exp2(t));
			let (mut gl, mut gh, mut lp) = (self.tl_gl, self.tl_gh, self.tl_lp);
			let (dgl, dgh, c) = ((gl1 - gl) * r, (gh1 - gh) * r, self.tl_c);
			for m in self.m.iter_mut() {
				gl += dgl;
				gh += dgh;
				let x = *m;
				lp += c * (x - lp);
				*m = gh * x + (gl - gh) * lp;
			}
			self.tl_gl = gl1;
			self.tl_gh = gh1;
			self.tl_lp = lp;
		}
	}

	#[inline(always)]
	fn phaser_coef(&self, phase: f32) -> f32 {
		let f = self.s[P_PH_FREQ] * exp2(1.5 * self.s[P_PH_DEPTH] * sin2pi(phase));
		let f = clamp(f, 20.0, 7000.0);
		let t = tan0(3.14159265 * f * self.inv_sr);
		(t - 1.0) / (t + 1.0)
	}

	#[inline(never)]
	fn stage_phaser(&mut self) {
		// out = mk * ((1 - m/2) x + (m/2) y): m = 1 is the classic 50/50 sum; mk makes up part of the
		// energy the notches remove. The feedback loop's average power gain is 1/(1 - fb^2): gin undoes it.
		let r = 1.0 / BLOCK as f32;
		let (m0, m1) = (self.sp[P_PH_MIX], self.s[P_PH_MIX]);
		let dm = (m1 - m0) * r;
		let mut m = m0;
		let (fb0, fb1) = (self.sp[P_PH_FB], self.s[P_PH_FB]);
		let (gin0, gin1) = (sqrt(1.0 - fb0 * fb0), sqrt(1.0 - fb1 * fb1));
		let (mut fb, mut gin) = (fb0, gin0);
		let (dfb, dgin) = ((fb1 - fb0) * r, (gin1 - gin0) * r);
		let inc = self.s[P_PH_RATE] * PH_CTRL as f32 * self.inv_sr;
		let (mut ph, mut a, mut y) = (self.ph_phase, self.ph_a, self.ph_y);
		let [mut s0, mut s1, mut s2, mut s3] = self.ph_s;
		for k in 0..BLOCK / PH_CTRL {
			ph += inc;
			ph -= ph as i32 as f32;
			let a1 = self.phaser_coef(ph);
			let da = (a1 - a) * (1.0 / PH_CTRL as f32);
			for x in self.m[k * PH_CTRL..(k + 1) * PH_CTRL].iter_mut() {
				a += da;
				m += dm;
				fb += dfb;
				gin += dgin;
				let u = gin * *x + fb * y;
				let mut t = a * u + s0;
				s0 = u - a * t;
				y = a * t + s1;
				s1 = t - a * y;
				t = a * y + s2;
				s2 = y - a * t;
				y = a * t + s3;
				s3 = t - a * y;
				*x = (1.0 + 0.35 * m) * (*x + 0.5 * m * (y - *x));
			}
			a = a1;
		}
		self.ph_phase = ph;
		self.ph_a = a;
		self.ph_y = y;
		self.ph_s = [s0, s1, s2, s3];
	}

	fn chorus_delays(&self) -> [f32; 3] {
		let base = 0.010 * self.sr;
		let a_s = self.s[P_CH_DEPTH] * 0.003 * self.sr;
		let a_f = self.s[P_CH_ENS] * 0.0004 * self.sr;
		core::array::from_fn(|k| base + a_s * sin2pi(self.ch_ps + 0.33333333 * k as f32) + a_f * sin2pi(self.ch_pf + 0.33333333 * k as f32))
	}

	#[inline(never)]
	fn stage_chorus(&mut self) {
		if !self.on_chorus {
			let (l, r) = (&mut self.l[LSEG..], &mut self.r[LSEG..]);
			for ((l, r), &m) in l.iter_mut().zip(r.iter_mut()).zip(&self.m) {
				*l = m;
				*r = m;
			}
			return;
		}
		let r = 1.0 / BLOCK as f32;
		self.ch_ps += self.s[P_CH_RATE] * BLOCK as f32 * self.inv_sr;
		self.ch_ps -= self.ch_ps as i32 as f32;
		self.ch_pf += 6.1 * BLOCK as f32 * self.inv_sr;
		self.ch_pf -= self.ch_pf as i32 as f32;
		let d1 = self.chorus_delays();
		let [da, db, dc] = self.ch_d;
		let (dda, ddb, ddc) = ((d1[0] - da) * r, (d1[1] - db) * r, (d1[2] - dc) * r);
		// mix: dry 1 -> 0.8, each side gets one tap plus the centre tap at -3 dB
		let (m0, m1) = (self.sp[P_CH_MIX], self.s[P_CH_MIX]);
		let (gd, gw) = (1.0 - 0.2 * m0, 0.55 * m0);
		let (dgd, dgw) = (-0.2 * (m1 - m0) * r, 0.55 * (m1 - m0) * r);
		let fin = self.ch_in;
		let fin1 = fmin(fin + FADE_STEP, 1.0);
		let dfin = (fin1 - fin) * r;
		self.ch_in = fin1;
		let w = self.ch_w;
		// The slots: the write at w & CH_MASK, tap k's Hermite reads at (w - di + 1 .. w - di - 2) &
		// CH_MASK, w rising by one per sample. If none of them wraps around the buffer's end in this
		// block (most blocks), the loop addresses the same slots as plain indices (identical results).
		// A tap's integer delay stays within one of its block's start and end delays (linear ramp).
		let c0 = (w & CH_MASK) as i32;
		let mut adj = [0i32; 3];
		let mut fast = c0 + BLOCK as i32 <= CH_LEN as i32;
		let d0 = [da, db, dc];
		for k in 0..3 {
			// (also false for a NaN or out of range delay: the masked path then)
			let ok = fmin(d0[k], d1[k]) >= 4.0 && fmax(d0[k], d1[k]) <= (CH_LEN - BLOCK - 8) as f32;
			let dlo = if ok { fmin(d0[k], d1[k]) as i32 - 1 } else { 0 };
			let dhi = if ok { fmax(d0[k], d1[k]) as i32 + 1 } else { 0 };
			let y = (w.wrapping_sub((dhi + 2) as u32) & CH_MASK) as i32; // lowest slot (first sample)
			fast &= ok & (y + (BLOCK as i32 - 1) + (dhi - dlo) + 3 < CH_LEN as i32);
			adj[k] = y + dhi + 2 - c0; // fast: slot = c0 + n + adj - di + t
		}
		let st = Chorus { d: [da, db, dc], dd: [dda, ddb, ddc], gd, gw, dgd, dgw, hp: self.ch_hp, hc: self.ch_hp_c, fin, dfin, w, c0, adj };
		let (buf, m, l, r) = (&mut self.ch_buf, &self.m, &mut self.l, &mut self.r);
		let (l, r) = (&mut l[LSEG..], &mut r[LSEG..]);
		let hp = if fast { chorus_run::<true>(buf, m, l, r, st) } else { chorus_run::<false>(buf, m, l, r, st) };
		self.ch_w = w.wrapping_add(BLOCK as u32);
		self.ch_hp = hp;
		self.ch_d = d1;
	}

	// gain = sqrt(1 - depth (1 - lfo) / 2): the power follows the LFO, so with stereo = 1 the sum of
	// both channels' power is constant (equal power auto-pan) and a tremolo loses less level
	fn trem_gains(&self) -> (f32, f32) {
		let d = 0.5 * self.s[P_TR_DEPTH];
		let gl = sqrt(1.0 - d * (1.0 - sin2pi(self.tr_phase)));
		let gr = sqrt(1.0 - d * (1.0 - sin2pi(self.tr_phase + 0.5 * self.s[P_TR_STEREO])));
		(gl, gr)
	}

	#[inline(never)]
	fn stage_trem(&mut self) {
		self.tr_phase += self.s[P_TR_RATE] * BLOCK as f32 * self.inv_sr;
		self.tr_phase -= self.tr_phase as i32 as f32;
		let (gl1, gr1) = self.trem_gains();
		let (mut gl, mut gr) = (self.tr_gl, self.tr_gr);
		let (dgl, dgr) = ((gl1 - gl) * (1.0 / BLOCK as f32), (gr1 - gr) * (1.0 / BLOCK as f32));
		for (l, r) in self.l[LSEG..].iter_mut().zip(self.r[LSEG..].iter_mut()) {
			gl += dgl;
			gr += dgr;
			*l *= gl;
			*r *= gr;
		}
		self.tr_gl = gl1;
		self.tr_gr = gr1;
	}

	// feedback low-pass coefficient: 1 kHz .. 12 kHz, fully open at 1
	fn dl_tone_coef(&self, tone: f32) -> f32 {
		if tone >= 0.999 { 1.0 } else { onepole(1000.0 * exp2(3.585 * tone), self.sr2) }
	}

	// echo: input self.h (half rate mono), output added to self.wl / self.wr (already scaled by the mix)
	#[inline(never)]
	fn stage_delay(&mut self) {
		let r = 1.0 / HB as f32;
		let tmax = 0.5 * DL_LEN as f32 - 8.0;
		let tt = clamp(self.s[P_DL_TIME] * 0.001 * self.sr2, 8.0, tmax);
		let (m0, m1) = (self.sp[P_DL_MIX], self.s[P_DL_MIX]);
		let mut m = m0 * (1.0 / DL_SCALE);
		let dm = (m1 - m0) * r * (1.0 / DL_SCALE);
		let (fb0, fb1) = (self.sp[P_DL_FB], self.s[P_DL_FB]);
		let (mut fb, mut fb2) = (fb0, fb0 * fb0);
		let (dfb, dfb2) = ((fb1 - fb0) * r, (fb1 * fb1 - fb0 * fb0) * r);
		let tc1 = self.dl_tone_coef(self.s[P_DL_TONE]);
		let mut tc = self.dl_tc;
		let dtc = (tc1 - tc) * r;
		self.dl_tc = tc1;
		let mut fin = self.dl_in * DL_SCALE;
		let fin1 = fmin(self.dl_in + FADE_STEP, 1.0);
		let dfin = (fin1 - self.dl_in) * r * DL_SCALE;
		self.dl_in = fin1;
		// ping-pong pan: a, b = sin, cos of (1 + pp) * pi / 4 (equal power; pp = 0: both -3 dB)
		let th = 0.125 * (1.0 + self.s[P_DL_PP]);
		let (a1, b1) = (sin2pi(th), sin2pi(0.25 - th));
		let (mut a, mut b) = (self.dl_a, self.dl_b);
		let (da, db) = ((a1 - a) * r, (b1 - b) * r);
		self.dl_a = a1;
		self.dl_b = b1;
		let (mut hp, mut lp) = (self.dl_hp, self.dl_lp);
		let hc = self.dl_hp_c;
		let mut w = self.dl_w;
		// SAFETY: the stream region init() was given, the effect's until the next init()
		let buf = unsafe { &mut (*self.stream).dl };
		// delay line read at fractional delay d (>= 2) behind write index w (sample at w = newest)
		let read = |buf: &[i16; DL_LEN], w: u32, d: f32| {
			let di = d as i32;
			let f = d - di as f32;
			let b = w.wrapping_sub(di as u32);
			let at = |o: u32| buf[(b.wrapping_add(o) & DL_MASK) as usize] as f32;
			hermite(at(1), at(0), at(u32::MAX), at(u32::MAX - 1), f)
		};
		if self.dl_xf >= 1.0 && (tt - self.dl_t).abs() > 256.0 {
			// big jump: crossfade from the old read position to the new one
			self.dl_told = self.dl_t;
			self.dl_t = tt;
			self.dl_xf = 0.0;
		}
		if self.dl_xf < 1.0 {
			let (x0, x1) = (self.dl_xf, fmin(self.dl_xf + DL_XF_STEP, 1.0));
			let mut x = x0;
			let dx = (x1 - x0) * r;
			let (tn, to) = (self.dl_t, self.dl_told);
			for j in 0..HB {
				x += dx;
				m += dm;
				a += da;
				b += db;
				fb += dfb;
				fb2 += dfb2;
				tc += dtc;
				fin += dfin;
				let (ao, bo) = (read(buf, w, to), read(buf, w, 2.0 * to));
				let (an, bn) = (read(buf, w, tn), read(buf, w, 2.0 * tn));
				let (ta, tb) = (ao + x * (an - ao), bo + x * (bn - bo));
				hp += hc * (tb - hp);
				lp += tc * ((tb - hp) - lp);
				let inp = softlimit(self.h[j] * fin + fb2 * lp, 4.0 * DL_SCALE, 3.5 * DL_SCALE);
				buf[(w.wrapping_add(1) & DL_MASK) as usize] = inp as i32 as i16;
				w = w.wrapping_add(1);
				let tbf = fb * tb;
				self.wl[j] += m * (a * ta + b * tbf);
				self.wr[j] += m * (b * ta + a * tbf);
			}
			self.dl_xf = x1;
		} else {
			// small changes glide (slew limited to 0.375 samples per sample: tape-like pitch bend)
			let t0 = self.dl_t;
			let t1 = if (tt - t0).abs() < 0.01 { tt } else { t0 + clamp((tt - t0) * 0.15, -6.0, 6.0) };
			let mut t = t0;
			let dt = (t1 - t0) * r;
			for j in 0..HB {
				t += dt;
				m += dm;
				a += da;
				b += db;
				fb += dfb;
				fb2 += dfb2;
				tc += dtc;
				fin += dfin;
				let (ta, tb) = (read(buf, w, t), read(buf, w, 2.0 * t));
				hp += hc * (tb - hp);
				lp += tc * ((tb - hp) - lp);
				let inp = softlimit(self.h[j] * fin + fb2 * lp, 4.0 * DL_SCALE, 3.5 * DL_SCALE);
				buf[(w.wrapping_add(1) & DL_MASK) as usize] = inp as i32 as i16;
				w = w.wrapping_add(1);
				let tbf = fb * tb;
				self.wl[j] += m * (a * ta + b * tbf);
				self.wr[j] += m * (b * ta + a * tbf);
			}
			self.dl_t = t1;
		}
		self.dl_hp = hp;
		self.dl_lp = lp;
		self.dl_w = w;
	}

	// decay: gain per sample for the RT60, applied per tank segment; decay diffusion 2 as Dattorro;
	// damping; input low cut
	fn rv_coefs(&self) -> [f32; 7] {
		let sr2 = self.sr2;
		let len = &self.rv_len;
		let lg = -9.9657843 / (self.s[P_RV_DECAY] * sr2); // log2 of the gain per sample
		let k0 = exp2(lg * (len[RV_LAP1] + len[RV_LD1]) as f32);
		let k1 = exp2(lg * (len[RV_LAP2] + len[RV_LD2]) as f32);
		let k2 = exp2(lg * (len[RV_RAP1] + len[RV_RD1]) as f32);
		let k3 = exp2(lg * (len[RV_RAP2] + len[RV_RD2]) as f32);
		let k4 = clamp(0.5 * (k0 + k2) + 0.15, 0.25, 0.5);
		let k5 = exp2(-9.0647202 * 12000.0 * exp2(-5.0 * self.s[P_RV_DAMP]) / sr2);
		let k6 = onepole(self.s[P_RV_LOWCUT], sr2);
		[k0, k1, k2, k3, k4, k5, k6]
	}

	// the reverb loop's ring accesses (stage_reverb) from the geometry
	fn rv_accesses(&mut self) {
		let (o, len) = (&self.rv_off, &self.rv_len);
		let mut off = [0i32; RA_N];
		let (mut rlo, mut rhi) = ([0i32; RA_N], [0i32; RA_N]);
		off[RA_AP0] = o[RV_AP1] + len[RV_AP1];
		off[RA_AP0W] = o[RV_AP1];
		off[RA_AP1] = o[RV_AP2] + len[RV_AP2];
		off[RA_AP1W] = o[RV_AP2];
		off[RA_AP2] = o[RV_AP3] + len[RV_AP3];
		off[RA_AP2W] = o[RV_AP3];
		off[RA_AP3] = o[RV_AP4] + len[RV_AP4];
		off[RA_AP3W] = o[RV_AP4];
		off[RA_FROML] = o[RV_LD2] + len[RV_LD2];
		off[RA_FROMR] = o[RV_RD2] + len[RV_RD2];
		off[RA_LAM] = o[RV_LAP1];
		off[RA_LAW] = o[RV_LAP1];
		off[RA_LDM] = o[RV_LD1];
		off[RA_LDW] = o[RV_LD1];
		off[RA_LB] = o[RV_LAP2] + len[RV_LAP2];
		off[RA_LBW] = o[RV_LAP2];
		off[RA_LEW] = o[RV_LD2];
		off[RA_RAM] = o[RV_RAP1];
		off[RA_RAW] = o[RV_RAP1];
		off[RA_RDM] = o[RV_RD1];
		off[RA_RDW] = o[RV_RD1];
		off[RA_RB] = o[RV_RAP2] + len[RV_RAP2];
		off[RA_RBW] = o[RV_RAP2];
		off[RA_REW] = o[RV_RD2];
		off[RA_TL..RA_TL + RV_NTAPS].copy_from_slice(&self.rv_tl);
		off[RA_TR..RA_TR + RV_NTAPS].copy_from_slice(&self.rv_tr);
		// modulated reads: Hermite taps -1 .. +2 around the integer delay, which stays within
		// RV_EXC (+ rounding) of the line length (as the ring layout's extra room assumes)
		for (m, line) in [(RA_LAM, RV_LAP1), (RA_LDM, RV_LD1), (RA_RAM, RV_RAP1), (RA_RDM, RV_RD1)] {
			rlo[m] = len[line] - RV_EXC - 4;
			rhi[m] = len[line] + RV_EXC + 4;
		}
		for k in 0..RA_N {
			self.rv_ao[k] = off[k] + rlo[k];
			self.rv_lo[k] = rlo[k];
			self.rv_sp[k] = rhi[k] - rlo[k];
		}
	}

	// reverb: input self.h + echo, output added to self.wl / self.wr (scaled by the mix)
	#[inline(never)]
	fn stage_reverb(&mut self) {
		let r = 1.0 / HB as f32;
		let sr2 = self.sr2;
		// pre-delay: glide, slew limited to 0.375 samples per sample
		let pt = clamp(self.s[P_RV_PRE] * 0.001 * sr2, 0.0, (PD_LEN - 4) as f32);
		let p0 = self.pd_t;
		let p1 = if (pt - p0).abs() < 0.01 { pt } else { p0 + clamp((pt - p0) * 0.2, -6.0, 6.0) };
		self.pd_t = p1;
		// tank coefficients, ramped per sample from the previous block's
		let k1 = self.rv_coefs();
		let k0 = self.rv_k;
		self.rv_k = k1;
		let fin = self.rv_in;
		let fin1 = fmin(fin + FADE_STEP, 1.0);
		self.rv_in = fin1;
		// modulation LFOs (0.62 and 0.77 Hz), interpolated over the block
		self.rv_ph[0] += 0.62 * HB as f32 / sr2;
		self.rv_ph[0] -= self.rv_ph[0] as i32 as f32;
		self.rv_ph[1] += 0.77 * HB as f32 / sr2;
		self.rv_ph[1] -= self.rv_ph[1] as i32 as f32;
		let len = self.rv_len;
		let exc = self.s[P_RV_MOD] * RV_EXC as f32;
		let ml1 = len[RV_LAP1] as f32 + exc * sin2pi(self.rv_ph[0]);
		let mr1 = len[RV_RAP1] as f32 + exc * sin2pi(self.rv_ph[1] + 0.25);
		// the long delays get a smaller, slower modulation too: smears the remaining tank modes
		let nl1 = len[RV_LD1] as f32 + RV_DEXC * exc * sin2pi(self.rv_ph[1] + 0.6);
		let nr1 = len[RV_RD1] as f32 + RV_DEXC * exc * sin2pi(self.rv_ph[0] + 0.85);
		let m0 = self.rv_m;
		let m1 = [ml1, mr1, nl1, nr1];
		self.rv_m = m1;
		let (g0, g1) = (self.sp[P_RV_MIX] * RV_OUT, self.s[P_RV_MIX] * RV_OUT);

		// The ring accesses of the loop, each at (p + offset [+ rel]) & RV_MASK with p decrementing by
		// one per sample (rel: the modulated reads' variable part, within [rlo, rhi] of the access).
		// In most blocks (~97%) no access's slots wrap around the end of the ring: the loop then
		// addresses the same slots as plain indices from the block's first one, without the masks
		// (the same reads and writes in the same order: identical results).
		let p = self.rv_p;
		let q0 = (p & RV_MASK) as i32;
		let mut off = [0i32; RA_N];
		let mut fast = true;
		for k in 0..RA_N {
			// lowest slot at the block's start; over the block the slots run down HB - 1 below it
			let y = (p.wrapping_add(self.rv_ao[k] as u32) & RV_MASK) as i32;
			fast &= (y >= HB as i32 - 1) & (y + self.rv_sp[k] < RV_LEN as i32);
			off[k] = y - self.rv_lo[k] - q0;
		}
		// (the modulated delays stay within RV_EXC of their line lengths; anything else, NaN included,
		// takes the masked path, which can never index outside the ring)
		{
			let mx = (RV_EXC + 1) as f32;
			let lines = [len[RV_LAP1] as f32, len[RV_RAP1] as f32, len[RV_LD1] as f32, len[RV_RD1] as f32];
			for k in 0..4 {
				fast &= ((m0[k] - lines[k]).abs() <= mx) & ((m1[k] - lines[k]).abs() <= mx);
			}
		}
		if !fast {
			for k in 0..RA_N {
				off[k] = self.rv_ao[k] - self.rv_lo[k];
			}
		}
		let ramp = Ramps {
			p: p0,
			dp: (p1 - p0) * r,
			m: m0,
			dm: core::array::from_fn(|k| (m1[k] - m0[k]) * r),
			g: g0,
			dg: (g1 - g0) * r,
			fin,
			dfin: (fin1 - fin) * r,
			k: k0,
			dk: core::array::from_fn(|k| (k1[k] - k0[k]) * r),
		};
		if fast { self.reverb_run::<true>(ramp, &off) } else { self.reverb_run::<false>(ramp, &off) }
	}

	/// the reverb's sample loop; FAST: the ring's slots as plain indices (stage_reverb checked them)
	#[inline(always)]
	fn reverb_run<const FAST: bool>(&mut self, rp: Ramps, off: &[i32; RA_N]) {
		let Ramps { mut p, dp, m: [mut ml, mut mr, mut nl, mut nr], dm: [dml, dmr, dnl, dnr], mut g, dg, mut fin, dfin, k, dk } = rp;
		let [mut gl1, mut gl2, mut gr1, mut gr2, mut dd2, mut damp, mut lc_c] = k;
		let [dgl1, dgl2, dgr1, dgr2, ddd2, ddamp, dlc] = dk;
		// SAFETY: the regions init() was given, the effect's until the next init()
		let (ring, pd) = unsafe { (&mut (*self.bulk).rv, &mut (*self.stream).pd) };
		let (mut lc, mut dl, mut dr) = (self.rv_lc, self.rv_dl, self.rv_dr);
		let (mut ptr, mut pw) = (self.rv_p, self.pd_w);
		let mut q = (ptr & RV_MASK) as i32; // fast: index of ptr's slot
		for j in 0..HB {
			// the slot of access a (+ rel) at this sample
			macro_rules! at {
				($a:expr, $rel:expr) => {
					(*if FAST {
						slot!(ring, q + off[$a] + $rel)
					} else {
						&mut ring[(ptr.wrapping_add((off[$a] + $rel) as u32) & RV_MASK) as usize]
					})
				};
			}
			p += dp;
			ml += dml;
			mr += dmr;
			nl += dnl;
			nr += dnr;
			g += dg;
			fin += dfin;
			gl1 += dgl1;
			gl2 += dgl2;
			gr1 += dgr1;
			gr2 += dgr2;
			dd2 += ddd2;
			damp += ddamp;
			lc_c += dlc;
			// input: mono + echo, pre-delay (linear interpolation), low cut
			pd[(pw & PD_MASK) as usize] = fin * (self.h[j] + 0.5 * (self.wl[j] + self.wr[j]));
			let pi = p as i32;
			let pf = p - pi as f32;
			let p0 = pd[(pw.wrapping_sub(pi as u32) & PD_MASK) as usize];
			let p1 = pd[(pw.wrapping_sub(pi as u32).wrapping_sub(1) & PD_MASK) as usize];
			pw = pw.wrapping_add(1);
			let mut x = p0 + pf * (p1 - p0);
			lc += lc_c * (x - lc);
			x -= lc;
			// input diffusion
			let mut z = at!(RA_AP0, 0);
			let mut v = x - 0.75 * z;
			at!(RA_AP0W, 0) = v;
			x = z + 0.75 * v;
			z = at!(RA_AP1, 0);
			v = x - 0.75 * z;
			at!(RA_AP1W, 0) = v;
			x = z + 0.75 * v;
			z = at!(RA_AP2, 0);
			v = x - 0.625 * z;
			at!(RA_AP2W, 0) = v;
			x = z + 0.625 * v;
			z = at!(RA_AP3, 0);
			v = x - 0.625 * z;
			at!(RA_AP3W, 0) = v;
			x = z + 0.625 * v;
			// tank outputs from the previous trip around
			let (from_l, from_r) = (at!(RA_FROML, 0), at!(RA_FROMR, 0));
			// left half: modulated allpass, delay, damping, decay, allpass, delay
			{
				let mut a = x + gr2 * from_r;
				let di = ml as i32;
				let f = ml - di as f32;
				z = hermite(at!(RA_LAM, di - 1), at!(RA_LAM, di), at!(RA_LAM, di + 1), at!(RA_LAM, di + 2), f);
				v = a + 0.7 * z;
				at!(RA_LAW, 0) = v;
				a = z - 0.7 * v;
				at!(RA_LDW, 0) = a;
				let ni = nl as i32;
				let nf = nl - ni as f32;
				let c = hermite(at!(RA_LDM, ni - 1), at!(RA_LDM, ni), at!(RA_LDM, ni + 1), at!(RA_LDM, ni + 2), nf);
				dl = c + damp * (dl - c);
				a = gl1 * dl;
				z = at!(RA_LB, 0);
				v = a - dd2 * z;
				at!(RA_LBW, 0) = v;
				a = z + dd2 * v;
				at!(RA_LEW, 0) = a;
			}
			// right half
			{
				let mut a = x + gl2 * from_l;
				let di = mr as i32;
				let f = mr - di as f32;
				z = hermite(at!(RA_RAM, di - 1), at!(RA_RAM, di), at!(RA_RAM, di + 1), at!(RA_RAM, di + 2), f);
				v = a + 0.7 * z;
				at!(RA_RAW, 0) = v;
				a = z - 0.7 * v;
				at!(RA_RDW, 0) = a;
				let ni = nr as i32;
				let nf = nr - ni as f32;
				let c = hermite(at!(RA_RDM, ni - 1), at!(RA_RDM, ni), at!(RA_RDM, ni + 1), at!(RA_RDM, ni + 2), nf);
				dr = c + damp * (dr - c);
				a = gr1 * dr;
				z = at!(RA_RB, 0);
				v = a - dd2 * z;
				at!(RA_RBW, 0) = v;
				a = z + dd2 * v;
				at!(RA_REW, 0) = a;
			}
			// output taps, signs + + - + - - - (both channels)
			let yl = (at!(RA_TL, 0) + at!(RA_TL + 1, 0) + at!(RA_TL + 3, 0))
				- (at!(RA_TL + 2, 0) + at!(RA_TL + 4, 0) + at!(RA_TL + 5, 0) + at!(RA_TL + 6, 0));
			let yr = (at!(RA_TR, 0) + at!(RA_TR + 1, 0) + at!(RA_TR + 3, 0))
				- (at!(RA_TR + 2, 0) + at!(RA_TR + 4, 0) + at!(RA_TR + 5, 0) + at!(RA_TR + 6, 0));
			ptr = ptr.wrapping_sub(1);
			q -= 1;
			self.wl[j] += g * yl;
			self.wr[j] += g * yr;
		}
		self.rv_p = ptr;
		self.pd_w = pw;
		self.rv_lc = lc;
		self.rv_dl = dl;
		self.rv_dr = dr;
	}

	#[inline(never)]
	fn stage_half(&mut self) {
		let mut mono = [0.0f32; BLOCK];
		for ((m, &l), &r) in mono.iter_mut().zip(&self.l[LSEG..]).zip(&self.r[LSEG..]) {
			*m = 0.5 * (l + r);
		}
		self.hb_dn.down(&mono, &mut self.h);
		self.wl = [0.0; HB];
		self.wr = [0.0; HB];
		if self.on_delay {
			self.stage_delay();
		}
		if self.on_reverb {
			self.stage_reverb();
		}
		self.hb_upl.up_add(&self.wl, &mut self.l[LSEG..]);
		self.hb_upr.up_add(&self.wr, &mut self.r[LSEG..]);
	}

	// width, level, look-ahead limiter; false if a non-finite value was found
	#[inline(never)]
	fn stage_out(&mut self, out_l: &mut [f32; BLOCK], out_r: &mut [f32; BLOCK]) -> bool {
		let r = 1.0 / BLOCK as f32;
		let (w0, w1) = (self.sp[P_WIDTH], self.s[P_WIDTH]);
		let (v0, v1) = (self.sp[P_LEVEL], self.s[P_LEVEL]);
		if w0 != 1.0 || w1 != 1.0 || v0 != 1.0 || v1 != 1.0 {
			// L' = v (M + w S), R' = v (M - w S): gains for L, R
			let (mut w, mut v) = (w0, v0);
			let (dw, dv) = ((w1 - w0) * r, (v1 - v0) * r);
			for (l, rr) in self.l[LSEG..].iter_mut().zip(self.r[LSEG..].iter_mut()) {
				w += dw;
				v += dv;
				let a = 0.5 * v * (1.0 + w);
				let b = 0.5 * v * (1.0 - w);
				let (x, y) = (*l, *rr);
				*l = a * x + b * y;
				*rr = b * x + a * y;
			}
		}
		// segment peaks of the new block (two segments)
		let mut pk = [0.0f32; 2];
		let mut sum = 0.0f32;
		for (s, pk) in pk.iter_mut().enumerate() {
			let mut m = 0.0f32;
			let at = LSEG + s * LSEG;
			for (&l, &r) in self.l[at..at + LSEG].iter().zip(&self.r[at..at + LSEG]) {
				let (al, ar) = (l.abs(), r.abs());
				sum += al + ar;
				m = fmax(m, fmax(al, ar));
			}
			*pk = m;
		}
		if !(sum < 1e7) {
			return false;
		}
		let (g1, g2) = (limiter_gain(pk[0]), limiter_gain(pk[1]));
		let rel = self.lim_rel;
		let b0 = self.lim_b;
		let b1 = fmin(fmin(self.lim_g0, g1), b0 + (1.0 - b0) * rel);
		let b2 = fmin(fmin(g1, g2), b1 + (1.0 - b1) * rel);
		// output the pending segment (from the previous block) and the first new one
		let mut gn = b0;
		let mut dgn = (b1 - b0) * (1.0 / LSEG as f32);
		for n in 0..BLOCK {
			if n == LSEG {
				gn = b1;
				dgn = (b2 - b1) * (1.0 / LSEG as f32);
			}
			gn += dgn;
			out_l[n] = clamp(gn * self.l[n], -CEILING, CEILING) * SCALE;
			out_r[n] = clamp(gn * self.r[n], -CEILING, CEILING) * SCALE;
		}
		self.lim_g0 = g2;
		self.lim_b = b2;
		self.l.copy_within(BLOCK.., 0);
		self.r.copy_within(BLOCK.., 0);
		true
	}

	// ---------------------------------------------------------------------------------------------
	// State management

	fn clear_buffers_now(&mut self) {
		// SAFETY: the regions init() was given, the effect's until the next init()
		let (st, bk) = unsafe { (&mut *self.stream, &mut *self.bulk) };
		st.dl.fill(0);
		st.pd.fill(0.0);
		bk.rv.fill(0.0);
	}

	fn reset_states(&mut self) {
		self.on_drive = false;
		self.on_tilt = false;
		self.on_phaser = false;
		self.on_chorus = false;
		self.on_trem = false;
		self.on_delay = false;
		self.on_reverb = false;
		self.clr_dl = -1;
		self.clr_pd = -1;
		self.clr_rv = -1;
		self.m = [0.0; BLOCK];
		self.l = [0.0; LSEG + BLOCK];
		self.r = [0.0; LSEG + BLOCK];
		self.ch_buf = [0.0; CH_LEN];
		self.lim_g0 = 1.0;
		self.lim_b = 1.0;
		self.ph_phase = 0.0;
		self.ch_ps = 0.0;
		self.ch_pf = 0.0;
		self.tr_phase = 0.0;
		self.rv_ph = [0.0, 0.5];
		self.ch_w = 0;
		self.dl_w = 0;
		self.rv_p = 0;
		self.pd_w = 0;
	}

	// a stage is turned on: start from a clean state at the current parameter values (no ramps)
	fn start_drive(&mut self) {
		// (the shape at the value now, the saturated path faded in from 0: silence stays silence)
		[self.dr_k, self.dr_mk, self.dr_b, self.dr_yb, _] = drive_shape(self.s[P_DRIVE]);
		self.dr_w = 0.0;
		self.dr_dcx = 0.0;
		self.dr_dcy = 0.0;
	}
	fn start_tilt(&mut self) {
		self.tl_gl = 1.0;
		self.tl_gh = 1.0;
		self.tl_lp = 0.0;
	}
	fn start_phaser(&mut self) {
		self.ph_a = self.phaser_coef(self.ph_phase);
		self.ph_y = 0.0;
		self.ph_s = [0.0; 4];
	}
	fn start_chorus(&mut self) {
		self.ch_buf = [0.0; CH_LEN];
		self.ch_d = self.chorus_delays();
		self.ch_hp = 0.0;
		self.ch_in = 0.0;
	}
	fn start_trem(&mut self) {
		self.tr_gl = 1.0;
		self.tr_gr = 1.0;
	}
	fn start_delay(&mut self) {
		let t = clamp(self.s[P_DL_TIME] * 0.001 * self.sr2, 8.0, 0.5 * DL_LEN as f32 - 8.0);
		self.dl_t = t;
		self.dl_told = t;
		self.dl_xf = 1.0;
		self.dl_hp = 0.0;
		self.dl_lp = 0.0;
		self.dl_in = 0.0;
		self.dl_tc = self.dl_tone_coef(self.s[P_DL_TONE]);
		let th = 0.125 * (1.0 + self.s[P_DL_PP]);
		self.dl_a = sin2pi(th);
		self.dl_b = sin2pi(0.25 - th);
	}
	fn start_reverb(&mut self) {
		self.pd_t = clamp(self.s[P_RV_PRE] * 0.001 * self.sr2, 0.0, (PD_LEN - 4) as f32);
		self.rv_lc = 0.0;
		self.rv_dl = 0.0;
		self.rv_dr = 0.0;
		self.rv_in = 0.0;
		self.rv_k = self.rv_coefs();
		let len = &self.rv_len;
		self.rv_m = [len[RV_LAP1] as f32, len[RV_RAP1] as f32, len[RV_LD1] as f32, len[RV_RD1] as f32];
	}
	fn start_half(&mut self) {
		self.hb_dn = HbState::default();
		self.hb_upl = HbState::default();
		self.hb_upr = HbState::default();
	}

	// background clearing of a stopped stage's memory, a chunk per block
	fn clear_step(&mut self) {
		const CHUNK: i32 = 1024;
		// SAFETY: the regions init() was given, the effect's until the next init()
		let (st, bk) = unsafe { (&mut *self.stream, &mut *self.bulk) };
		if self.clr_dl >= 0 {
			// (two samples a word in the C++; the same slots)
			let end = (self.clr_dl + CHUNK).min(DL_LEN as i32 / 2);
			st.dl[2 * self.clr_dl as usize..2 * end as usize].fill(0);
			self.clr_dl = if end < DL_LEN as i32 / 2 { end } else { -1 };
		}
		if self.clr_rv >= 0 {
			let end = (self.clr_rv + CHUNK).min(RV_LEN as i32);
			bk.rv[self.clr_rv as usize..end as usize].fill(0.0);
			self.clr_rv = if end < RV_LEN as i32 { end } else { -1 };
		} else if self.clr_pd >= 0 {
			let end = (self.clr_pd + CHUNK).min(PD_LEN as i32);
			st.pd[self.clr_pd as usize..end as usize].fill(0.0);
			self.clr_pd = if end < PD_LEN as i32 { end } else { -1 };
		}
	}

	// the smoothed parameters toward the live values (stored by the write rule: in range, no NaN)
	// (the first block after init or reset: no glide, nothing has played to glide from)
	fn update_controls(&mut self, values: &Values) {
		let byp = values.get(P_BYPASS) >= 0.5;
		let a = self.smooth_a;
		let fresh = self.fresh;
		self.fresh = false;
		for (i, pi) in INFO.iter().enumerate() {
			let v = values.get(i);
			let t = if byp && pi.off != NO_OFF { pi.off } else { v };
			let s0 = if fresh { t } else { self.s[i] };
			self.sp[i] = s0;
			// (at its target already: t, as the glide and its snap give it, signed zeros too)
			let s = if pi.smooth && t != s0 {
				let s = s0 + (t - s0) * a;
				if (t - s).abs() < TOL[i] { t } else { s }
			} else {
				t
			};
			self.s[i] = s;
		}
	}

	fn update_stages(&mut self) {
		let dr = self.s[P_DRIVE] > 0.0;
		let tl = self.s[P_TILT] != 0.0;
		let ph = self.s[P_PH_MIX] > 0.0;
		let ch = self.s[P_CH_MIX] > 0.0;
		let tr = self.s[P_TR_DEPTH] > 0.0;
		// (a stopped delay or reverb starts again only once its memory is clean: what it held before
		// it stopped never plays; the clearing takes up to 20 blocks, 13 ms)
		let dl = self.s[P_DL_MIX] > 0.0 && (self.on_delay || self.clr_dl < 0);
		let rv = self.s[P_RV_MIX] > 0.0 && (self.on_reverb || (self.clr_rv < 0 && self.clr_pd < 0));
		if dr && !self.on_drive {
			self.start_drive();
		}
		if tl && !self.on_tilt {
			self.start_tilt();
		}
		if ph && !self.on_phaser {
			self.start_phaser();
		}
		if ch && !self.on_chorus {
			self.start_chorus();
		}
		if tr && !self.on_trem {
			self.start_trem();
		}
		if (dl || rv) && !(self.on_delay || self.on_reverb) {
			self.start_half();
		}
		if dl && !self.on_delay {
			self.start_delay();
		}
		if rv && !self.on_reverb {
			self.start_reverb();
		}
		if !dl && self.on_delay {
			self.clr_dl = 0;
		}
		if !rv && self.on_reverb {
			self.clr_rv = 0;
			self.clr_pd = 0;
		}
		self.on_drive = dr;
		self.on_tilt = tl;
		self.on_phaser = ph;
		self.on_chorus = ch;
		self.on_trem = tr;
		self.on_delay = dl;
		self.on_reverb = rv;
	}

	// the rate's constants and the reverb's geometry; every stage stopped, the memory cleared
	fn start(&mut self, sample_rate: i32) {
		self.rate = sample_rate;
		self.stages = (sample_rate > MAX_INNER_RATE) as u32 + (sample_rate > 2 * MAX_INNER_RATE) as u32;
		self.part = 0;
		self.rc_dn = [HbState::default(); 2];
		self.rc_upl = [HbState::default(); 2];
		self.rc_upr = [HbState::default(); 2];
		self.yl = [0.0; BLOCK];
		self.yr = [0.0; BLOCK];
		let sr = sample_rate as f32 / (1 << self.stages) as f32;
		self.sr = sr;
		self.sr2 = 0.5 * sr;
		self.inv_sr = 1.0 / sr;
		self.smooth_a = 1.0 - exp2(-1.4426950 * BLOCK as f32 / (0.02 * sr)); // 20 ms
		self.lim_rel = 1.0 - exp2(-1.4426950 * LSEG as f32 / (0.15 * sr)); // 150 ms release
		self.dr_dc_r = 1.0 - 6.2831853 * 8.0 / sr;
		self.tl_c = onepole(700.0, sr);
		self.ch_hp_c = onepole(120.0, sr);
		self.dl_hp_c = onepole(100.0, self.sr2);
		self.guard_trips = 0;
		// reverb geometry: the lines at the half rate, laid out in the ring one after another (at
		// every rate the ring holds them: rv_ring_fits)
		let f = rv_scale(self.sr2);
		self.rv_off[0] = 0;
		for k in 0..RV_NLINES {
			self.rv_len[k] = rv_line(k, f);
			if k + 1 < RV_NLINES {
				self.rv_off[k + 1] = self.rv_off[k] + self.rv_len[k] + rv_extra(k);
			}
		}
		for k in 0..RV_NTAPS {
			self.rv_tl[k] = self.rv_off[RV_TAPS_L[k].0] + (RV_TAPS_L[k].1 as f32 * f + 0.5) as i32;
			self.rv_tr[k] = self.rv_off[RV_TAPS_R[k].0] + (RV_TAPS_R[k].1 as f32 * f + 0.5) as i32;
		}
		self.rv_accesses();
		self.reset_states();
		self.clear_buffers_now();
	}

	// one block (Fx::process)
	pub(crate) fn process(&mut self, values: &Values, input: &[f32; BLOCK], out_l: &mut [f32; BLOCK], out_r: &mut [f32; BLOCK]) {
		// (subnormals flushed, as a component's process flushes them: a tail never slows the CPU,
		// whatever the host's mode)
		let _ftz = ScopedNoDenormals::new(true);
		if self.stages == 0 {
			self.m = *input;
			self.block(values, out_l, out_r);
			return;
		}
		// Above MAX_INNER_RATE: this call's input down to the effects' rate, into its part of the
		// block (which runs once its last part is in), and the last block's next part up to the
		// host's rate (out: a block's parts later than in, 2^stages - 1 of them)
		let (k, part) = (self.stages as usize, self.part as usize);
		let n = BLOCK >> k;
		let mut x = [0.0f32; BLOCK];
		for (x, &v) in x.iter_mut().zip(input) {
			*x = clamp(v, -16.0 * SCALE, 16.0 * SCALE); // (NaN too: the filters' state stays finite)
		}
		let mut len = BLOCK;
		for st in &mut self.rc_dn[..k] {
			let mut h = [0.0f32; BLOCK / 2];
			st.down(&x[..len], &mut h[..len / 2]);
			len /= 2;
			x[..len].copy_from_slice(&h[..len]);
		}
		self.m[part * n..(part + 1) * n].copy_from_slice(&x[..n]);
		let next = (part + 1) % (1 << k);
		if next == 0 {
			let (mut yl, mut yr) = ([0.0; BLOCK], [0.0; BLOCK]);
			self.block(values, &mut yl, &mut yr);
			(self.yl, self.yr) = (yl, yr);
		}
		self.part = next as u32;
		let at = next * n;
		interpolate(&mut self.rc_upl[..k], &self.yl[at..at + n], out_l);
		interpolate(&mut self.rc_upr[..k], &self.yr[at..at + n], out_r);
	}

	// Fx::hold_frames
	fn hold_frames(&self) -> u32 {
		let mut half = 0.0f32; // at the half rate
		if self.on_delay {
			let target = clamp(self.s[P_DL_TIME] * 0.001 * self.sr2, 8.0, 0.5 * DL_LEN as f32 - 8.0);
			half += 2.0 * fmax(fmax(self.dl_t, self.dl_told), target);
		}
		if self.on_reverb {
			let pre = clamp(self.s[P_RV_PRE] * 0.001 * self.sr2, 0.0, (PD_LEN - 4) as f32);
			half += fmax(self.pd_t, pre) + (self.rv_off[RV_NLINES - 1] + self.rv_len[RV_NLINES - 1]) as f32;
		}
		let inner = 2.0 * half + (CH_LEN + LSEG + BLOCK) as f32;
		(inner as u32 + BLOCK as u32) << self.stages
	}

	// one block at the effects' rate: self.m in (the output's scale), out
	fn block(&mut self, values: &Values, out_l: &mut [f32; BLOCK], out_r: &mut [f32; BLOCK]) {
		self.update_controls(values);
		self.update_stages();
		for m in self.m.iter_mut() {
			*m = clamp(*m * (1.0 / SCALE), -16.0, 16.0); // (also maps NaN to a number)
		}
		if self.on_drive || self.on_tilt {
			self.stage_drive();
		}
		if self.on_phaser {
			self.stage_phaser();
		}
		self.stage_chorus();
		if self.on_trem {
			self.stage_trem();
		}
		if self.on_delay || self.on_reverb {
			self.stage_half();
		}
		if !self.stage_out(out_l, out_r) {
			// guard: something went non-finite. Start over from silence (clears all memory at once).
			self.guard_trips += 1;
			self.reset_states();
			self.clear_buffers_now();
			out_l.fill(0.0);
			out_r.fill(0.0);
			return;
		}
		self.clear_step();
	}

	// from silence, every stage stopped: the next block starts the ones its values run, at those
	// values
	fn restart(&mut self, sample_rate: i32) {
		self.start(sample_rate);
		self.fresh = true;
	}
}

/// the sample rates the effects run at: a component's (awva_component::shim), so every host that
/// plays a component can play them after it
pub const RATES: core::ops::RangeInclusive<i32> = MIN_RATE..=MAX_RATE;

impl Fx {
	/// Makes the effect in the region hot, from silence at a sample rate, every parameter at its
	/// default; the regions are the effect's until the next init(). False: a rate outside RATES,
	/// nothing written (the region is no effect).
	///
	/// # Safety
	/// hot, stream and bulk point to regions of their types' sizes and alignment (any contents:
	/// init writes them), for this effect alone until the next init(), and no other thread reads
	/// hot while init() runs
	#[must_use]
	pub unsafe fn init(hot: *mut Fx, stream: *mut Stream, bulk: *mut Bulk, sample_rate: i32) -> bool {
		if !RATES.contains(&sample_rate) {
			return false;
		}
		// SAFETY: the caller's region; zero bytes are a valid value of every field (numbers, bools,
		// null pointers), which init then writes
		let fx = unsafe {
			hot.write_bytes(0, 1);
			&mut *hot
		};
		for (i, pi) in INFO.iter().enumerate() {
			fx.values.set(i, pi.d.def);
		}
		fx.core.stream = stream;
		fx.core.bulk = bulk;
		fx.core.restart(sample_rate);
		true
	}

	/// back to silence at another sample rate, the parameters kept (the regions too); false: a rate
	/// outside RATES, nothing changed
	#[must_use]
	pub fn set_rate(&mut self, sample_rate: i32) -> bool {
		let ok = RATES.contains(&sample_rate);
		if ok {
			self.core.restart(sample_rate);
		}
		ok
	}

	/// back to silence, the parameters kept
	pub fn reset(&mut self) {
		self.core.restart(self.core.rate);
	}

	/// One block, at the output's scale (nominal +-1): the mono input, the stereo output.
	pub fn process(&mut self, input: &[f32; BLOCK], out_l: &mut [f32; BLOCK], out_r: &mut [f32; BLOCK]) {
		self.core.process(&self.values, input, out_l, out_r);
	}

	/// parameter i's live value (0 past the last)
	pub fn param(&self, i: usize) -> f32 {
		self.values.get(i)
	}

	/// a write by the one rule every host uses (stored_value: NaN ignored, clamped, rounded unless
	/// continuous); false: nothing written
	pub fn set_param(&mut self, i: usize, v: f32) -> bool {
		self.values.set(i, v)
	}

	/// how long a sound can stay inside the effect without reaching its output, frames at the
	/// host's rate: the delay's second tap (at its time now and where it glides to), the
	/// pre-delay, the plate's lines (one trip through them all), the chorus line, the limiter's
	/// look-ahead and a block. A host that lets an instance sleep when its output has been quiet
	/// waits this long on top, or an echo still inside would be cut (and play stale at the wake).
	pub fn hold_frames(&self) -> u32 {
		self.core.hold_frames()
	}

	/// how many times the guard started the effects over from silence (a non-finite value)
	pub fn guard_trips(&self) -> u32 {
		self.core.guard_trips
	}

	/// the values of the effect at hot, alone (the C ABI's reads and writes: no reference to the
	/// state is formed, which the audio thread may hold)
	///
	/// # Safety
	/// an initialized effect
	#[cfg(any(feature = "abi", test))]
	pub(crate) unsafe fn values<'a>(hot: *mut Fx) -> &'a Values {
		// SAFETY: the caller's initialized effect
		unsafe { &*core::ptr::addr_of!((*hot).values) }
	}

	/// the values and the audio thread's state, apart (the C ABI's process)
	///
	/// # Safety
	/// an initialized effect, its state used by this thread alone while the references live
	#[cfg(any(feature = "abi", test))]
	pub(crate) unsafe fn parts<'a>(hot: *mut Fx) -> (&'a Values, &'a mut Core) {
		// SAFETY: the caller's initialized effect; the two fields are disjoint
		unsafe { (Self::values(hot), &mut *core::ptr::addr_of_mut!((*hot).core)) }
	}
}

/// the chorus loop's ramps and slots (stage_chorus)
struct Chorus {
	d: [f32; 3],
	dd: [f32; 3],
	gd: f32,
	gw: f32,
	dgd: f32,
	dgw: f32,
	hp: f32,
	hc: f32,
	fin: f32,
	dfin: f32,
	w: u32,
	c0: i32,
	adj: [i32; 3],
}

/// the chorus's sample loop (stage_chorus), FAST: the slots as plain indices (stage_chorus checked
/// them); the high-pass's state after it
#[inline(always)]
fn chorus_run<const FAST: bool>(buf: &mut [f32; CH_LEN], m: &[f32; BLOCK], l: &mut [f32], r: &mut [f32], c: Chorus) -> f32 {
	let Chorus { d: [mut da, mut db, mut dc], dd: [dda, ddb, ddc], mut gd, mut gw, dgd, dgw, mut hp, hc, mut fin, dfin, mut w, c0, adj } =
		c;
	// tap k at delay d: Hermite between the slots behind the write, as the C++ (FAST: from its base
	// slot c0 + adj[k], n samples on)
	let tap = |buf: &[f32; CH_LEN], n: usize, k: usize, w: u32, d: f32| {
		let di = d as i32;
		let f = d - di as f32;
		if FAST {
			let t = c0 + adj[k] + n as i32 - di;
			hermite(get!(buf, t + 1), get!(buf, t), get!(buf, t - 1), get!(buf, t - 2), f)
		} else {
			let b = w.wrapping_sub(di as u32);
			let at = |o: u32| buf[(b.wrapping_add(o) & CH_MASK) as usize];
			hermite(at(1), at(0), at(u32::MAX), at(u32::MAX - 1), f)
		}
	};
	for (n, ((&x, l), r)) in m.iter().zip(l.iter_mut()).zip(r.iter_mut()).enumerate() {
		da += dda;
		db += ddb;
		dc += ddc;
		gd += dgd;
		gw += dgw;
		fin += dfin;
		hp += hc * (x - hp);
		if FAST {
			*slot!(buf, c0 + n as i32) = fin * (x - hp);
		} else {
			buf[(w & CH_MASK) as usize] = fin * (x - hp);
		}
		// (the centre first: each side's tap then goes straight to its channel)
		let c = 0.70710678 * tap(buf, n, 1, w, db);
		let dry = gd * x;
		*l = dry + gw * (tap(buf, n, 0, w, da) + c);
		*r = dry + gw * (tap(buf, n, 2, w, dc) + c);
		w = w.wrapping_add(1);
	}
	hp
}

/// the reverb loop's ramps (stage_reverb): pre-delay, modulated delays, mix, input fade, tank
struct Ramps {
	p: f32,
	dp: f32,
	m: [f32; 4],
	dm: [f32; 4],
	g: f32,
	dg: f32,
	fin: f32,
	dfin: f32,
	k: [f32; 7],
	dk: [f32; 7],
}

/// n samples at the effects' rate up through the stages to the host's (the last stage first: the
/// one nearest the effects' rate), into a block, with the output's final clamp
fn interpolate(stages: &mut [HbState], y: &[f32], out: &mut [f32; BLOCK]) {
	let mut x = [0.0f32; BLOCK];
	let mut len = y.len();
	x[..len].copy_from_slice(y);
	for st in stages.iter_mut().rev() {
		let mut u = [0.0f32; BLOCK];
		st.up_add(&x[..len], &mut u[..2 * len]);
		len *= 2;
		x[..len].copy_from_slice(&u[..len]);
	}
	for (o, &v) in out.iter_mut().zip(&x) {
		*o = clamp(v, -CEILING * SCALE, CEILING * SCALE);
	}
}

/// the drive's shape at amount d: the knee's gain k (|u| = 1.5 at x = 7.5 .. 0.76), its makeup,
/// the asymmetry b (even harmonics), the output of the asymmetry at x = 0 (taken off: no DC), and
/// the saturated path's share (faded in)
fn drive_shape(d: f32) -> [f32; 5] {
	let k = 0.2 * exp2(3.3 * d);
	let b = 0.3 * d;
	[k, (1.0 + 0.3 * d) / k, b, b - 0.14814815 * b * b * b, fmin(d * 5.0, 1.0)]
}

/// the output's ceiling at the engines' scale: x SCALE is 1, 0 dBFS (the limiter's peak, the final
/// clamp). (It was 4.4 and a clamp at 4.5: up to 1.125, +1 dBFS, past full scale.)
pub const CEILING: f32 = 1.0 / SCALE;

fn limiter_gain(peak: f32) -> f32 {
	// soft knee from K, output peak never above K + C = CEILING
	const K: f32 = 3.2;
	const C: f32 = CEILING - K;
	if peak <= K {
		return 1.0;
	}
	let u = fmin(peak - K, 2.0 * C);
	(K + u - u * u * (0.25 / C)) / peak
}

#[cfg(test)]
mod tests;
