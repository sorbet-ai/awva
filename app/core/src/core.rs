// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core: the catalog, the sound, MIDI in, audio out and the settings, behind the API the UI
// calls (one Core a process: ioquay and its MIDI sinks are the process's). Threads:
//   UI thread    every Core method: it builds instances, reads parameters (View: param() is
//                any-thread), and sends the audio thread commands through a ring
//   audio thread the backend's callback (Shared::render): it applies the commands, takes the MIDI
//                rings' messages at their frames, renders through the Player, and returns retired
//                instances and texts to the UI thread through another ring (no allocation, no
//                blocking: the audio side's lock is only ever taken by the UI while the audio is
//                stopped)
//   MIDI threads the OS's: each port's messages into its own ring, timestamped
// A MIDI message plays from the next buffer rendered, at its first frame: the least delay the output
// allows (under one period from its arrival); the engine takes it at its next 2 ms step. A burst (more
// than PER_STEP in a step: a late wake-up, a dense controller) goes on over the next steps, in order,
// so no step gets more than the engine's tables take (the board's sizes: 256 a step), however the
// buffers split it (spread.rs).
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use crate::audio::{AudioCallback, AudioConfig, AudioOut, AudioState, OutputDevice};
use crate::catalog::{Catalog, Engine};
use crate::info::*;
use crate::instance::{Instance, View};
use crate::json::{flag_of, jnum, jstr, num_of, str_of};
use crate::midi::{MidiIn, SLOTS};
use crate::nsc::{NSC_BLOCK, NSC_MAX_HEROES, cstr};
use crate::offline::ump_words;
use crate::platform::{AtomicF32, Ring, app_data_dir, exe_dir, list_dir, make_dirs, now_ns, read_file, write_file};
use crate::player::Player;
use crate::safety::{MASTER_MAX_DB, MASTER_MIN_DB, START_DEFAULT_DB, START_MAX_DB};
use crate::spread::StepSpread;
use crate::wav::WavWriter;

/// how the core starts (every field optional: Options::default() is the app's)
#[derive(Clone, Debug, Default)]
pub struct Options {
	/// the null sink (nothing opens an audio device)
	pub no_audio: bool,
	/// the user's packages (default: %APPDATA%\awva\engines, ~/Library/Application Support/awva/engines)
	pub engines_dir: Option<PathBuf>,
	/// the built-in engines (default: engines/ beside the executable; macOS: ../Resources/engines)
	pub builtin_dir: Option<PathBuf>,
	/// the settings file (default: <app data>/awva/settings.json; Some("") none)
	pub settings: Option<PathBuf>,
	/// every output sample as it goes to the device (after the safety chain and, in exclusive mode,
	/// the Windows volume) into this WAV (float 32)
	pub probe_wav: Option<PathBuf>,
	/// with no_audio: apply an exclusive output's Windows volume at this level (tests: the level
	/// matches shared's at that volume)
	pub simulate_volume_db: Option<f64>,
	/// with no_audio: the null sink as a fake endpoint on that bus ("bluetooth", "usb", "other"),
	/// exclusive on request, periods 3 and 10 ms; simulate_wake_ms its least time between wake-ups
	/// (tests: a Bluetooth endpoint's buffer raised on its late wake-ups)
	pub simulate_bus: Option<String>,
	pub simulate_wake_ms: f64,
	/// with no_audio: a fake output list (the first the default); the one chosen plays as the fake
	/// endpoint, on its bus
	pub simulate_devices: Vec<OutputDevice>,
	/// no MIDI ports opened
	pub no_midi: bool,
	/// with no_audio: the null sink's period (tests)
	pub null_period: Option<i32>,
}

impl Options {
	/// from a JSON object (the tests' and the CLI's way to say them): "no_audio", "engines_dir",
	/// "builtin_dir", "settings", "probe_wav", "simulate_volume_db", "simulate_bus",
	/// "simulate_wake_ms", "simulate_devices": [{"id","name","bus"}...], "midi" (false: none),
	/// "null_period"
	pub fn from_json(o: &Value) -> Self {
		let path = |k: &str| o.get(k).and_then(Value::as_str).map(PathBuf::from);
		Self {
			no_audio: flag_of(o, "no_audio", false),
			engines_dir: path("engines_dir").filter(|p| !p.as_os_str().is_empty()),
			builtin_dir: path("builtin_dir").filter(|p| !p.as_os_str().is_empty()),
			settings: path("settings"),
			probe_wav: path("probe_wav").filter(|p| !p.as_os_str().is_empty()),
			simulate_volume_db: o.get("simulate_volume_db").and_then(Value::as_f64),
			simulate_bus: o.get("simulate_bus").and_then(Value::as_str).map(String::from),
			simulate_wake_ms: num_of(o, "simulate_wake_ms", 0.0),
			simulate_devices: o
				.get("simulate_devices")
				.and_then(Value::as_array)
				.map(|a| {
					a.iter()
						.map(|x| OutputDevice {
							id: str_of(x, "id", ""),
							name: str_of(x, "name", ""),
							bus: str_of(x, "bus", "other"),
							is_default: false,
						})
						.collect()
				})
				.unwrap_or_default(),
			no_midi: !flag_of(o, "midi", true),
			null_period: o.get("null_period").and_then(Value::as_f64).map(|v| v as i32),
		}
	}
}

/// the UI thread's commands to the audio thread
enum Cmd {
	SetParam(i32, f32),
	SetPreset(i32),
	LoadText(String),
	Mono(bool),
	Panic,
	Swap(bool, Option<Box<Instance>>),
	Master(f32),
}

/// what the audio thread gives back, to be freed on the UI thread
#[allow(dead_code)]
enum Ret {
	Inst(Box<Instance>),
	Text(String),
}

