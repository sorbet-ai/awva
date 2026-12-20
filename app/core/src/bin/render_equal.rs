// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The app plays what the plugin plays:
//   render_equal PLUGIN.clap COMPONENT_LIB
// The same UMP into the plugin (a minimal CLAP host, host blocks of 512 and of random sizes) and
// into the app's core (render_offline: its Player, the safety chain at 0 dB): the outputs must be
// equal, bit for bit, on both channels. Two performances: the MPE stream of an MPE controller (MIDI
// 1.0, the plugin's MIDI dialect) and a MIDI 2.0 one (its MIDI2 dialect); the engine's default
// sound and its last factory preset; 48 and 44.1 kHz. Opens no audio device.
use std::ffi::{CString, c_char, c_void};
use std::process::ExitCode;

use awva_core::catalog::PresetEntry;
use awva_core::nsc;
use awva_core::offline::{TimedUmp, mpe_controller_performance, render_offline};
use awva_core::safety::CEILING;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
	CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI2, clap_event_header, clap_event_midi, clap_event_midi2, clap_input_events,
	clap_output_events,
};
use clap_sys::ext::preset_load::{CLAP_EXT_PRESET_LOAD, clap_plugin_preset_load};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::factory::preset_discovery::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN;
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::clap_process;
use clap_sys::version::CLAP_VERSION;

/// std::mt19937 (the random host blocks: the C++ check's sequence)
struct Mt19937 {
	mt: [u32; 624],
	i: usize,
}

impl Mt19937 {
	fn new(seed: u32) -> Self {
		let mut mt = [0u32; 624];
		mt[0] = seed;
		for i in 1..624 {
			mt[i] = 1_812_433_253u32.wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_add(i as u32);
		}
		Self { mt, i: 624 }
	}
	fn next(&mut self) -> u32 {
		if self.i >= 624 {
			for k in 0..624 {
				let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
				let mut v = self.mt[(k + 397) % 624] ^ (y >> 1);
				if y & 1 != 0 {
					v ^= 0x9908_b0df;
				}
				self.mt[k] = v;
			}
			self.i = 0;
		}
		let mut y = self.mt[self.i];
		self.i += 1;
		y ^= y >> 11;
		y ^= (y << 7) & 0x9d2c_5680;
		y ^= (y << 15) & 0xefc6_0000;
		y ^ (y >> 18)
	}
}

unsafe extern "C" fn host_ext(_: *const clap_host, _: *const c_char) -> *const c_void {
	std::ptr::null()
}
unsafe extern "C" fn host_nothing(_: *const clap_host) {}
unsafe extern "C" fn out_push(_: *const clap_output_events, _: *const clap_event_header) -> bool {
	true
}

/// an event's bytes in an aligned copy of its own
fn store<T>(v: &mut Vec<Vec<u64>>, e: &T) {
	let mut b = vec![0u64; size_of::<T>().div_ceil(8)];
	// SAFETY: a plain C struct copied into a buffer at least its size
	unsafe { std::ptr::copy_nonoverlapping((e as *const T).cast::<u8>(), b.as_mut_ptr().cast::<u8>(), size_of::<T>()) };
	v.push(b);
}

struct Plugin {
	entry: *const clap_plugin_entry,
	factory: *const clap_plugin_factory,
}

