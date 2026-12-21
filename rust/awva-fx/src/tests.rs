// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The effects' checks: the renders pinned (first the C++ fx.h's, bit for bit), and the effect
//! contract (the parameters and their writes; random writes over loud noise and silence stay
//! finite and bounded; silence in, silence out; reset keeps the parameters; instances are
//! deterministic and independent).
extern crate std;
use super::*;
use std::boxed::Box;
use std::vec::Vec;

/// an effect and its regions on the heap
struct Owned {
	fx: Box<Fx>,
	_stream: Box<core::mem::MaybeUninit<Stream>>,
	_bulk: Box<core::mem::MaybeUninit<Bulk>>,
}

impl Owned {
	fn new(rate: i32) -> Owned {
		let (mut fx, mut stream, mut bulk) = (Box::<Fx>::new_uninit(), Box::<Stream>::new_uninit(), Box::<Bulk>::new_uninit());
		// SAFETY: the regions are this effect's, as long as it lives (init writes all three)
		let fx = unsafe {
			assert!(Fx::init(fx.as_mut_ptr(), stream.as_mut_ptr(), bulk.as_mut_ptr(), rate), "{rate}");
			fx.assume_init()
		};
		Owned { fx, _stream: stream, _bulk: bulk }
	}
}

impl core::ops::Deref for Owned {
	type Target = Fx;
	fn deref(&self) -> &Fx {
		&self.fx
	}
}
impl core::ops::DerefMut for Owned {
	fn deref_mut(&mut self) -> &mut Fx {
		&mut self.fx
	}
}

struct Rng(u32);
impl Rng {
	fn next(&mut self) -> f32 {
		self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
		(self.0 >> 8) as f32 * (1.0 / 16777216.0)
	}
}

fn idx(name: &str) -> usize {
	INFO.iter().position(|p| p.d.name.to_bytes() == name.as_bytes()).expect(name)
}

fn fuzz_value(r: &mut Rng, lo: f32, hi: f32) -> f32 {
	let (u, span) = (r.next(), hi - lo);
	if u < 0.55 {
		lo + r.next() * span
	} else if u < 0.70 {
		lo
	} else if u < 0.85 {
		hi
	} else if u < 0.92 {
		if r.next() < 0.5 { lo - 10.0 * span - 1.0 } else { hi + 10.0 * span + 1.0 }
	} else if u < 0.96 {
		f32::NAN
	} else if r.next() < 0.5 {
		f32::INFINITY
	} else {
		f32::NEG_INFINITY
	}
}

/// FNV-1a 64 of the output's bits, L and R interleaved
struct Hash(u64);
impl Hash {
	fn add(&mut self, x: f32) {
		for k in 0..4 {
			self.0 ^= ((x.to_bits() >> (8 * k)) & 0xff) as u64;
			self.0 = self.0.wrapping_mul(1099511628211);
		}
	}
}

/// nblocks of noise bursts (loud for 150 blocks, then 150 of silence) at amplitude amp, `each`
/// before each block; the output's hash, its peak and how many samples weren't finite
fn run(f: &mut Fx, nblocks: usize, seed: u32, amp: f32, mut each: impl FnMut(&mut Fx, usize, &mut Rng)) -> (u64, f32, usize) {
	let mut r = Rng(seed);
	let mut h = Hash(1469598103934665603);
	let (mut peak, mut bad) = (0.0f32, 0);
	for b in 0..nblocks {
		each(f, b, &mut r);
		let loud = (b / 150) % 2 == 0;
		let input: [f32; BLOCK] = core::array::from_fn(|_| if loud { amp * (2.0 * r.next() - 1.0) } else { 0.0 });
		let (mut l, mut rr) = ([0.0; BLOCK], [0.0; BLOCK]);
		f.process(&input, &mut l, &mut rr);
		for n in 0..BLOCK {
			for x in [l[n], rr[n]] {
				h.add(x);
				if x.is_finite() {
					peak = peak.max(x.abs());
				} else {
					bad += 1;
				}
			}
		}
	}
	(h.0, peak, bad)
}