#[derive(Clone, Copy, Default)]
struct MidiEv {
	ns: u64,
	w: [u32; 4],
}

#[derive(Clone, Copy, Default)]
struct Batched {
	f: u64,
	ns: u64,
	w: [u32; 4],
}

const BATCH: usize = 2048;

/// the audio thread's (the UI thread's only while the audio is stopped)
struct AudioSide {
	player: Player,
	rate: i32,
	batch: Box<[Batched; BATCH]>,
	/// the frames MIDI is placed at, on the engine's steps
	spread: StepSpread,
	last_host_ns: u64,
}

/// between the threads
struct Shared {
	cmds: Ring<Cmd>,
	rets: Ring<Ret>,
	/// the ports', then inject()'s
	rings: Vec<Ring<MidiEv>>,
	probe: Ring<(f32, f32)>,
	probe_run: AtomicBool,
	peak_l: AtomicF32,
	peak_r: AtomicF32,
	min_gain: AtomicF32,
	cpu: AtomicF32,
	voices: AtomicI32,
	stopped: AtomicI32,
	midi_count: AtomicU32,
	generation: AtomicU32,
	xruns: AtomicU32,
	faults: AtomicU32,
	lat_n: AtomicI64,
	lat_sum: AtomicI64,
	lat_min: AtomicI64,
	lat_max: AtomicI64,
	audio: Mutex<AudioSide>,
}

impl Shared {
	fn side(&self) -> std::sync::MutexGuard<'_, AudioSide> {
		self.audio.lock().unwrap_or_else(|e| e.into_inner())
	}

	fn apply(&self, a: &mut AudioSide, c: Cmd) {
		let p = &mut a.player;
		match c {
			Cmd::Swap(strict, inst) => {
				p.strict = strict;
				let old = p.swap(inst);
				let f = p.inst.as_ref().map_or(0, |i| i.frame());
				a.spread.reset(f);
				if let Some(old) = old
					&& let Err(r) = self.rets.push(Ret::Inst(old))
				{
					std::mem::forget(r); // (nothing freed on the audio thread)
				}
				self.generation.fetch_add(1, Ordering::SeqCst);
			}
			Cmd::Master(db) => p.safety.set_target_db(db),
			Cmd::LoadText(t) => {
				if let Some(i) = p.inst.as_mut() {
					let _ = i.load_preset(t.as_bytes());
				}
				if let Err(r) = self.rets.push(Ret::Text(t)) {
					std::mem::forget(r);
				}
				self.generation.fetch_add(1, Ordering::SeqCst);
			}
			c => {
				let Some(i) = p.inst.as_mut() else { return };
				match c {
					Cmd::SetParam(k, v) => {
						let _ = i.set_param(k, v);
					}
					Cmd::SetPreset(k) => {
						i.set_preset(k);
						self.generation.fetch_add(1, Ordering::SeqCst);
					}
					Cmd::Mono(on) => i.set_mono(on),
					Cmd::Panic => {
						i.reset();
						i.drop_events();
					}
					_ => {}
				}
			}
		}
	}

	fn render_into(&self, a: &mut AudioSide, l: &mut [f32], r: &mut [f32], host_ns: u64) {
		let t0 = now_ns();
		while let Some(c) = self.cmds.pop() {
			self.apply(a, c);
		}
		// MIDI: every ring's messages at their frames, in time order
		let base = a.player.inst.as_ref().map_or(0, |i| i.frame());
		let mut k = 0;
		for ring in &self.rings {
			while k < BATCH {
				let Some(e) = ring.pop() else { break };
				a.batch[k] = Batched { f: base, ns: e.ns, w: e.w };
				k += 1;
			}
		}
		// (in arrival order, across the ports: an insertion sort, nothing allocated)
		for i in 1..k {
			let mut j = i;
			while j > 0 && a.batch[j].ns < a.batch[j - 1].ns {
				a.batch.swap(j, j - 1);
				j -= 1;
			}
		}
		let rate = a.rate;
		let step = ((rate + 499) / 500) as u64; // (the engine's 2 ms step, frames)
		for i in 0..k {
			let b = a.batch[i];
			let f = a.spread.place(b.f, step); // (spread.rs: at most PER_STEP a step)
			a.player.event(f, &b.w);
			// measured: from the message's time to its frame's time in this output stream
			let at = host_ns as f64 + (f as f64 - base as f64) * 1e9 / rate as f64;
			let us = ((at - b.ns as f64) / 1e3) as i64;
			self.lat_n.fetch_add(1, Ordering::Relaxed);
			self.lat_sum.fetch_add(us, Ordering::Relaxed);
			self.lat_min.fetch_min(us, Ordering::Relaxed);
			self.lat_max.fetch_max(us, Ordering::Relaxed);
		}
		let res = a.player.render(l, r);
		self.peak_l.max(res.peak_l);
		self.peak_r.max(res.peak_r);
		self.min_gain.min(res.min_gain);
		if res.fault {
			self.faults.fetch_add(1, Ordering::SeqCst);
		}
		self.stopped.store(a.player.stopped as i32, Ordering::SeqCst);
		self.voices.store(a.player.inst.as_ref().map_or(0, |i| i.active_voices()), Ordering::SeqCst);
		let n = l.len().max(1);
		let load = ((now_ns() - t0) as f64 * rate as f64 / (1e9 * n as f64)) as f32;
		let cpu = self.cpu.load() * 0.995;
		self.cpu.store(if load < cpu { cpu } else { load });
		if a.last_host_ns != 0 && host_ns.wrapping_sub(a.last_host_ns) > (2.5e9 * n as f64 / rate as f64) as u64 {
			self.xruns.fetch_add(1, Ordering::SeqCst);
		}
		a.last_host_ns = host_ns;
	}

	/// the UI thread, with the audio thread stopped: the commands it hadn't taken
	fn apply_all(&self) {
		let mut a = self.side();
		while let Some(c) = self.cmds.pop() {
			self.apply(&mut a, c);
		}
	}
}