fn load_plugin(path: &str) -> Option<Plugin> {
	let mut p = std::path::PathBuf::from(path);
	// (macOS: a bundle's binary)
	if cfg!(target_os = "macos") && path.ends_with(".clap") {
		let stem = p.file_stem().map(|s| s.to_os_string()).unwrap_or_default();
		let inner = p.join("Contents/MacOS").join(stem);
		if inner.exists() {
			p = inner;
		}
	}
	// SAFETY: the plugin's library: loading runs its initialisers, as any CLAP host's
	let lib = unsafe { libloading::Library::new(&p) }.ok()?;
	// SAFETY: clap_entry, the plugin's exported entry structure
	let entry: *const clap_plugin_entry = *unsafe { lib.get::<*const clap_plugin_entry>(b"clap_entry\0") }.ok()?;
	std::mem::forget(lib); // (loaded for the process)
	let cpath = CString::new(path).ok()?;
	// SAFETY: the entry as CLAP defines it
	unsafe {
		if entry.is_null() || !((*entry).init?)(cpath.as_ptr()) {
			return None;
		}
		let factory = ((*entry).get_factory?)(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
		if factory.is_null() {
			return None;
		}
		Some(Plugin { entry, factory })
	}
}

/// the plugin: a factory preset by preset-load, its load key (None: its default sound), the events in host blocks
/// (block > 0: that size; 0: random 1 .. 1024); its left and right outputs
fn play_plugin(
	pl: &Plugin,
	preset: Option<&str>,
	midi1: bool,
	ev: &[TimedUmp],
	frames: u64,
	rate: i32,
	block: u32,
) -> Option<(Vec<f32>, Vec<f32>)> {
	let name = CString::new("render_equal").expect("no NUL");
	let vendor = CString::new("Sorbet AI").expect("no NUL");
	let empty = CString::new("").expect("no NUL");
	let ver = CString::new("0.1").expect("no NUL");
	let host = clap_host {
		clap_version: CLAP_VERSION,
		host_data: std::ptr::null_mut(),
		name: name.as_ptr(),
		vendor: vendor.as_ptr(),
		url: empty.as_ptr(),
		version: ver.as_ptr(),
		get_extension: Some(host_ext),
		request_restart: Some(host_nothing),
		request_process: Some(host_nothing),
		request_callback: Some(host_nothing),
	};
	let out_events = clap_output_events { ctx: std::ptr::null_mut(), try_push: Some(out_push) };
	// SAFETY: the plugin's API as CLAP defines it, from one thread
	unsafe {
		let f = &*pl.factory;
		let desc = (f.get_plugin_descriptor?)(pl.factory, 0);
		let p = (f.create_plugin?)(pl.factory, &host, (*desc).id);
		if p.is_null() || !((*p).init?)(p) {
			return None;
		}
		let p: &clap_plugin = &*p;
		// active first, then the preset, as when it is chosen while playing (the plugin applies it
		// before its next block; the app's audio thread the same)
		(p.activate?)(p, rate as f64, 1, 4096);
		(p.start_processing?)(p);
		if let Some(key) = preset {
			let pl = (p.get_extension?)(p, CLAP_EXT_PRESET_LOAD.as_ptr()) as *const clap_plugin_preset_load;
			let key = CString::new(key).ok()?;
			if pl.is_null() || !((*pl).from_location?)(p, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, std::ptr::null(), key.as_ptr()) {
				return None;
			}
		}
		let mut l = vec![0.0f32; frames as usize];
		let mut r = vec![0.0f32; frames as usize];
		let mut rng = Mt19937::new(7);
		let mut k = 0;
		let mut at = 0u64;
		while at < frames {
			let n = (if block > 0 { block as u64 } else { 1 + (rng.next() % 1024) as u64 }).min(frames - at) as u32;
			let mut list: Vec<Vec<u64>> = Vec::new();
			while k < ev.len() && ev[k].frame < at + n as u64 {
				let t = (ev[k].frame - at) as u32;
				if midi1 {
					let w = ev[k].w[0];
					let e = clap_event_midi {
						header: clap_event_header {
							size: size_of::<clap_event_midi>() as u32,
							time: t,
							space_id: CLAP_CORE_EVENT_SPACE_ID,
							type_: CLAP_EVENT_MIDI,
							flags: 0,
						},
						port_index: 0,
						data: [(w >> 16) as u8, (w >> 8) as u8, w as u8],
					};
					store(&mut list, &e);
				} else {
					let e = clap_event_midi2 {
						header: clap_event_header {
							size: size_of::<clap_event_midi2>() as u32,
							time: t,
							space_id: CLAP_CORE_EVENT_SPACE_ID,
							type_: CLAP_EVENT_MIDI2,
							flags: 0,
						},
						port_index: 0,
						data: ev[k].w,
					};
					store(&mut list, &e);
				}
				k += 1;
			}
			let ptrs = EvPtrs(list.iter().map(|v| v.as_ptr().cast::<clap_event_header>()).collect());
			let ie = clap_input_events { ctx: (&ptrs as *const EvPtrs).cast_mut().cast(), size: Some(ptrs_size), get: Some(ptrs_get) };
			let mut chans: [*mut f32; 2] = [l.as_mut_ptr().add(at as usize), r.as_mut_ptr().add(at as usize)];
			let mut ob = clap_audio_buffer {
				data32: chans.as_mut_ptr(),
				data64: std::ptr::null_mut(),
				channel_count: 2,
				latency: 0,
				constant_mask: 0,
			};
			let pr = clap_process {
				steady_time: at as i64,
				frames_count: n,
				transport: std::ptr::null(),
				audio_inputs: std::ptr::null(),
				audio_outputs: &mut ob,
				audio_inputs_count: 0,
				audio_outputs_count: 1,
				in_events: &ie,
				out_events: &out_events,
			};
			(p.process?)(p, &pr);
			at += n as u64;
		}
		(p.stop_processing?)(p);
		(p.deactivate?)(p);
		(p.destroy?)(p);
		Some((l, r))
	}
}

/// a block's events, by pointer
struct EvPtrs(Vec<*const clap_event_header>);

unsafe extern "C" fn ptrs_size(l: *const clap_input_events) -> u32 {
	// SAFETY: ctx is the block's EvPtrs
	unsafe { (&*((*l).ctx as *const EvPtrs)).0.len() as u32 }
}
unsafe extern "C" fn ptrs_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
	// SAFETY: as ptrs_size's; i < size
	unsafe { (&*((*l).ctx as *const EvPtrs)).0[i as usize] }
}