fn all_on(f: &mut Fx) {
	for (n, v) in [
		("drive", 0.3),
		("tilt", 0.4),
		("phmix", 0.6),
		("chmix", 0.5),
		("chens", 0.5),
		("trdepth", 0.5),
		("dlmix", 0.3),
		("rvmix", 0.3),
		("width", 1.5),
		("level", 0.8),
	] {
		f.set_param(idx(n), v);
	}
}

fn fuzz(f: &mut Fx, _: usize, r: &mut Rng) {
	for _ in 0..1 + (r.next() * 4.0) as i32 {
		let i = (r.next() * NPARAM as f32) as usize % NPARAM;
		f.set_param(i, fuzz_value(r, INFO[i].d.min, INFO[i].d.max));
	}
}

/// the renders pinned: first those of the C++ fx.h this crate replaced (awva 1adc682,
/// dsp/include/awva/fx.h through its adapter's x4 and x0.25, gcc -O2 -ffp-contract=off on x86-64),
/// bit for bit; since then moved only by fixes that change the sound, each with its size in its
/// commit. Rust never contracts a multiply-add, so the board's renders are these too.
#[test]
fn renders_are_pinned() {
	let scen: [(&str, u64, &dyn Fn() -> u64); 10] = [
		("defaults", 0x4738b430d58e45b1, &|| run(&mut Owned::new(48000), 1200, 1, 0.5, |_, _, _| {}).0),
		("all_on", 0x62cda9cebd63fb0d, &|| {
			let mut f = Owned::new(48000);
			all_on(&mut f);
			run(&mut f, 1200, 2, 0.9, |_, _, _| {}).0
		}),
		("fuzz", 0x0bd1410b054bbee7, &|| run(&mut Owned::new(48000), 3000, 3, 1.0, fuzz).0),
		("rate_11025", 0x894c32cfd9b6b5e9, &|| {
			let mut f = Owned::new(11025);
			all_on(&mut f);
			run(&mut f, 400, 4, 0.5, |_, _, _| {}).0
		}),
		("rate_44100", 0xaca921d2e8739b7a, &|| {
			let mut f = Owned::new(44100);
			all_on(&mut f);
			run(&mut f, 400, 5, 0.5, |_, _, _| {}).0
		}),
		("rate_96000", 0x6b2dab8682b80ba4, &|| {
			let mut f = Owned::new(96000);
			all_on(&mut f);
			run(&mut f, 400, 6, 0.5, |_, _, _| {}).0
		}),
		("rate_192000", 0xd6401c56baa1b7e3, &|| {
			let mut f = Owned::new(192000);
			all_on(&mut f);
			run(&mut f, 400, 7, 0.5, |_, _, _| {}).0
		}),
		("delay_jumps", 0x402982e0d85a3316, &|| {
			let mut f = Owned::new(48000);
			f.set_param(idx("dlmix"), 0.5);
			f.set_param(idx("dlfb"), 0.8);
			run(&mut f, 1500, 8, 0.7, |f, b, _| {
				let odd = (b / 100) % 2 == 1;
				if b % 100 == 0 {
					f.set_param(idx("dltime"), if odd { 600.0 } else { 50.0 });
				}
				if b % 100 == 50 {
					f.set_param(idx("dltime"), if odd { 590.0 } else { 60.0 });
				}
				if b % 37 == 0 {
					f.set_param(idx("rvpre"), (b % 150) as f32);
				}
				if b % 53 == 0 {
					f.set_param(idx("chdepth"), (b % 7) as f32 / 6.0);
				}
			})
			.0
		}),
		("bypass_reset", 0x822bf1f3560631f5, &|| {
			let mut f = Owned::new(48000);
			all_on(&mut f);
			run(&mut f, 1500, 9, 0.6, |f, b, _| {
				if b % 200 == 100 {
					f.set_param(idx("bypass"), 1.0);
				}
				if b % 200 == 160 {
					f.set_param(idx("bypass"), 0.0);
				}
				if b == 700 {
					f.reset();
				}
				if b == 900 {
					for n in ["dlmix", "rvmix", "chmix"] {
						f.set_param(idx(n), 0.0);
					}
				}
				if b == 1000 {
					all_on(f);
				}
			})
			.0
		}),
		("loud", 0x731e4f4a3785c66a, &|| {
			let mut f = Owned::new(48000);
			for (n, v) in [("drive", 1.0), ("level", 2.0), ("dlmix", 1.0), ("dlfb", 0.95), ("rvmix", 1.0), ("rvdecay", 15.0)] {
				f.set_param(idx(n), v);
			}
			run(&mut f, 1200, 10, 8.0, |_, _, _| {}).0
		}),
	];
	let mut wrong = Vec::new();
	for (name, want, render) in scen {
		let got = render();
		if got != want {
			wrong.push(std::format!("{name}: {got:#018x}, pinned {want:#018x}"));
		}
	}
	assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn parameters_and_their_writes() {
	let mut f = Owned::new(48000);
	let mut names = std::collections::BTreeSet::new();
	assert!(param_desc(NPARAM).is_none() && f.param(NPARAM) == 0.0 && !f.set_param(NPARAM, 0.5));
	for (i, p) in PARAMS.iter().enumerate() {
		let d = param_desc(i).expect("a parameter");
		assert!(names.insert(d.name), "{:?} twice", d.name);
		assert!(d.min <= d.max && f.param(i) == d.def && d.def >= d.min && d.def <= d.max, "{:?}", d.name);
		// SAFETY: the table's strings: constant, NUL-terminated
		assert_eq!(unsafe { CStr::from_ptr(p.name) }, d.name);
		assert_eq!((p.id, p.min, p.max, p.def, p.kind), (fnv1a(d.name.to_bytes()), d.min, d.max, d.def, d.kind as i32));
		// SAFETY: as the name
		assert_eq!(unsafe { CStr::from_ptr(p.label) }, d.text.label);
		assert!(!d.text.label.is_empty() && !d.text.hover.is_empty() && p.icon.is_null());
		let v0 = f.param(i);
		assert!(!f.set_param(i, f32::NAN) && f.param(i) == v0 && stored_value(i, f32::NAN).is_none());
		assert_eq!(stored_value(i, d.max + 100.0), Some(d.max));
		assert!(f.set_param(i, d.max + 100.0) && f.param(i) == d.max);
		assert!(f.set_param(i, d.min - 100.0) && f.param(i) == d.min);
	}
	for h in HEROES {
		assert!(INFO.iter().any(|p| p.d.name == h), "{h:?} is a parameter");
	}
}

#[test]
fn random_writes_over_noise_and_silence_stay_finite_and_bounded() {
	let mut f = Owned::new(48000);
	let (_, peak, bad) = run(&mut f, 8 * 48000 / BLOCK, 7, 4.0, fuzz);
	assert_eq!(bad, 0);
	// the limiter's ceiling and the final clamp: full scale, 0 dBFS
	assert!(peak <= 1.0, "{peak}");
	assert_eq!(f.guard_trips(), 0);
}

#[test]
fn a_loud_input_at_full_level_meets_the_ceiling_and_never_passes_full_scale() {
	// (final arch-cross 13: the ceiling was 4.4 at the engines' scale and the clamp 4.5, up to 1.125
	// out, +1 dBFS: a DAW got it unclipped, Virtual hard-clipped it)
	for rate in [48000, 96000, 192000] {
		let mut f = Owned::new(rate);
		f.set_param(idx("level"), 2.0);
		f.set_param(idx("drive"), 1.0);
		let (_, peak, bad) = run(&mut f, 600, 11, 16.0, |_, _, _| {});
		// (at 48 kHz the noise meets the ceiling; above, its part over 20 kHz is filtered out)
		assert!(bad == 0 && peak <= 1.0 && (rate != 48000 || peak > 0.97), "{rate}: peak {peak} (0 dBFS is 1)");
	}
}

#[test]
fn silence_in_silence_out_and_reset_keeps_the_parameters() {
	let mut f = Owned::new(48000);
	// every stage on: the longest tails
	for i in 0..NPARAM {
		let d = param_desc(i).expect("a parameter");
		if d.kind == ParamKind::Continuous {
			let v = f.param(i);
			f.set_param(i, v + 0.3 * (d.max - v));
		}
	}
	let want: Vec<f32> = (0..NPARAM).map(|i| f.param(i)).collect();
	run(&mut f, 48000 / BLOCK, 3, 4.0, |_, _, _| {});
	f.reset();
	assert_eq!((0..NPARAM).map(|i| f.param(i)).collect::<Vec<_>>(), want);
	let (_, peak, _) = run(&mut f, 48000 / BLOCK, 3, 0.0, |_, _, _| {});
	assert!(peak < 2.5e-7, "{peak}");
}

#[test]
fn instances_are_deterministic_and_independent() {
	let (mut a, mut b) = (Owned::new(48000), Owned::new(48000));
	let n = 2 * 48000 / BLOCK;
	assert_eq!(run(&mut a, n, 5, 1.0, fuzz).0, run(&mut b, n, 5, 1.0, fuzz).0);
	// interleaved with another instance playing something else: the same as alone
	let (mut c, mut d, mut e) = (Owned::new(48000), Owned::new(48000), Owned::new(48000));
	let (mut hc, mut he) = (Vec::new(), Vec::new());
	for k in 0..n {
		run(&mut d, 1, 99 + k as u32, 1.0, fuzz);
		hc.push(run(&mut c, 1, 5, 1.0, fuzz).0);
		he.push(run(&mut e, 1, 5, 1.0, fuzz).0);
	}
	assert_eq!(hc, he);
}

#[test]
fn defaults_are_the_boards() {
	// (chorus 0.25, a light plate: mix 0.15, 2 s; the others off; unity level and width)
	let f = Owned::new(48000);
	for (n, v) in [
		("chmix", 0.25),
		("rvmix", 0.15),
		("rvdecay", 2.0),
		("drive", 0.0),
		("phmix", 0.0),
		("trdepth", 0.0),
		("dlmix", 0.0),
		("level", 1.0),
		("width", 1.0),
		("bypass", 0.0),
	] {
		assert_eq!(f.param(idx(n)), v, "{n}");
	}
}

/// the C ABI's header (component/include/awva_fx.h) gives the crate's numbers
#[test]
fn the_header_is_the_crates() {
	let h = include_str!("../../../component/include/awva_fx.h");
	let def = |name: &str| -> usize {
		let l = h.lines().find(|l| l.starts_with(&std::format!("#define {name} "))).unwrap_or_else(|| panic!("{name}"));
		l.split_whitespace().nth(2).and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("{l}"))
	};
	assert_eq!(def("AWVA_FX_BLOCK"), BLOCK);
	assert_eq!(def("AWVA_FX_HOT_BYTES"), HOT_BYTES);
	assert_eq!(def("AWVA_FX_STREAM_BYTES"), STREAM_BYTES);
	assert_eq!(def("AWVA_FX_BULK_BYTES"), BULK_BYTES);
	assert_eq!(def("AWVA_FX_ALIGN"), ALIGN);
}