impl AudioCallback for Shared {
	fn render(&self, l: &mut [f32], r: &mut [f32], host_ns: u64) {
		// (the UI thread takes the lock only while the audio is stopped: never contended here)
		match self.audio.try_lock() {
			Ok(mut a) => self.render_into(&mut a, l, r, host_ns),
			Err(_) => {
				l.fill(0.0);
				r.fill(0.0);
			}
		}
	}
	/// the samples as they go to the device: the probe tap
	fn tap(&self, l: &[f32], r: &[f32]) {
		if self.probe_run.load(Ordering::Relaxed) {
			for (a, b) in l.iter().zip(r) {
				let _ = self.probe.push((*a, *b));
			}
		}
	}
}

/// one core a process
static RUNNING: AtomicBool = AtomicBool::new(false);

const LEARNED: &str = "exclusive_buffer_learned:"; // + the endpoint's id

#[derive(Clone, Copy, Default)]
struct LatWindow {
	n: i64,
	min: f64,
	mean: f64,
	max: f64,
}

pub struct Core {
	shared: Arc<Shared>,
	start_ns: u64,
	catalog: Catalog,
	/// the packages folder at the last scan (Catalog::signature)
	folder: String,
	catalog_gen: u32,
	builtin_dir: PathBuf,
	user_dir: PathBuf,
	settings_path: Option<PathBuf>,
	settings: BTreeMap<String, String>,
	no_audio: bool,
	shut: bool,
	config: AudioConfig,
	glitches_base: u32,
	recoveries_base: u32,
	audio: Option<AudioOut>,
	fallback: Option<AudioOut>,
	midi: Option<MidiIn>,
	rate: i32,
	// the UI's view
	/// the playing engine's entry (kept should a rescan lose it)
	engine: Option<Engine>,
	engine_key: String,
	ui: Option<View>,
	preset: i32,
	mono: bool,
	master_db: f32,
	lat_last: LatWindow,
	probe_th: Option<JoinHandle<()>>,
	error: String,
}

fn lines(s: &str) -> Vec<String> {
	s.split('\n').filter(|l| !l.is_empty()).map(String::from).collect()
}