/// MIDI 2.0: four notes with 16-bit velocities, per-note pitch (Pitch 7.25), poly pressure, per-note
/// y, as a MIDI 2.0 controller sends them
fn midi2_performance(rate: i32) -> Vec<TimedUmp> {
	let mut v = Vec::new();
	let keys = [57u32, 61, 64, 69];
	let ratef = rate as f64;
	for n in 0..4u32 {
		let on = ((0.1 + 0.4 * n as f64) * ratef) as u64;
		let key = keys[n as usize];
		v.push(TimedUmp { frame: on, w: [0x4091_0000 | key << 8, (0x5000 + 0x2000 * n) << 16, 0, 0] });
		for k in 1..120 {
			let f = on + (k as f64 * 0.01 * ratef) as u64 + 3;
			let t = k as f64 * 0.01;
			v.push(TimedUmp { frame: f, w: [0x40a1_0000 | key << 8, ((0.4 + 0.3 * (3.0 * t).sin()) * 4294967295.0) as u32, 0, 0] });
			v.push(TimedUmp {
				frame: f + 1,
				w: [0x4001_0004 | key << 8, ((0.5 + 0.3 * (2.0 * t + n as f64).sin()) * 4294967295.0) as u32, 0, 0],
			});
			let pitch = keys[n as usize] as f64 + if n == 3 { 0.2 * (30.0 * t).sin() } else { 0.0 };
			v.push(TimedUmp { frame: f + 2, w: [0x4001_0003 | key << 8, (pitch * 33554432.0) as u32, 0, 0] });
		}
		v.push(TimedUmp { frame: on + (1.3 * ratef) as u64, w: [0x4081_0000 | key << 8, 0x8000_0000, 0, 0] });
	}
	v.sort_by_key(|e| e.frame);
	v
}