/// regions of the header's sizes at its alignment, zero-filled or not (init writes them)
struct Regions {
	hot: *mut core::ffi::c_void,
	stream: *mut core::ffi::c_void,
	bulk: *mut core::ffi::c_void,
}
impl Regions {
	fn new(fill: u8) -> Regions {
		let at = |n: usize| {
			let l = std::alloc::Layout::from_size_align(n, ALIGN).expect("layout");
			// SAFETY: a non-zero size
			let p = unsafe { std::alloc::alloc(l) };
			assert!(!p.is_null());
			// SAFETY: the allocation's bytes
			unsafe { p.write_bytes(fill, n) };
			p.cast()
		};
		Regions { hot: at(HOT_BYTES), stream: at(STREAM_BYTES), bulk: at(BULK_BYTES) }
	}
}
impl Drop for Regions {
	fn drop(&mut self) {
		for (p, n) in [(self.hot, HOT_BYTES), (self.stream, STREAM_BYTES), (self.bulk, BULK_BYTES)] {
			// SAFETY: allocated by new with this layout
			unsafe { std::alloc::dealloc(p.cast(), std::alloc::Layout::from_size_align(n, ALIGN).expect("layout")) };
		}
	}
}

/// the C ABI (awva_fx.h): init over regions of any contents; param read on another thread while
/// the audio thread writes and plays; a block in place (in = out_l) the same as apart
#[test]
fn the_c_abi_any_contents_any_thread_reads_in_place() {
	use crate::abi::*;
	let (a, b) = (Regions::new(0xa5), Regions::new(0));
	// SAFETY: the regions of the header's sizes, nobody reading them yet
	unsafe {
		assert_eq!(awva_fx_init(a.hot, a.stream, a.bulk, 48000), 1);
		assert_eq!(awva_fx_init(b.hot, b.stream, b.bulk, 48000), 1);
	}
	let rv = idx("rvmix") as i32;
	let hot = a.hot as usize;
	let stop = std::sync::Arc::new(core::sync::atomic::AtomicBool::new(false));
	let reader = {
		let stop = stop.clone();
		std::thread::spawn(move || {
			let mut seen = 0usize;
			while !stop.load(core::sync::atomic::Ordering::Relaxed) {
				// SAFETY: an initialized effect; param is any thread's
				let v = unsafe { awva_fx_param(hot as *const core::ffi::c_void, rv) };
				assert!((0.0..=1.0).contains(&v), "{v}");
				seen += 1;
			}
			seen
		})
	};
	let mut r = Rng(11);
	for k in 0..if cfg!(miri) { 8 } else { 2000 } {
		let v = r.next();
		let input: [f32; BLOCK] = core::array::from_fn(|_| 0.5 * (2.0 * r.next() - 1.0));
		let (mut buf, mut ra, mut lb, mut rb) = (input, [0.0; BLOCK], [0.0; BLOCK], [0.0; BLOCK]);
		// SAFETY: the effects' own thread; buffers of a block each (buf in and out_l)
		unsafe {
			if k % 7 == 0 {
				assert_eq!(awva_fx_set_param(a.hot, rv, v), 1);
				assert_eq!(awva_fx_set_param(b.hot, rv, v), 1);
			}
			let p = buf.as_mut_ptr();
			awva_fx_process(a.hot, p, p, ra.as_mut_ptr());
			awva_fx_process(b.hot, input.as_ptr(), lb.as_mut_ptr(), rb.as_mut_ptr());
		}
		assert!(buf == lb && ra == rb, "block {k}: in place differs");
	}
	stop.store(true, core::sync::atomic::Ordering::Relaxed);
	assert!(reader.join().expect("the reader") > 0);
}