/// C's atoi: leading digits (after a sign), 0 when none
fn atoi(s: &str) -> i32 {
	let t = s.trim_start();
	let (neg, d) = match t.as_bytes().first() {
		Some(b'-') => (true, &t[1..]),
		Some(b'+') => (false, &t[1..]),
		_ => (false, t),
	};
	let digits: String = d.chars().take_while(char::is_ascii_digit).collect();
	let v = digits.parse::<i64>().unwrap_or(0);
	(if neg { -v } else { v }).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// C's atof, as far as the settings need it: a number at the start, 0 when none
fn atof(s: &str) -> f64 {
	let t = s.trim();
	(1..=t.len()).rev().find_map(|n| t.get(..n).and_then(|p| p.parse::<f64>().ok())).unwrap_or(0.0)
}

impl Core {
	/// starts the core; Err when one is running already
	pub fn start(o: &Options) -> Result<Core, String> {
		if RUNNING.swap(true, Ordering::SeqCst) {
			return Err("the core is running already".into());
		}
		let shared = Arc::new(Shared {
			cmds: Ring::new(1024),
			rets: Ring::new(1024),
			rings: (0..=SLOTS).map(|_| Ring::new(1024)).collect(),
			probe: Ring::new(1 << 17),
			probe_run: AtomicBool::new(false),
			peak_l: AtomicF32::new(0.0),
			peak_r: AtomicF32::new(0.0),
			min_gain: AtomicF32::new(1.0),
			cpu: AtomicF32::new(0.0),
			voices: AtomicI32::new(0),
			stopped: AtomicI32::new(0),
			midi_count: AtomicU32::new(0),
			generation: AtomicU32::new(0),
			xruns: AtomicU32::new(0),
			faults: AtomicU32::new(0),
			lat_n: AtomicI64::new(0),
			lat_sum: AtomicI64::new(0),
			lat_min: AtomicI64::new(i64::MAX),
			lat_max: AtomicI64::new(i64::MIN),
			audio: Mutex::new(AudioSide {
				player: Player::default(),
				rate: 48000,
				batch: Box::new([Batched::default(); BATCH]),
				spread: StepSpread::default(),
				last_host_ns: 0,
			}),
		});
		let mut c = Core {
			shared,
			start_ns: now_ns(),
			catalog: Catalog::default(),
			folder: String::new(),
			catalog_gen: 0,
			builtin_dir: PathBuf::new(),
			user_dir: PathBuf::new(),
			settings_path: None,
			settings: BTreeMap::new(),
			no_audio: false,
			shut: false,
			config: AudioConfig::default(),
			glitches_base: 0,
			recoveries_base: 0,
			audio: None,
			fallback: None,
			midi: None,
			rate: 48000,
			engine: None,
			engine_key: String::new(),
			ui: None,
			preset: -1,
			mono: false,
			master_db: START_DEFAULT_DB,
			lat_last: LatWindow::default(),
			probe_th: None,
			error: String::new(),
		};
		c.begin(o);
		Ok(c)
	}

	fn begin(&mut self, o: &Options) {
		self.settings_path = match &o.settings {
			Some(p) if p.as_os_str().is_empty() => None,
			Some(p) => Some(p.clone()),
			None => Some(app_data_dir().join("settings.json")),
		};
		self.load_settings();
		self.builtin_dir = o.builtin_dir.clone().unwrap_or_else(|| {
			let d = exe_dir().join("engines");
			if list_dir(&d, false).is_empty() { exe_dir().join("..").join("Resources/engines") } else { d }
		});
		self.user_dir = o.engines_dir.clone().unwrap_or_else(|| app_data_dir().join("engines"));
		make_dirs(&self.user_dir);
		self.catalog.scan(&self.builtin_dir, &self.user_dir);
		self.folder = Catalog::signature(&self.user_dir);

		self.no_audio = o.no_audio;
		let mut audio = if self.no_audio { AudioOut::null(48000) } else { AudioOut::device() };
		let mut cfg = AudioConfig {
			device: self.setting("output_device"), // ("" the system's default)
			exclusive: self.setting("audio_mode") == "exclusive",
			frames: 256, // (exclusive: 256 frames, about 5 ms, unless chosen; 0 is the device's smallest)
			..Default::default()
		};
		if !self.setting("exclusive_buffer").is_empty() {
			cfg.frames = atoi(&self.setting("exclusive_buffer")).max(0);
		}
		cfg.simulate_db = o.simulate_volume_db.map(|v| v as f32);
		if self.no_audio {
			// (the null sink as a fake endpoint, tests: ioquay's)
			cfg.simulate_bus = o.simulate_bus.clone().unwrap_or_default();
			cfg.simulate_wake_ms = o.simulate_wake_ms;
			cfg.simulate_devices = o.simulate_devices.clone();
		}
		// what earlier streams learned per endpoint: the exclusive buffer it sustains, or shared only
		for (k, v) in &self.settings {
			if let Some(ep) = k.strip_prefix(LEARNED)
				&& !v.is_empty()
			{
				cfg.learned.insert(ep.to_string(), if v == "shared" { -1 } else { atoi(v) });
			}
		}
		if self.no_audio
			&& let Some(p) = o.null_period
		{
			cfg.frames = p; // (the null sink's period, tests)
		}
		audio.configure(&cfg);
		self.config = cfg;
		self.rate = audio.probe_rate();
		if self.rate <= 0 {
			self.rate = 48000;
		}
		self.audio = Some(audio);
		let mut db = START_DEFAULT_DB;
		if !self.setting("master_db").is_empty() {
			db = (atof(&self.setting("master_db")) as f32).min(START_MAX_DB);
		}
		{
			let mut a = self.shared.side();
			a.rate = self.rate;
			a.player.prepare(self.rate);
			a.player.safety.set_target_db(db);
			a.player.safety.fade_in(0.300);
		}
		self.master_db = db;

		// the sound: the last engine and preset, else the first engine
		let key = self.setting("engine");
		let saved_preset = self.setting("preset");
		let e = match self.catalog.find(&key) {
			Some(e) if e.ok => Some(e.key.clone()),
			_ => self.catalog.engines().iter().find(|x| x.ok).map(|x| x.key.clone()),
		};
		if let Some(k) = e {
			let _ = self.select_engine(&k);
			let p = atoi(&saved_preset);
			let n = self.engine.as_ref().map_or(0, |e| e.presets.len()) as i32;
			if !saved_preset.is_empty() && key == k && p >= 0 && p < n {
				let _ = self.select_preset(p);
			}
		}

		if let Some(probe) = &o.probe_wav {
			let mut wav = WavWriter::default();
			if wav.open(probe, self.rate) {
				self.shared.probe_run.store(true, Ordering::SeqCst);
				let sh = self.shared.clone();
				self.probe_th = Some(std::thread::spawn(move || {
					let drain = |wav: &mut WavWriter| {
						while let Some((l, r)) = sh.probe.pop() {
							wav.write(&[l], &[r]);
						}
					};
					while sh.probe_run.load(Ordering::SeqCst) {
						drain(&mut wav);
						std::thread::sleep(Duration::from_millis(20));
					}
					drain(&mut wav);
					wav.close();
				}));
			}
		}
		self.start_audio();
		if !o.no_midi {
			let mut midi = MidiIn::default();
			midi.set_disabled(lines(&self.setting("midi_off")).into_iter().collect());
			let sh = self.shared.clone();
			midi.start(Box::new(move |slot, w, ns| {
				let mut e = MidiEv { ns, w: [0; 4] };
				let n = w.len().min(4);
				e.w[..n].copy_from_slice(&w[..n]);
				let _ = sh.rings[slot].push(e);
				sh.midi_count.fetch_add(1, Ordering::Relaxed);
			}));
			self.midi = Some(midi);
		}
	}

	/// the core stopped: its threads joined, the probe file finished
	pub fn stop(&mut self) {
		if self.shut {
			return;
		}
		self.shut = true;
		if let Some(mut m) = self.midi.take() {
			m.stop();
		}
		self.stop_audio();
		self.audio = None;
		self.shared.apply_all();
		if let Some(th) = self.probe_th.take() {
			self.shared.probe_run.store(false, Ordering::SeqCst);
			let _ = th.join();
		}
		self.drain_rets();
		self.ui = None;
		self.shared.side().player.inst = None;
		RUNNING.store(false, Ordering::SeqCst);
	}

	// --- the catalog and the sound -------------------------------------------------------------------

	pub fn catalog(&self) -> Vec<EngineInfo> {
		self.catalog.infos()
	}
	/// the packages folder the core scans
	pub fn engines_dir(&self) -> &Path {
		&self.user_dir
	}
	/// the built-in engines' folder
	pub fn builtin_dir(&self) -> &Path {
		&self.builtin_dir
	}
	/// scan the packages folder again; the number of engines (midi_refresh() also does it by
	/// itself when the folder changed)
	pub fn rescan(&mut self) -> i32 {
		self.catalog.scan(&self.builtin_dir, &self.user_dir);
		self.folder = Catalog::signature(&self.user_dir);
		// (the engine playing keeps playing, its package gone or not)
		if let Some(e) = self.catalog.find(&self.engine_key) {
			self.engine = Some(e.clone());
		}
		if let Some(e) = &self.engine
			&& self.preset >= e.presets.len() as i32
		{
			self.preset = -1;
		}
		self.catalog_gen += 1;
		self.catalog.engines().len() as i32
	}
	/// the packages folder changed since the last scan: scan it again
	fn rescan_if_changed(&mut self) {
		if Catalog::signature(&self.user_dir) != self.folder {
			self.rescan();
		}
	}

	fn fail(&mut self, why: String) -> Result<(), String> {
		self.error = why.clone();
		Err(why)
	}
	/// what the last refused call said
	pub fn last_error(&self) -> &str {
		&self.error
	}

	/// play an engine by its catalog key; Err: unknown or refused
	pub fn select_engine(&mut self, key: &str) -> Result<(), String> {
		self.drain_rets();
		let Some(e) = self.catalog.find(key).filter(|e| e.ok).cloned() else {
			return self.fail(format!("no such engine, or it was refused: {key}"));
		};
		let mut inst = Instance::new(e.comp());
		if !inst.init(self.rate) {
			return self.fail(format!("this engine doesn't run at {} Hz", self.rate));
		}
		let mut preset = -1;
		let fp = inst.preset();
		for (i, p) in e.presets.iter().enumerate() {
			if p.factory >= 0 && p.factory == fp {
				preset = i as i32;
			}
		}
		// a package of preset files only: its first preset (not live yet: set here)
		if preset < 0
			&& let Some(p) = e.presets.first()
			&& p.factory < 0
		{
			let _ = inst.load_preset(p.text.as_bytes());
			preset = 0;
		}
		let strict = key.starts_with("package:") && !self.is_builtin_comp(&e);
		self.ui = Some(inst.view());
		self.engine = Some(e);
		self.engine_key = key.to_string();
		self.preset = preset;
		self.mono = false;
		self.send(Cmd::Swap(strict, Some(inst)));
		self.set_setting("engine", key);
		self.set_setting("preset", &preset.to_string());
		Ok(())
	}

	/// a presets-only package plays a built-in engine's library (not stopped like a package's own)
	fn is_builtin_comp(&self, e: &Engine) -> bool {
		self.catalog.engines().iter().any(|b| b.is_builtin() && b.c.is_some() && b.c.map(|c| c as *const _) == e.c.map(|c| c as *const _))
	}

	/// a preset of the list sound() gives; Err: no such preset
	pub fn select_preset(&mut self, i: i32) -> Result<(), String> {
		let p = match (&self.engine, &self.ui) {
			(Some(e), Some(_)) if i >= 0 && (i as usize) < e.presets.len() => e.presets[i as usize].clone(),
			_ => return self.fail("no such preset".into()),
		};
		if p.factory >= 0 {
			self.send(Cmd::SetPreset(p.factory));
		} else {
			self.send(Cmd::LoadText(p.text));
		}
		self.preset = i;
		self.set_setting("preset", &i.to_string());
		Ok(())
	}
	pub fn set_param(&mut self, i: i32, v: f32) -> Result<(), String> {
		match &self.ui {
			Some(u) if i >= 0 && i < u.c.num_params() => {
				self.send(Cmd::SetParam(i, v));
				Ok(())
			}
			_ => self.fail("no such parameter".into()),
		}
	}
	/// a parameter's value now (any thread's call of the component)
	pub fn param(&self, i: i32) -> f32 {
		match &self.ui {
			Some(u) if i >= 0 && i < u.c.num_params() => u.param(i),
			_ => 0.0,
		}
	}
	pub fn set_mono(&mut self, on: bool) {
		self.mono = on;
		self.send(Cmd::Mono(on));
	}
	/// every note off, the engine reset
	pub fn panic(&mut self) {
		self.send(Cmd::Panic);
	}
	/// the master level, dB (-60 .. +6; -60 is silence)
	pub fn set_master_db(&mut self, db: f32) {
		let db = db.clamp(MASTER_MIN_DB, MASTER_MAX_DB);
		self.master_db = db;
		self.send(Cmd::Master(db));
		self.set_setting("master_db", &jnum(db as f64));
	}

	fn heroes(&self) -> Vec<String> {
		let (Some(u), Some(e)) = (&self.ui, &self.engine) else { return Vec::new() };
		let d = u.c.desc();
		let p = usize::try_from(self.preset).ok().and_then(|i| e.presets.get(i));
		if let Some(p) = p
			&& p.factory < 0
			&& !p.heroes.is_empty()
		{
			return p.heroes.clone();
		}
		let mut h = &d.heroes;
		if let Some(p) = p
			&& p.factory >= 0
			&& let Some(fp) = u.c.presets().get(p.factory as usize)
			&& !fp.heroes[0].is_null()
		{
			h = &fp.heroes;
		}
		h.iter().take(NSC_MAX_HEROES).take_while(|x| !x.is_null()).map(|&x| cstr(x).to_string()).collect()
	}

	/// the sound: its engine, presets, the preset chosen, heroes, parameters; None: none plays
	pub fn sound(&mut self) -> Option<Sound> {
		self.drain_rets();
		let (Some(e), Some(u)) = (&self.engine, &self.ui) else { return None };
		let c = u.c;
		let heroes = self.heroes().iter().filter_map(|h| u.param_index(h)).map(|k| k as usize).collect();
		Some(Sound {
			engine: SoundEngine {
				key: e.key.clone(),
				label: e.label.clone(),
				id: c.id().into(),
				title: c.name().into(),
				version: c.version().into(),
				summary: c.summary().into(),
				builtin: e.is_builtin(),
			},
			presets: e.presets.iter().map(|p| PresetInfo { name: p.name.clone(), factory: p.factory >= 0 }).collect(),
			preset: self.preset,
			heroes,
			params: c
				.params()
				.iter()
				.enumerate()
				.map(|(i, p)| ParamInfo {
					name: cstr(p.name).into(),
					group: cstr(p.group).into(),
					min: p.min as f64,
					max: p.max as f64,
					kind: p.kind,
					def: p.def as f64,
					value: u.param(i as i32) as f64,
					label: cstr(p.label).into(),
					hover: cstr(p.hover).into(),
					icon: cstr(p.icon).into(),
				})
				.collect(),
			mono: self.mono,
		})
	}

	pub fn status(&self) -> Status {
		let sh = &self.shared;
		let g = sh.min_gain.swap(1.0);
		let i = self.audio_state();
		Status {
			peak_l: sh.peak_l.swap(0.0),
			peak_r: sh.peak_r.swap(0.0),
			reduction_db: if g < 1.0 { -20.0 * g.max(1e-6).log10() } else { 0.0 },
			master_db: self.master_db,
			cpu: sh.cpu.load(),
			voices: sh.voices.load(Ordering::SeqCst),
			audio_state: i.state,
			sample_rate: i.rate,
			buffer_frames: i.buffer,
			midi_events: sh.midi_count.load(Ordering::SeqCst),
			generation: sh.generation.load(Ordering::SeqCst),
			xruns: sh.xruns.load(Ordering::SeqCst),
			faults: sh.faults.load(Ordering::SeqCst),
			engine_stopped: sh.stopped.load(Ordering::SeqCst),
			catalog: self.catalog_gen,
		}
	}

	fn send(&mut self, c: Cmd) {
		let mut c = c;
		for k in 0.. {
			match self.shared.cmds.push(c) {
				Ok(()) => return,
				Err(back) => c = back,
			}
			if k > 200 {
				return; // (the audio thread isn't taking them: dropped)
			}
			std::thread::sleep(Duration::from_millis(1));
		}
	}
	fn drain_rets(&mut self) {
		while self.shared.rets.pop().is_some() {}
	}

	// --- MIDI ----------------------------------------------------------------------------------------

	/// the ports: name, enabled, state ("open", "closed", "busy", "failed"), message
	pub fn midi_ports(&self) -> Vec<MidiPortInfo> {
		self.midi.as_ref().map(MidiIn::ports).unwrap_or_default()
	}
	/// the OS's ports again, the packages folder again when it changed, and the audio onto a new
	/// default output (call every second or two)
	pub fn midi_refresh(&mut self) {
		self.drain_rets();
		if let Some(m) = self.midi.as_mut() {
			m.refresh();
		}
		self.rescan_if_changed(); // (a package written while the app runs is listed within two seconds)
		let Some(audio) = &self.audio else { return };
		// the system's default output changed: play on the new one, if it's the one playing (faded in,
		// at -12 dB at most, as at the start); an output came or went: the chosen one, if that's it
		let (def, devs) = (audio.take_default_changed(), audio.take_devices_changed());
		if !def && !devs {
			return;
		}
		let a = self.audio_state();
		let mut restart = def && (self.config.device.is_empty() || a.missing);
		if devs && !self.config.device.is_empty() {
			let present = audio.devices().iter().any(|d| d.id == self.config.device);
			restart = restart || present == a.missing || a.state == AUDIO_FAILED;
		}
		if restart {
			let _ = self.restart_audio(true);
		}
	}
	pub fn midi_enable(&mut self, name: &str, on: bool) {
		let Some(m) = self.midi.as_mut() else { return };
		let mut off: BTreeSet<String> = m.disabled().clone();
		if on {
			off.remove(name);
		} else {
			off.insert(name.to_string());
		}
		m.set_disabled(off.clone());
		let v: String = off.iter().map(|n| format!("{n}\n")).collect();
		self.set_setting("midi_off", &v);
		if let Some(m) = self.midi.as_mut() {
			m.refresh();
		}
	}
	/// UMP words straight into the sound, as from a port (tests, smoke runs)
	pub fn ump(&mut self, w: &[u32]) {
		let t = now_ns();
		let mut i = 0;
		while i < w.len() {
			let n = ump_words(w[i]).min(w.len() - i);
			let mut e = MidiEv { ns: t, w: [0; 4] };
			e.w[..n].copy_from_slice(&w[i..i + n]);
			let _ = self.shared.rings[SLOTS].push(e);
			self.shared.midi_count.fetch_add(1, Ordering::Relaxed);
			i += n;
		}
	}
	/// MIDI 1.0 bytes straight into the sound, as from a port (one or more whole messages)
	pub fn midi1(&mut self, bytes: &[u8]) {
		let w = crate::offline::midi1_to_ump(bytes);
		if !w.is_empty() {
			self.ump(&w);
		}
	}

	// --- audio out -----------------------------------------------------------------------------------

	fn audio_state(&self) -> AudioState {
		let mut i = match (&self.fallback, &self.audio) {
			(Some(f), _) => f.info(),
			(None, Some(a)) => a.info(),
			_ => AudioState::default(),
		};
		i.glitches += self.glitches_base;
		i.recoveries += self.recoveries_base;
		if self.fallback.is_some()
			&& let Some(a) = &self.audio
		{
			let d = a.info();
			i.state = AUDIO_FAILED;
			i.message = d.message;
			i.backend = d.backend;
		}
		i
	}

	/// the output: what plays, what was asked for, the endpoint's bus, what it learned, the output
	/// chosen and whether it's there (the notice: the line that says it isn't)
	pub fn audio(&self) -> AudioInfo {
		let i = self.audio_state();
		const NAMES: [&str; 4] = ["off", "running", "null", "failed"];
		let notice = if i.missing {
			let n = self.setting("output_device_name");
			format!("{} isn't connected: playing the default", if n.is_empty() { "The output chosen" } else { n.as_str() })
		} else {
			String::new()
		};
		AudioInfo {
			backend: i.backend,
			device: i.device,
			state: NAMES[i.state.clamp(0, 3) as usize].into(),
			message: i.message,
			rate: i.rate as i64,
			buffer: i.buffer as i64,
			mode: i.mode,
			wanted: if self.config.exclusive { "exclusive" } else { "shared" }.into(),
			frames: self.config.frames as i64,
			exclusive_available: i.exclusive_available,
			volume: i.volume as f64,
			bus: i.bus,
			learned: i.learned as i64,
			chosen: self.config.device.clone(),
			missing: i.missing,
			notice,
		}
	}

	/// every output endpoint, read without opening one
	pub fn audio_devices(&self) -> Vec<OutputDeviceInfo> {
		self.audio
			.as_ref()
			.map(|a| {
				a.devices().into_iter().map(|d| OutputDeviceInfo { id: d.id, name: d.name, bus: d.bus, is_default: d.is_default }).collect()
			})
			.unwrap_or_default()
	}

	/// the output: an id audio_devices() lists, or "" the system's default; restarts the audio on it,
	/// faded in at -12 dB at most, as at the start; kept for the next start (with its name, for the
	/// line when it's missing). Err: no such output
	pub fn set_audio_device(&mut self, id: &str) -> Result<(), String> {
		let mut name = String::new();
		if !id.is_empty() {
			if let Some(a) = &self.audio {
				for d in a.devices() {
					if d.id == id {
						name = d.name;
					}
				}
			}
			if name.is_empty() {
				return self.fail("no such output".into());
			}
		}
		self.config.device = id.to_string();
		self.set_setting("output_device", id);
		self.set_setting("output_device_name", &name);
		self.restart_audio(true)
	}

	/// the output mode: "shared" (the default) or "exclusive" (Windows: the device to this app alone,
	/// the Windows volume applied by the app; frames: the buffer asked for, 0 the device's smallest,
	/// -1 keeps it); restarts the audio, faded in. Kept for the next start.
	pub fn set_audio_mode(&mut self, mode: &str, frames: i32) -> Result<(), String> {
		self.config.exclusive = mode == "exclusive";
		if self.config.exclusive {
			// (asked again: the endpoint's buffer measured again)
			let a = self.audio_state();
			if !a.endpoint.is_empty() {
				self.config.learned.remove(&a.endpoint);
				self.erase_setting(&format!("{LEARNED}{}", a.endpoint));
			}
		}
		if frames >= 0 {
			self.config.frames = if frames == 0 { 0 } else { frames.clamp(16, 4096) }; // (0: the smallest)
		}
		self.set_setting("audio_mode", if self.config.exclusive { "exclusive" } else { "shared" });
		self.set_setting("exclusive_buffer", &self.config.frames.to_string());
		if let Some(a) = self.audio.as_mut() {
			a.configure(&self.config);
		}
		self.restart_audio(false)
	}

	/// the audio thread's glitches into <app data>/awva/audio.log, with the stream's state
	fn log_glitches(&mut self) {
		let Some(audio) = self.audio.as_mut() else { return };
		let g = audio.take_glitches(64);
		if g.is_empty() {
			return;
		}
		let a = self.audio_state();
		const KINDS: [&str; 5] = ["", "late wake-up", "slow render", "no event for 200 ms", "device failed"];
		let mut s = String::new();
		for x in &g {
			s.push_str(&format!(
				"{:.3} s  {}  (since last {} us, render {} us, padding {})  {} {} {} Hz, {} frames, period {}; {} glitches, {} re-opened\n",
				x.ns.wrapping_sub(self.start_ns) as f64 / 1e9,
				KINDS[x.kind.clamp(0, 4) as usize],
				x.dt_us,
				x.render_us,
				x.pad,
				a.device,
				a.mode,
				a.rate,
				a.buffer,
				a.period,
				a.glitches,
				a.recoveries
			));
		}
		let path = app_data_dir().join("audio.log");
		let mut old = read_file(&path, 1 << 20).unwrap_or_default();
		if old.len() > 1 << 19 {
			old = old[old.len() - (1 << 18)..].to_vec(); // (the last 256 KB kept)
		}
		old.extend_from_slice(s.as_bytes());
		write_file(&path, &old);
	}

	/// what the stream learned about its endpoint (a Bluetooth endpoint's buffer, or shared only)
	/// into the settings, for the next start
	fn remember_endpoint(&mut self) {
		let Some(audio) = &self.audio else { return };
		let a = audio.info();
		if a.endpoint.is_empty() || a.learned == 0 {
			return;
		}
		let v = if a.learned < 0 { "shared".to_string() } else { a.learned.to_string() };
		self.config.learned.insert(a.endpoint.clone(), a.learned);
		let k = format!("{LEARNED}{}", a.endpoint);
		if self.setting(&k) != v {
			self.set_setting(&k, &v);
		}
	}

	/// the delay from a key to the speaker, part by part: each figure measured or as the driver
	/// reports it; the MIDI figures over the messages since the last call
	pub fn latency(&mut self) -> LatencyInfo {
		self.log_glitches();
		self.remember_endpoint();
		let a = self.audio_state();
		let sh = &self.shared;
		let n = sh.lat_n.swap(0, Ordering::SeqCst);
		let sum = sh.lat_sum.swap(0, Ordering::SeqCst);
		let mn = sh.lat_min.swap(i64::MAX, Ordering::SeqCst);
		let mx = sh.lat_max.swap(i64::MIN, Ordering::SeqCst);
		if n > 0 {
			self.lat_last = LatWindow { n, min: mn as f64 / 1e3, mean: sum as f64 / 1e3 / n as f64, max: mx as f64 / 1e3 };
		}
		let sr = a.rate.max(1) as f64;
		let period_ms = a.period as f64 * 1e3 / sr;
		let buffer_ms = a.buffer as f64 * 1e3 / sr;
		let block_ms = NSC_BLOCK as f64 * 1e3 / sr;
		// the total: the MIDI message to its frame (measured), the device's buffer and its own latency
		// (reported); the engine's 2 ms step is inside the measured MIDI figure
		let midi = if self.lat_last.n != 0 { self.lat_last.mean } else { period_ms / 2.0 };
		let out = period_ms + a.stream_ms.max(0.0) as f64; // (one period queued, in both modes)
		LatencyInfo {
			mode: a.mode,
			rate: a.rate as i64,
			period_frames: a.period as i64,
			period_ms,
			buffer_frames: a.buffer as i64,
			buffer_ms,
			queued_frames: a.period as i64,
			queued_ms: period_ms,
			stream_ms: a.stream_ms as f64,
			block_frames: NSC_BLOCK as i64,
			block_ms,
			step_ms: 2.0,
			midi_count: self.lat_last.n,
			midi_min_ms: self.lat_last.min,
			midi_mean_ms: self.lat_last.mean,
			midi_max_ms: self.lat_last.max,
			total_ms: midi + out,
			volume: a.volume as f64,
			glitches: a.glitches as i64,
			recoveries: a.recoveries as i64,
		}
	}

	/// the stream opened again (as at the start: faded in). new_device: the output changed (chosen,
	/// or the default playing changed): the level at -12 dB at most, as at the start
	pub fn restart_audio(&mut self, new_device: bool) -> Result<(), String> {
		if self.audio.is_none() {
			return self.fail("not started".into());
		}
		let before = self.audio_state(); // (the counts carry over a restart)
		self.glitches_base = before.glitches;
		self.recoveries_base = before.recoveries;
		self.remember_endpoint();
		self.stop_audio();
		let cfg = self.config.clone();
		let r = {
			let audio = self.audio.as_mut().expect("checked above");
			audio.configure(&cfg); // (with what the stream learned)
			audio.probe_rate() // (exclusive mode may run at another rate than the mixer)
		};
		self.shared.apply_all(); // (the audio thread is stopped: the UI thread applies what it hadn't)
		self.drain_rets();
		let lowered = new_device && self.master_db > START_MAX_DB;
		{
			let mut a = self.shared.side();
			if r > 0 && r != self.rate {
				if let Some(i) = a.player.inst.as_mut()
					&& !i.reinit(r)
				{
					drop(a);
					return self.fail(format!("the engine doesn't run at {r} Hz"));
				}
				self.rate = r;
				a.rate = r;
			}
			a.player.prepare(self.rate);
			if lowered {
				// (the audio thread is stopped)
				a.player.safety.set_target_db(START_MAX_DB);
			}
			a.player.safety.fade_in(0.300);
		}
		if lowered {
			self.master_db = START_MAX_DB;
			self.set_setting("master_db", &jnum(START_MAX_DB as f64));
		}
		self.start_audio();
		Ok(())
	}

	fn start_audio(&mut self) {
		self.fallback = None;
		let cb: Arc<dyn AudioCallback> = self.shared.clone();
		let Some(audio) = self.audio.as_mut() else { return };
		if !audio.start(cb.clone()) {
			// (no device: the sound keeps running without one)
			let mut f = AudioOut::null(self.rate);
			f.start(cb);
			self.fallback = Some(f);
		}
	}
	fn stop_audio(&mut self) {
		if let Some(mut f) = self.fallback.take() {
			f.stop();
		}
		if let Some(a) = self.audio.as_mut() {
			a.stop();
		}
	}

	// --- settings ------------------------------------------------------------------------------------

	/// a setting the UI keeps (e.g. "theme"): "" when unset
	pub fn setting(&self, k: &str) -> String {
		self.settings.get(k).cloned().unwrap_or_default()
	}
	pub fn set_setting(&mut self, k: &str, v: &str) {
		self.settings.insert(k.to_string(), v.to_string());
		self.save_settings();
	}
	fn erase_setting(&mut self, k: &str) {
		if self.settings.remove(k).is_some() {
			self.save_settings();
		}
	}
	fn save_settings(&self) {
		let Some(path) = &self.settings_path else { return };
		let mut s = String::from("{");
		for (i, (a, b)) in self.settings.iter().enumerate() {
			s.push_str(if i > 0 { "," } else { "" });
			s.push_str(&format!("\n  {}: {}", jstr(a), jstr(b)));
		}
		s.push_str("\n}\n");
		write_file(path, s.as_bytes());
	}
	fn load_settings(&mut self) {
		let Some(path) = &self.settings_path else { return };
		let Some(t) = read_file(path, 1 << 22) else { return };
		let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&t) else { return };
		for (k, v) in m {
			if let Value::String(s) = v {
				self.settings.insert(k, s);
			}
		}
	}
}

impl Drop for Core {
	fn drop(&mut self) {
		self.stop();
	}
}