fn main() -> ExitCode {
	let a: Vec<String> = std::env::args().collect();
	if a.len() < 3 {
		eprintln!("usage: render_equal PLUGIN.clap COMPONENT_LIB");
		return ExitCode::from(2);
	}
	let Some(plugin) = load_plugin(&a[1]) else {
		eprintln!("render_equal: can't load {}", a[1]);
		return ExitCode::from(2);
	};
	let c = match nsc::load(std::path::Path::new(&a[2])) {
		Ok(c) => c,
		Err(_) => {
			eprintln!("render_equal: can't load the component {}", a[2]);
			return ExitCode::from(2);
		}
	};
	let mut failures = 0;
	let mut check = |ok: bool, what: &str| {
		println!("{} {what}", if ok { "ok  " } else { "FAIL" });
		failures += !ok as i32;
	};
	let last = c.desc().num_presets - 1;
	for rate in [48000, 44100] {
		let frames = rate as u64 * 4;
		for midi1 in [true, false] {
			let ev = if midi1 { mpe_controller_performance(rate, 4.0) } else { midi2_performance(rate) };
			let mut presets = vec![-1];
			if last >= 0 {
				presets.push(last);
			}
			for preset in presets {
				let pe = PresetEntry { factory: preset, ..Default::default() };
				let pref = (preset >= 0).then_some(&pe);
				// the engine path (what the safety chain is given), and the whole output at 0 dB
				let (Some((el, er)), Some((al, ar))) = (
					render_offline(c, pref, false, &ev, frames, rate, 0.0, false),
					render_offline(c, pref, false, &ev, frames, rate, 0.0, true),
				) else {
					check(false, "the app's render");
					continue;
				};
				for block in [512, 0] {
					// (the plugin's load key for it, as its preset discovery lists it: "<index> <name>")
					let key = usize::try_from(preset).ok().map(|i| format!("{i:03} {}", awva_core::awva_host::text(c.presets()[i].name)));
					let (pl, pr) = play_plugin(&plugin, key.as_deref(), midi1, &ev, frames, rate, block).unwrap_or_default();
					let (mut peak, mut bad, mut bad_out, mut first) = (0.0f64, 0usize, 0usize, 0usize);
					for i in 0..(frames as usize).min(pl.len()) {
						peak = peak.max(pl[i].abs() as f64);
						if pl[i].to_bits() != el[i].to_bits() || pr[i].to_bits() != er[i].to_bits() {
							if bad == 0 {
								first = i;
							}
							bad += 1;
						}
						if pl[i].to_bits() != al[i].to_bits() || pr[i].to_bits() != ar[i].to_bits() {
							bad_out += 1;
						}
					}
					let what = format!(
						"{}: {}, {}, {rate} Hz, host blocks {}: the app's engine output is the plugin's, bit for bit (peak {peak:.3})",
						c.id(),
						if midi1 { "an MPE controller stream (MIDI 1.0)" } else { "MIDI 2.0" },
						if preset < 0 { "default sound" } else { "last factory preset" },
						if block > 0 { "512" } else { "random" },
					);
					check(pl.len() as u64 == frames && bad == 0 && peak > 0.001, &what);
					if bad > 0 {
						println!("     {bad} frames differ, the first at {first}");
					}
					// the whole output, through the safety chain at 0 dB: the same while the plugin stays
					// under the limiter's ceiling (-1 dBTP); above it the limiter works, as it should
					if peak < CEILING as f64 * 0.97 {
						check(bad_out == 0, "     ... and through the safety chain at 0 dB, bit for bit");
					} else {
						println!("     (its peak passes the app's -1 dBTP ceiling: the limiter works there; {bad_out} frames changed)");
					}
				}
			}
		}
	}
	// SAFETY: the entry's deinit, after every plugin was destroyed
	unsafe {
		if let Some(d) = (*plugin.entry).deinit {
			d();
		}
	}
	println!("{}", if failures > 0 { "render_equal: FAILED" } else { "render_equal: ok" });
	if failures > 0 { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