/// values written before the first block after init or reset take effect at once (nothing has
/// played to glide from): a level of 0.25 is a quarter from the first sample, not a glide from 1
#[test]
fn values_written_before_the_first_block_take_effect_at_once() {
	let (mut a, mut b) = (Owned::new(48000), Owned::new(48000));
	for f in [&mut a, &mut b] {
		f.set_param(idx("rvmix"), 0.0);
		f.set_param(idx("chmix"), 0.0);
	}
	a.set_param(idx("level"), 0.25);
	let mut r = Rng(21);
	for k in 0..400 {
		if k == 200 {
			a.reset();
			b.reset();
		}
		let input: [f32; BLOCK] = core::array::from_fn(|_| 0.5 * (2.0 * r.next() - 1.0));
		let (mut la, mut ra, mut lb, mut rb) = ([0.0; BLOCK], [0.0; BLOCK], [0.0; BLOCK], [0.0; BLOCK]);
		a.process(&input, &mut la, &mut ra);
		b.process(&input, &mut lb, &mut rb);
		for n in 0..BLOCK {
			assert!(la[n] == 0.25 * lb[n] && ra[n] == 0.25 * rb[n], "block {k}, frame {n}: {} against {}", la[n], 0.25 * lb[n]);
		}
	}
}

/// a delay or reverb turned off and on again before its memory was cleared never plays what it
/// held: after the switch, silence in is silence out
#[test]
fn a_stage_turned_on_again_never_replays_old_audio() {
	for stage in ["dlmix", "rvmix"] {
		let mut f = Owned::new(48000);
		for n in ["chmix", "rvmix", "dlmix"] {
			f.set_param(idx(n), 0.0);
		}
		f.set_param(idx(stage), 1.0);
		f.set_param(idx("dltime"), 400.0);
		f.set_param(idx("dlfb"), 0.0);
		f.set_param(idx("rvpre"), 150.0);
		let mut r = Rng(31);
		let (mut l, mut rr) = ([0.0; BLOCK], [0.0; BLOCK]);
		for _ in 0..200 {
			let input: [f32; BLOCK] = core::array::from_fn(|_| 0.5 * (2.0 * r.next() - 1.0));
			f.process(&input, &mut l, &mut rr);
		}
		// off: silence in until the stage has stopped, then on again at once
		f.set_param(idx(stage), 0.0);
		let on = |f: &Fx| if stage == "dlmix" { f.core.on_delay } else { f.core.on_reverb };
		let mut k = 0;
		while on(&f) {
			f.process(&[0.0; BLOCK], &mut l, &mut rr);
			k += 1;
			assert!(k < 2000, "{stage} never stopped");
		}
		f.set_param(idx(stage), 1.0);
		let mut peak = 0.0f32;
		for _ in 0..2000 {
			f.process(&[0.0; BLOCK], &mut l, &mut rr);
			peak = l.iter().chain(&rr).fold(peak, |p, x| p.max(x.abs()));
		}
		assert!(peak < 1e-6, "{stage}: {peak} after it was turned on again");
	}
}

/// every rate sounds as 48 kHz does: a chorus, a long delay and a plate, their energy over time
/// (40 ms windows, each channel) within 4 dB of 48 kHz's wherever 48 kHz's is within 50 dB of
/// its loudest
#[test]
fn every_rate_sounds_as_48k() {
	let envelope = |rate: i32| -> Vec<f32> {
		let mut f = Owned::new(rate);
		for (n, v) in [
			("chmix", 0.5),
			("chdepth", 1.0),
			("chens", 0.5),
			("dlmix", 0.5),
			("dltime", 600.0),
			("dlfb", 0.5),
			("rvmix", 0.3),
			("rvdecay", 3.0),
			("rvpre", 100.0),
		] {
			f.set_param(idx(n), v);
		}
		let win = (rate / 25) as usize; // 40 ms
		let frames = 2 * rate as usize;
		let (mut el, mut er) = (std::vec![0.0f32; frames / win + 1], std::vec![0.0f32; frames / win + 1]);
		let mut t = 0usize;
		while t < frames {
			let input: [f32; BLOCK] = core::array::from_fn(|n| {
				let s = (t + n) as f32 / rate as f32;
				if s < 0.02 { 0.3 * sin2pi(1000.0 * s) } else { 0.0 }
			});
			let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
			f.process(&input, &mut l, &mut r);
			for n in 0..BLOCK {
				el[(t + n) / win] += l[n] * l[n];
				er[(t + n) / win] += r[n] * r[n];
			}
			t += BLOCK;
		}
		el.iter().chain(&er).map(|&e| 10.0 * (e / win as f32 + 1e-30).log10()).collect()
	};
	let base = envelope(48000);
	let top = base.iter().fold(-1e9f32, |a, &b| a.max(b));
	let mut wrong = Vec::new();
	for rate in [44100, 88200, 96000, 176400, 192000] {
		let e = envelope(rate);
		let worst = base.iter().zip(&e).filter(|(b, _)| **b > top - 50.0).map(|(b, x)| (b - x).abs()).fold(0.0f32, f32::max);
		std::println!("{rate}: {worst:.2} dB");
		if worst > 4.0 {
			wrong.push(std::format!("{rate}: {worst:.2} dB from 48 kHz"));
		}
	}
	assert!(wrong.is_empty(), "{wrong:#?}");
}

/// rates outside a component's are refused (nothing written); inside, at every rate, random writes
/// over noise (and a block of NaN) stay finite and under the final clamp, and set_rate keeps the
/// values
#[test]
fn every_rate_in_the_range_plays_and_others_are_refused() {
	let (mut fx, mut stream, mut bulk) = (Box::<Fx>::new_uninit(), Box::<Stream>::new_uninit(), Box::<Bulk>::new_uninit());
	for rate in [0, -48000, MIN_RATE - 1, MAX_RATE + 1, i32::MAX] {
		// SAFETY: the regions of their sizes
		assert!(!unsafe { Fx::init(fx.as_mut_ptr(), stream.as_mut_ptr(), bulk.as_mut_ptr(), rate) }, "{rate}");
	}
	for rate in [MIN_RATE, 22050, 48000, 48001, 64000, 88200, 96000, 96001, 176400, MAX_RATE] {
		let mut f = Owned::new(rate);
		let mut nan = true;
		let (_, peak, bad) = run(&mut f, 600, 13, 4.0, |f, b, r| {
			fuzz(f, b, r);
			if b == 300 && nan {
				nan = false;
				let (mut l, mut rr) = ([0.0; BLOCK], [0.0; BLOCK]);
				f.process(&[f32::NAN; BLOCK], &mut l, &mut rr);
			}
		});
		assert!(bad == 0 && peak <= 1.0, "{rate}: {bad} not finite, peak {peak}");
		let v: Vec<f32> = (0..NPARAM).map(|i| f.param(i)).collect();
		assert!(f.set_rate(44100) && !f.set_rate(MAX_RATE + 1));
		assert_eq!((0..NPARAM).map(|i| f.param(i)).collect::<Vec<_>>(), v);
	}
}

/// the effect flushes subnormals itself, as a component does (a host that doesn't, a C program
/// through the ABI, gets a reverb tail that never slows the CPU): a short plate rung by noise, then
/// seconds of silence, leaves no subnormal in its ring or pre-delay
#[test]
fn a_tail_leaves_no_subnormals_whatever_the_hosts_mode() {
	let mut f = Owned::new(48000);
	f.set_param(idx("rvdecay"), 0.2);
	let mut r = Rng(41);
	let (mut l, mut rr) = ([0.0; BLOCK], [0.0; BLOCK]);
	for _ in 0..100 {
		let input: [f32; BLOCK] = core::array::from_fn(|_| 0.5 * (2.0 * r.next() - 1.0));
		f.process(&input, &mut l, &mut rr);
	}
	for _ in 0..8 * 48000 / BLOCK {
		f.process(&[0.0; BLOCK], &mut l, &mut rr);
	}
	// SAFETY: init wrote both regions
	let (st, bk) = unsafe { (f._stream.assume_init_ref(), f._bulk.assume_init_ref()) };
	let sub = st.pd.iter().chain(&bk.rv).filter(|x| x.is_subnormal()).count();
	assert_eq!(sub, 0, "subnormals in the reverb's memory");
}

/// how long the output stays exactly quiet (under 1e-30, where the plugin counts towards sleep)
/// while a sound is still inside the effect: a 50 ms burst into a 650 ms delay, the longest such
/// gap, frames
fn longest_hidden_gap(f: &mut Fx) -> usize {
	let mut r = Rng(51);
	let (mut l, mut rr) = ([0.0; BLOCK], [0.0; BLOCK]);
	let (mut quiet, mut longest) = (0usize, 0usize);
	for b in 0..6 * 48000 / BLOCK {
		let loud = b < 48000 / 20 / BLOCK;
		let input: [f32; BLOCK] = core::array::from_fn(|_| if loud { 0.5 * (2.0 * r.next() - 1.0) } else { 0.0 });
		f.process(&input, &mut l, &mut rr);
		if l.iter().chain(&rr).all(|x| x.abs() < 1e-30) {
			quiet += BLOCK;
		} else {
			longest = longest.max(quiet);
			quiet = 0;
		}
	}
	longest
}

/// the effect says how long a sound can stay inside it without reaching its output (the delay's
/// two taps, the pre-delay, the plate's lines): a host lets an instance sleep only after its output
/// has been quiet for longer, or it would cut an echo still to come
#[test]
fn no_sound_hides_inside_longer_than_the_effect_says() {
	for (dl, rv) in [(0.5, 0.0), (0.5, 0.3), (0.0, 0.3)] {
		let mut f = Owned::new(48000);
		for (n, v) in [("chmix", 0.0), ("rvmix", rv), ("dlmix", dl), ("dltime", 650.0), ("rvpre", 150.0)] {
			f.set_param(idx(n), v);
		}
		let gap = longest_hidden_gap(&mut f);
		std::println!("dlmix {dl} rvmix {rv}: {gap} frames quiet before a sound came out");
		assert!(gap < f.hold_frames() as usize, "{gap} frames hidden, the effect says {}", f.hold_frames());
	}
}
