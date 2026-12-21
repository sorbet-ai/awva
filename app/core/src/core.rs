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
//   MIDI threads the OS's: each port's messages into its own ring, timestamped (a ring that
//                overflows ends every note once the audio thread has caught up: Port)
//   scan thread  a rescan of the packages folder: a new catalog, taken in by the UI thread
// A MIDI message plays from the next buffer rendered, at its first frame: the least delay the output
// allows (under one period from its arrival); the engine takes it at its next 2 ms step. A burst (more
// than PER_STEP in a step: a late wake-up, a dense controller) goes on over the next steps, in order,
// so no step gets more than the engine's tables take (the board's sizes: 256 a step), however the
// buffers split it (spread.rs).
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

#[cfg(feature = "testing")]
use crate::audio::Simulation;
use crate::audio::{AudioCallback, AudioConfig, AudioOut, AudioState, OutputDevice};
use crate::info::*;
use crate::json::flag_of;
#[cfg(feature = "testing")]
#[cfg(feature = "testing")]
use crate::json::{num_of, str_of};
use crate::midi::{Held, MidiIn, SLOTS, midi1_to_ump};
use crate::platform::{builtin_dir, make_dirs, now_ns};
use crate::settings::Settings;
use crate::spread::StepSpread;
use awva_desktop::paths;
use awva_host::abi::NSC_BLOCK;
use awva_host::catalog::{Catalog, Entry, Folders, Preset};
use awva_host::files;
use awva_host::float::AtomicF32;
use awva_host::fx;
use awva_host::player::{Engine, Player, RateError};
use awva_host::safety::{START_DEFAULT_DB, START_MAX_DB, master_db};
use awva_host::wav::WavWriter;
use awva_host::{Component, Consumer, InitError, Producer, View, ring, text, ump};

/// how the core starts (every field optional: Options::default() is the app's)
#[derive(Clone, Debug, Default)]
pub struct Options {
	/// the null sink (nothing opens an audio device)
	pub no_audio: bool,
	/// the user's packages (default: %APPDATA%\awva\engines, ~/Library/Application Support/awva/engines)
	pub engines_dir: Option<PathBuf>,
	/// where the packages' images are copied out to and loaded from, the catalog's own folder (a
	/// scan removes its copies no package has any more): default awva's cache (paths::images_dir());
	/// tests and CI give one of their own, so they never touch the user's
	pub images_dir: Option<PathBuf>,
	/// the built-in engines (default: engines/ beside the executable; macOS: ../Resources/engines)
	pub builtin_dir: Option<PathBuf>,
	/// the folder the core keeps the user's files in: its settings (settings.json) and audio log
	/// (audio.log), held by this process alone while it runs (awva.lock). The app's own runs give the
	/// user's (awva_desktop::paths::data_dir()); None: nothing kept (tests, the CLI, smoke runs: no file
	/// of the user's written, with images_dir one of their own)
	pub data_dir: Option<PathBuf>,
	/// every output sample as it goes to the device (after the safety chain and, in exclusive mode,
	/// the Windows volume) into this WAV (float 32)
	pub probe_wav: Option<PathBuf>,
	/// with no_audio, tests (the feature "testing"): the null sink as an endpoint: an exclusive
	/// output's Windows volume applied at a level (it matches shared's at that volume); a fake
	/// endpoint on a bus (ioquay's key: "bluetooth", "usb", "builtin", ...), exclusive on request, periods 3 and 10 ms, a
	/// least time between its wake-ups (a Bluetooth endpoint's buffer raised on its late wake-ups);
	/// a fake output list (the first the default), the one chosen playing as the fake endpoint
	#[cfg(feature = "testing")]
	pub simulate: Simulation,
	/// no MIDI ports opened
	pub no_midi: bool,
	/// with no_audio: the null sink's period (tests)
	pub null_period: Option<i32>,
}

impl Options {
	/// from a JSON object (the tests' and the CLI's way to say them): "no_audio", "engines_dir",
	/// "images_dir", "builtin_dir", "data_dir", "probe_wav", "midi" (false: none), "null_period"; with the feature
	/// "testing", "simulate_volume_db", "simulate_bus", "simulate_wake_ms", "simulate_open_ms",
	/// "simulate_devices": [{"id","name","bus","rate"}...]
	pub fn from_json(o: &Value) -> Self {
		let path = |k: &str| o.get(k).and_then(Value::as_str).map(PathBuf::from);
		Self {
			no_audio: flag_of(o, "no_audio", false),
			engines_dir: path("engines_dir").filter(|p| !p.as_os_str().is_empty()),
			images_dir: path("images_dir").filter(|p| !p.as_os_str().is_empty()),
			builtin_dir: path("builtin_dir").filter(|p| !p.as_os_str().is_empty()),
			data_dir: path("data_dir").filter(|p| !p.as_os_str().is_empty()),
			probe_wav: path("probe_wav").filter(|p| !p.as_os_str().is_empty()),
			#[cfg(feature = "testing")]
			simulate: Simulation {
				volume_db: o.get("simulate_volume_db").and_then(Value::as_f64).map(|v| v as f32),
				bus: o.get("simulate_bus").and_then(|b| <Bus as serde::Deserialize>::deserialize(b).ok()),
				wake_ms: num_of(o, "simulate_wake_ms", 0.0),
				open_ms: num_of(o, "simulate_open_ms", 0.0),
				default: String::new(),
				devices: o
					.get("simulate_devices")
					.and_then(Value::as_array)
					.map(|a| {
						a.iter()
							.map(|x| OutputDevice {
								id: str_of(x, "id", ""),
								name: str_of(x, "name", ""),
								bus: x.get("bus").and_then(|b| <Bus as serde::Deserialize>::deserialize(b).ok()).unwrap_or_default(),
								is_default: false,
								rate: num_of(x, "rate", 0.0) as i32,
							})
							.collect()
					})
					.unwrap_or_default(),
			},
			no_midi: !flag_of(o, "midi", true),
			null_period: o.get("null_period").and_then(Value::as_f64).map(|v| v as i32),
		}
	}
}

/// Why the core refused
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
	/// a core runs in this process already
	Running,
	/// another process holds the data folder: awva runs already
	Held,
	/// the data folder can't be held (its path, the OS's words)
	DataFolder(PathBuf, String),
	/// no engine of that catalog key, or one refused
	NoEngine(String),
	/// the engine refused its configuration (the rate, its voices)
	Init(InitError),
	/// the master effects don't run at the rate
	Effects(i32),
	NoPreset,
	NoParameter,
	/// no master effect parameter of that index, or a NaN value
	NoEffect,
	/// no output of that id
	NoOutput,
	/// the audio thread isn't taking commands (its ring is full)
	Stalled,
	/// the audio isn't started
	NotStarted,
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Error::Running => f.write_str("the core is running already"),
			Error::Held => f.write_str("awva is running already"),
			Error::DataFolder(d, e) => write!(f, "{}: {e}", d.display()),
			Error::NoEngine(key) => write!(f, "no such engine, or it was refused: {key}"),
			Error::Init(e) => e.fmt(f),
			Error::Effects(rate) => write!(f, "the effects don't run at {rate} Hz"),
			Error::NoPreset => f.write_str("no such preset"),
			Error::NoParameter => f.write_str("no such parameter"),
			Error::NoEffect => f.write_str("no such effect parameter"),
			Error::NoOutput => f.write_str("no such output"),
			Error::Stalled => f.write_str("the audio isn't taking commands: try again, or restart the audio"),
			Error::NotStarted => f.write_str("not started"),
		}
	}
}

impl std::error::Error for Error {}

/// the UI thread's commands to the audio thread
enum Cmd {
	SetParam(usize, f32),
	/// a master effect's value (as written: the effect's rule)
	SetFx(usize, f32),
	SetPreset(i32),
	LoadText(String),
	Mono(bool),
	Panic,
	Swap(Option<Box<Engine>>),
	Master(f32),
}

/// what the audio thread gives back, to be freed on the UI thread
#[allow(dead_code)]
enum Ret {
	Engine(Box<Engine>),
	Text(String),
}

#[derive(Clone, Copy, Default)]
struct MidiEv {
	epoch: u32,
	ns: u64,
	w: [u32; 4],
}

#[derive(Clone, Copy, Default)]
struct Batched {
	slot: usize,
	epoch: u32,
	ns: u64,
	/// its place in the batch: messages of one time keep their order
	seq: u32,
	w: [u32; 4],
}

const BATCH: usize = 2048;

/// A port's messages to the audio thread: its ring's two ends, and a flag they share. The port's end
/// (its one producer: the port's thread, or inject's): a full ring (the audio thread stalled) drops
/// the message, and every one after it until the audio thread has taken what the ring held and
/// ended every note (a Panic): a Note Off lost never leaves a note hanging.
struct PortTx {
	epoch: Arc<AtomicU32>,
	ring: Producer<MidiEv>,
	lost: Arc<AtomicBool>,
}
/// the audio thread's end of a port
struct PortRx {
	epoch: Arc<AtomicU32>,
	playing: u32,
	ring: Consumer<MidiEv>,
	lost: Arc<AtomicBool>,
}

fn port() -> (PortTx, PortRx) {
	let (tx, rx) = ring::new(1024);
	let lost = Arc::new(AtomicBool::new(false));
	let epoch = Arc::new(AtomicU32::new(0));
	(PortTx { ring: tx, epoch: epoch.clone(), lost: lost.clone() }, PortRx { ring: rx, epoch, playing: 0, lost })
}

impl PortTx {
	fn close(&self) {
		// The port is stopped. No marker has to fit in its ring and any
		// unread messages can be distinguished from a replacement port's.
		self.epoch.fetch_add(1, Ordering::Release);
	}
	fn push(&mut self, mut e: MidiEv) {
		e.epoch = self.epoch.load(Ordering::Relaxed);
		if self.lost.load(Ordering::Acquire) || self.ring.push(e).is_err() {
			self.lost.store(true, Ordering::Release);
		}
	}
}

/// the audio thread's (the UI thread's only while the audio is stopped)
struct AudioSide {
	/// the UI thread's commands
	cmds: Consumer<Cmd>,
	/// what goes back to the UI thread to be freed
	rets: Producer<Ret>,
	/// the MIDI: the ports', then inject()'s
	rings: Vec<PortRx>,
	held: Held,
	/// the samples as they go to the device, for the probe's thread
	probe: Producer<(f32, f32)>,
	/// the sound, at the stream's rate
	player: Player,
	batch: Box<[Batched; BATCH]>,
	/// the frames MIDI is placed at, on the engine's steps
	spread: StepSpread,
	/// the stream's clock as the xruns are counted on it (a new one for each stream)
	clock: XrunClock,
}

/// The callbacks' times on one stream: a callback later than 2.5 periods after the one before is an
/// xrun. A stream's first callback has nothing before it, so a restart (the gap while no stream
/// runs) is never one.
#[derive(Default)]
struct XrunClock {
	last_ns: Option<u64>,
}

impl XrunClock {
	/// a callback of n frames at the host's time host_ns: late?
	fn late(&mut self, host_ns: u64, n: usize, rate: i32) -> bool {
		let late = self.last_ns.is_some_and(|t| host_ns.wrapping_sub(t) > (2.5e9 * n as f64 / rate as f64) as u64);
		self.last_ns = Some(host_ns);
		late
	}
}

/// between the threads
struct Shared {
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
			Cmd::Swap(engine) => {
				let old = p.swap(engine);
				a.held = Held::default();
				let f = p.engine().map_or(0, Engine::frame);
				a.spread.reset(f);
				if let Some(old) = old
					&& let Err(r) = a.rets.push(Ret::Engine(old))
				{
					std::mem::forget(r); // (nothing freed on the audio thread)
				}
				self.generation.fetch_add(1, Ordering::SeqCst);
			}
			Cmd::Master(db) => p.safety_mut().set_target_db(db),
			Cmd::Panic => {
				p.panic();
				a.held = Held::default();
			}
			Cmd::SetFx(k, v) => p.set_fx(k, v),
			Cmd::LoadText(t) => {
				if let Some(e) = p.engine_mut() {
					let _ = e.instance_mut().load_preset(t.as_bytes());
				}
				if let Err(r) = a.rets.push(Ret::Text(t)) {
					std::mem::forget(r);
				}
				self.generation.fetch_add(1, Ordering::SeqCst);
			}
			c => {
				let Some(i) = p.engine_mut().map(Engine::instance_mut) else { return };
				match c {
					Cmd::SetParam(k, v) => {
						i.set_param(k, v);
					}
					Cmd::SetPreset(k) => {
						i.set_preset(k);
						self.generation.fetch_add(1, Ordering::SeqCst);
					}
					Cmd::Mono(on) => {
						i.set_mono(on); // (an engine without mono plays on, polyphonic)
					}
					_ => {}
				}
			}
		}
	}

	fn render_into(&self, a: &mut AudioSide, l: &mut [f32], r: &mut [f32], host_ns: u64) {
		let t0 = now_ns();
		while let Some(c) = a.cmds.pop() {
			self.apply(a, c);
		}
		// MIDI: every ring's messages at their frames, in time order
		let base = a.player.engine().map_or(0, Engine::frame);
		let mut k = 0;
		let mut lost = false;
		for (slot, port) in a.rings.iter_mut().enumerate() {
			// (a port that lost messages: once what its ring held is taken, it may push again; nothing
			// it pushes before that)
			let was_lost = port.lost.load(Ordering::Acquire);
			let mut taken = false;
			while k < BATCH {
				let Some(e) = port.ring.pop() else {
					taken = true;
					break;
				};
				a.batch[k] = Batched { slot, epoch: e.epoch, ns: e.ns, seq: k as u32, w: e.w };
				k += 1;
			}
			if was_lost && taken {
				lost = true;
				port.lost.store(false, Ordering::Release);
			}
		}
		// (in arrival order, across the ports; a port's own in its order: the keys are unique, so the
		// sort in place, which allocates nothing, keeps it)
		a.batch[..k].sort_unstable_by_key(|b| (b.ns, b.seq));
		let rate = a.player.rate();
		let step = ((rate + 499) / 500) as u64; // (the engine's 2 ms step, frames)
		// Read epochs after draining. A closed input's queued events are
		// discarded, and a replacement in its slot starts with no held notes.
		for (slot, port) in a.rings.iter_mut().enumerate() {
			let epoch = port.epoch.load(Ordering::Acquire);
			if epoch != port.playing {
				port.playing = epoch;
				let mut reset = false;
				a.held.close(slot, |w| {
					if !reset {
						let f = a.spread.place(base, step);
						reset = a.player.try_event(f, &w).is_err();
					}
				});
				if reset {
					a.held = Held::default();
				}
			}
		}
		for i in 0..k {
			let mut b = a.batch[i];
			if b.epoch != a.rings[b.slot].playing || !a.held.accept(b.slot, &mut b.w) {
				continue;
			}
			let f = a.spread.place(base, step); // (spread.rs: at most PER_STEP a step)
			if a.player.try_event(f, &b.w).is_err() {
				a.held = Held::default();
			}
			// measured: from the message's time to its frame's time in this output stream
			let at = host_ns as f64 + (f as f64 - base as f64) * 1e9 / rate as f64;
			let us = ((at - b.ns as f64) / 1e3) as i64;
			self.lat_n.fetch_add(1, Ordering::Relaxed);
			self.lat_sum.fetch_add(us, Ordering::Relaxed);
			self.lat_min.fetch_min(us, Ordering::Relaxed);
			self.lat_max.fetch_max(us, Ordering::Relaxed);
		}
		if lost {
			a.held = Held::default();
			a.player.panic(); // (every note ended: one whose Note Off was lost among them)
		}
		let played = a.player.render(l, r);
		let res = played.out;
		self.peak_l.max(res.peak_l);
		self.peak_r.max(res.peak_r);
		self.min_gain.min(res.min_gain);
		if played.fault {
			a.held = Held::default();
			self.faults.fetch_add(1, Ordering::SeqCst);
		}
		self.stopped.store(a.player.stopped() as i32, Ordering::SeqCst);
		self.voices.store(a.player.engine().map_or(0, |e| e.instance().active_voices()), Ordering::SeqCst);
		let n = l.len().max(1);
		let load = ((now_ns() - t0) as f64 * rate as f64 / (1e9 * n as f64)) as f32;
		let cpu = self.cpu.load() * 0.995;
		self.cpu.store(if load < cpu { cpu } else { load });
		if a.clock.late(host_ns, n, rate) {
			self.xruns.fetch_add(1, Ordering::SeqCst);
		}
	}

	/// the UI thread, with the audio thread stopped: the commands it hadn't taken
	fn apply_all(&self) {
		let mut side = self.side();
		let a = &mut *side;
		while let Some(c) = a.cmds.pop() {
			self.apply(a, c);
		}
	}
}

impl AudioCallback for Shared {
	fn render(&self, l: &mut [f32], r: &mut [f32], host_ns: u64, rate: i32) {
		// (the UI thread takes the lock only while the audio is stopped: never contended here; a
		// stream that opened again by itself at another rate plays silence until the UI thread has
		// set the engine to it: midi_refresh)
		match self.audio.try_lock() {
			Ok(mut a) if a.player.rate() == rate => self.render_into(&mut a, l, r, host_ns),
			_ => {
				l.fill(0.0);
				r.fill(0.0);
			}
		}
	}
	/// the samples as they go to the device: the probe tap
	fn tap(&self, l: &[f32], r: &[f32]) {
		// (the audio thread's side: as render, never contended)
		if self.probe_run.load(Ordering::Relaxed)
			&& let Ok(mut side) = self.audio.try_lock()
		{
			for (a, b) in l.iter().zip(r) {
				let _ = side.probe.push((*a, *b));
			}
		}
	}
}

/// one core a process
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Default)]
struct LatWindow {
	n: i64,
	min: f64,
	mean: f64,
	max: f64,
}

pub struct Core {
	shared: Arc<Shared>,
	/// the commands to the audio thread
	cmds: Producer<Cmd>,
	/// what the audio thread gives back, to be freed here
	rets: Consumer<Ret>,
	/// the MIDI ports' rings, until MIDI starts (its sink has them then)
	midi_rings: Vec<PortTx>,
	/// inject()'s ring
	inject: PortTx,
	/// the probe's samples, until its thread starts
	probe: Option<Consumer<(f32, f32)>>,
	start_ns: u64,
	catalog: Catalog,
	/// a scan of the packages folder on its own thread
	scan: Option<JoinHandle<Catalog>>,
	catalog_gen: u32,
	folders: Folders,
	data_dir: Option<PathBuf>,
	/// the data folder's lock, held while the core runs
	lock: Option<std::fs::File>,
	settings: Settings,
	/// the settings changed since they were written; the last write failed
	settings_dirty: bool,
	settings_unsaved: bool,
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
	/// the playing engine's entry as it was chosen (a rescan doesn't change it)
	engine: Option<Entry>,
	engine_key: String,
	ui: Option<View>,
	preset: i32,
	mono: bool,
	master_db: f32,
	/// the master effects' values (the audio thread's player has them too)
	fx_values: [f32; fx::COUNT],
	lat_last: LatWindow,
	probe_th: Option<JoinHandle<()>>,
}

impl Core {
	/// starts the core; Err when one is running already (in this process, or on its data folder in
	/// another: an app started twice)
	pub fn start(o: &Options) -> Result<Core, Error> {
		let lock = o.data_dir.as_deref().map(hold_folder).transpose()?;
		if RUNNING.swap(true, Ordering::SeqCst) {
			return Err(Error::Running);
		}
		let (cmds, cmds_rx) = ring::new(1024);
		let (rets_tx, rets) = ring::new(1024);
		let (mut midi_rings, rings): (Vec<_>, Vec<_>) = (0..=SLOTS).map(|_| port()).unzip();
		let inject = midi_rings.pop().expect("SLOTS + 1 rings");
		let (probe_tx, probe) = ring::new(1 << 17);
		let shared = Arc::new(Shared {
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
				cmds: cmds_rx,
				rets: rets_tx,
				rings,
				held: Held::default(),
				probe: probe_tx,
				player: Player::default(),
				batch: Box::new([Batched::default(); BATCH]),
				spread: StepSpread::default(),
				clock: XrunClock::default(),
			}),
		});
		let mut c = Core {
			shared,
			cmds,
			rets,
			midi_rings,
			inject,
			probe: Some(probe),
			start_ns: now_ns(),
			catalog: Catalog::default(),
			scan: None,
			catalog_gen: 0,
			folders: Folders::builtin(PathBuf::new()),
			data_dir: None,
			lock,
			settings: Settings::default(),
			settings_dirty: false,
			settings_unsaved: false,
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
			fx_values: fx::defaults(),
			lat_last: LatWindow::default(),
			probe_th: None,
		};
		c.begin(o);
		Ok(c)
	}

	fn begin(&mut self, o: &Options) {
		self.data_dir.clone_from(&o.data_dir);
		self.settings = self.data_dir.as_deref().map(|d| Settings::read(&d.join("settings.json"))).unwrap_or_default();
		let packages = o.engines_dir.clone().unwrap_or_else(paths::packages_dir);
		if self.data_dir.is_some() {
			make_dirs(&packages); // (the app's: the folder the user puts packages in)
		}
		let images = o.images_dir.clone().unwrap_or_else(paths::images_dir);
		self.folders = Folders::new(o.builtin_dir.clone().unwrap_or_else(builtin_dir), packages, images);
		self.catalog = Catalog::scan(&self.folders);

		self.no_audio = o.no_audio;
		let mut audio = if self.no_audio { AudioOut::null(48000) } else { AudioOut::device() };
		let mut cfg = AudioConfig {
			device: self.settings.output_device.clone(), // ("" the system's default)
			mode: self.settings.audio_mode,
			// (exclusive: 256 frames, about 5 ms, unless chosen; 0 is the device's smallest)
			frames: self.settings.exclusive_buffer.map_or(256, |f| f.max(0)),
			// what earlier streams learned per endpoint: the exclusive buffer it sustains, or shared only
			learned: self.settings.learned.clone(),
			..Default::default()
		};
		// (the null sink's only: ioquay's fake endpoints and test volume)
		#[cfg(feature = "testing")]
		if self.no_audio {
			cfg.simulate = o.simulate.clone();
		}
		if self.no_audio
			&& let Some(p) = o.null_period
		{
			cfg.frames = p; // (the null sink's period, tests)
		}
		audio.configure(&cfg);
		self.config = cfg;
		self.audio = Some(audio);
		let db = self.settings.master_db.map_or(START_DEFAULT_DB, |db| master_db(db).min(START_MAX_DB));
		// the master effects as they were left (by name; one not there, or not a number: its default)
		for (i, p) in fx::params().iter().enumerate() {
			let v = self.settings.effects.get(text(p.name)).and_then(|&v| fx::stored_value(i, v));
			self.fx_values[i] = v.unwrap_or(p.def);
		}
		{
			let mut a = self.shared.side();
			for (i, &v) in self.fx_values.iter().enumerate() {
				a.player.set_fx(i, v);
			}
			a.player.safety_mut().set_target_db(db);
		}
		self.master_db = db;

		// the sound: the last engine and preset, else the first engine, played as they are kept (the
		// settings change only when the user chooses: an engine not playable now, its package gone or
		// refused after an update, is chosen again when it is). Made at 48 kHz: the stream opened sets
		// it to its own rate
		let key = self.settings.engine.clone();
		let first = self.catalog.entries().iter().find(|x| x.component.is_ok()).map(|x| x.key.clone());
		if self.play_engine(&key).is_ok() {
			let saved = self.engine.as_ref().and_then(|e| {
				e.presets.iter().position(|p| match (&self.settings.preset_tag, p) {
					(Some(saved), Preset::File { tag, .. }) => tag == saved,
					(Some(_), Preset::Factory { .. }) => false,
					(None, _) => p.name() == self.settings.preset, // factory or legacy settings
				})
			});
			if let Some(i) = saved {
				let _ = self.play_preset(i as i32);
			}
		} else if let Some(k) = first {
			let _ = self.play_engine(&k);
		}

		let _ = self.open_audio(); // (Err: the output's state says why)
		if let Some(probe) = &o.probe_wav
			&& let Some(mut rx) = self.probe.take()
			&& let Ok(mut wav) = WavWriter::create(probe, self.rate)
		{
			self.shared.probe_run.store(true, Ordering::SeqCst);
			let sh = self.shared.clone();
			self.probe_th = Some(std::thread::spawn(move || {
				let mut drain = |wav: &mut WavWriter| {
					while let Some((l, r)) = rx.pop() {
						let _ = wav.write(&[l], &[r]);
					}
				};
				while sh.probe_run.load(Ordering::SeqCst) {
					drain(&mut wav);
					std::thread::sleep(Duration::from_millis(20));
				}
				drain(&mut wav);
				let _ = wav.finish();
			}));
		}
		self.run_audio(false);
		if !o.no_midi {
			let mut midi = MidiIn::default();
			midi.set_disabled(self.settings.midi_off_ids.clone(), self.settings.midi_off.clone());
			let sh = self.shared.clone();
			// (each slot's calls come from one thread at a time: its lock is never contended)
			let rings: Vec<Mutex<PortTx>> = std::mem::take(&mut self.midi_rings).into_iter().map(Mutex::new).collect();
			midi.start(Box::new(move |slot, packet| {
				let mut tx = rings[slot].lock().unwrap_or_else(|e| e.into_inner());
				let Some((w, ns)) = packet else {
					tx.close();
					return;
				};
				let mut e = MidiEv { ns, ..Default::default() };
				let n = w.len().min(4);
				e.w[..n].copy_from_slice(&w[..n]);
				tx.push(e);
				sh.midi_count.fetch_add(1, Ordering::Relaxed);
			}));
			self.midi = Some(midi);
			self.save_midi();
		}
	}

	/// the core stopped: its threads joined, the probe file finished
	pub fn stop(&mut self) {
		if self.shut {
			return;
		}
		self.shut = true;
		if let Some(s) = self.scan.take() {
			let _ = s.join();
		}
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
		let _ = self.shared.side().player.swap(None); // (freed here)
		self.write_settings();
		self.lock = None;
		RUNNING.store(false, Ordering::SeqCst);
	}

	// --- the catalog and the sound -------------------------------------------------------------------

	pub fn catalog(&self) -> Vec<EngineInfo> {
		self.catalog.entries().iter().map(EngineInfo::from).collect()
	}
	/// the packages folder the core scans
	pub fn engines_dir(&self) -> &Path {
		self.folders.packages.as_ref().map_or(Path::new(""), |p| &p.folder) // (the core's always has one)
	}
	/// the built-in engines' folder
	pub fn builtin_dir(&self) -> &Path {
		&self.folders.builtin
	}
	/// scan the packages folder again, off the UI thread (midi_refresh() also does it by itself when
	/// the folder changed): status().catalog changes when the new catalog is in. One scan at a time:
	/// a change during it is seen at the next refresh
	pub fn rescan(&mut self) {
		if self.scan.is_some() {
			return;
		}
		let f = self.folders.clone();
		self.scan = Some(std::thread::spawn(move || Catalog::scan(&f)));
	}
	/// a scan that has finished: its catalog in. (The sound is the engine as it was chosen, its entry
	/// with its presets and component, whatever the folder holds now: its package changed, half
	/// written or gone; chosen again, it plays the catalog's.)
	fn take_scan(&mut self) {
		if !self.scan.as_ref().is_some_and(JoinHandle::is_finished) {
			return;
		}
		if let Some(Ok(cat)) = self.scan.take().map(JoinHandle::join) {
			self.catalog = cat;
			self.catalog_gen += 1;
		}
	}
	/// the packages folder changed since the last scan: scan it again
	fn rescan_if_changed(&mut self) {
		if self.catalog.stale() {
			self.rescan();
		}
	}

	/// play an engine by its catalog key, and keep it for the next start; Err: unknown or refused
	pub fn select_engine(&mut self, key: &str) -> Result<(), Error> {
		self.play_engine(key)?;
		self.save_sound();
		Ok(())
	}
	fn play_engine(&mut self, key: &str) -> Result<(), Error> {
		self.drain_rets();
		let Some((e, c)) = self.catalog.find(key).and_then(|e| Some((e.clone(), *e.component.as_ref().ok()?))) else {
			return Err(Error::NoEngine(key.into()));
		};
		let mut engine = Engine::new(c, self.rate).map_err(Error::Init)?;
		let fp = engine.instance().preset();
		let mut preset = e.presets.iter().rposition(|p| p.factory() == Some(fp)).map_or(-1, |i| i as i32);
		// a package of preset files only: its first preset (not live yet: set here)
		if preset < 0
			&& let Some(p @ Preset::File { .. }) = e.presets.first()
		{
			let _ = p.apply(engine.instance_mut());
			preset = 0;
		}
		// (a package's own engine is stopped at its first overload; a presets-only package plays a
		// built-in engine's library)
		engine.set_strict(!e.is_builtin() && !self.is_builtin_component(c));
		// (the view is the UI's once the engine is sent: what the UI shows is what plays; one not
		// sent is freed here)
		let view = engine.instance().view();
		self.send(Cmd::Swap(Some(engine)))?;
		self.ui = Some(view);
		self.engine = Some(e);
		self.engine_key = key.to_string();
		self.preset = preset;
		self.mono = false;
		Ok(())
	}
	/// Factory names and package section tags survive reordering. Two files
	/// in the same package can have identical display titles.
	fn save_sound(&mut self) {
		let preset = usize::try_from(self.preset).ok().and_then(|i| self.engine.as_ref()?.presets.get(i));
		self.settings.engine.clone_from(&self.engine_key);
		self.settings.preset = preset.map(|p| p.name().to_string()).unwrap_or_default();
		self.settings.preset_tag = match preset {
			Some(Preset::File { tag, .. }) => Some(tag.clone()),
			_ => None,
		};
		self.save_settings();
	}

	/// a built-in engine's component
	fn is_builtin_component(&self, c: Component) -> bool {
		self.catalog.entries().iter().any(|b| b.is_builtin() && b.component == Ok(c))
	}

	/// a preset of the list sound() gives; Err: no such preset
	pub fn select_preset(&mut self, i: i32) -> Result<(), Error> {
		self.play_preset(i)?;
		self.save_sound();
		Ok(())
	}
	fn play_preset(&mut self, i: i32) -> Result<(), Error> {
		let p = match (&self.engine, &self.ui) {
			(Some(e), Some(_)) if i >= 0 && (i as usize) < e.presets.len() => e.presets[i as usize].clone(),
			_ => return Err(Error::NoPreset),
		};
		self.send(match p {
			Preset::Factory { index, .. } => Cmd::SetPreset(index),
			Preset::File { text, .. } => Cmd::LoadText(text),
		})?;
		self.preset = i;
		Ok(())
	}
	pub fn set_param(&mut self, i: usize, v: f32) -> Result<(), Error> {
		match &self.ui {
			Some(u) if i < u.c().params().len() => self.send(Cmd::SetParam(i, v)),
			_ => Err(Error::NoParameter),
		}
	}
	pub fn set_mono(&mut self, on: bool) -> Result<(), Error> {
		self.send(Cmd::Mono(on))?;
		self.mono = on;
		Ok(())
	}
	/// a master effect's value (the board's parameters, target 1 of its protocol), kept in the
	/// settings (Settings::effects); Err: no such effect parameter, or NaN
	pub fn set_fx(&mut self, i: usize, v: f32) -> Result<(), Error> {
		let w = fx::stored_value(i, v).ok_or(Error::NoEffect)?;
		self.send(Cmd::SetFx(i, w))?;
		self.fx_values[i] = w;
		self.settings.effects.insert(text(fx::params()[i].name).to_string(), w);
		self.save_settings();
		Ok(())
	}
	/// every note off, the engine reset
	pub fn panic(&mut self) -> Result<(), Error> {
		self.send(Cmd::Panic)
	}
	/// the master level, dB (-60 .. +6; -60 is silence, as is NaN)
	pub fn set_master_db(&mut self, db: f32) -> Result<(), Error> {
		let db = master_db(db);
		self.send(Cmd::Master(db))?;
		self.master_db = db;
		self.settings.master_db = Some(db);
		self.save_settings();
		Ok(())
	}

	/// the knobs: a preset file's own heroes, else the factory preset's, else the engine's (awva-host's,
	/// as the plugins' editor's)
	fn heroes(&self) -> Vec<usize> {
		let (Some(u), Some(e)) = (&self.ui, &self.engine) else { return Vec::new() };
		let c = u.c();
		match usize::try_from(self.preset).ok().and_then(|i| e.presets.get(i)) {
			Some(Preset::File { heroes, .. }) if !heroes.is_empty() => c.heroes(heroes.iter().map(String::as_str)),
			p => c.heroes(c.hero_names(p.and_then(Preset::factory).unwrap_or(-1))),
		}
	}

	/// the sound: its engine, presets, the preset chosen, heroes, parameters; None: none plays
	pub fn sound(&mut self) -> Option<Sound> {
		self.drain_rets();
		let (Some(e), Some(u)) = (&self.engine, &self.ui) else { return None };
		let c = u.c();
		let heroes = self.heroes();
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
			presets: e.presets.iter().map(|p| PresetInfo { name: p.name().into(), factory: p.factory().is_some() }).collect(),
			preset: self.preset,
			heroes,
			params: c
				.params()
				.iter()
				.enumerate()
				.map(|(i, p)| ParamInfo {
					name: text(p.name).into(),
					group: text(p.group).into(),
					min: p.min as f64,
					max: p.max as f64,
					kind: p.kind,
					def: p.def as f64,
					value: u.param(i) as f64,
					label: text(p.label).into(),
					hover: text(p.hover).into(),
					icon: text(p.icon).into(),
				})
				.collect(),
			mono: self.mono,
			effects: fx::params()
				.iter()
				.zip(self.fx_values)
				.map(|(p, v)| ParamInfo {
					name: text(p.name).into(),
					group: text(p.group).into(),
					min: p.min as f64,
					max: p.max as f64,
					kind: p.kind,
					def: p.def as f64,
					value: v as f64,
					label: text(p.label).into(),
					hover: text(p.hover).into(),
					icon: fx_icon(text(p.name)).into(),
				})
				.collect(),
			effect_heroes: fx::heroes().collect(),
		})
	}

	/// the figures (a scan that has finished taken in first)
	pub fn status(&mut self) -> Status {
		self.take_scan();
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
			settings_unsaved: self.settings_unsaved,
		}
	}

	/// a command to the audio thread; Err: its ring is full (the audio thread isn't taking them), the
	/// command not sent (and freed here: an instance in it was never the audio thread's)
	fn send(&mut self, c: Cmd) -> Result<(), Error> {
		self.cmds.push(c).map_err(|_| Error::Stalled)
	}
	fn drain_rets(&mut self) {
		while self.rets.pop().is_some() {}
	}

	// --- MIDI ----------------------------------------------------------------------------------------

	/// the ports: name, enabled, state ("open", "closed", "busy", "failed"), message
	pub fn midi_ports(&self) -> Vec<MidiPortInfo> {
		self.midi.as_ref().map(MidiIn::ports).unwrap_or_default()
	}
	/// the OS's ports again, the packages folder again when it changed, and the audio onto a new
	/// default output (call every second or two)
	/// (the tests') the system's default output moves to a fake endpoint of the list, as the
	/// system's watch reports it; the core follows at its next refresh
	#[cfg(feature = "testing")]
	pub fn simulate_default_output(&mut self, id: &str) {
		self.config.simulate.default = id.into();
		if let Some(a) = self.audio.as_mut() {
			a.config.simulate.default = id.into();
		}
		let id = std::ffi::CString::new(id).unwrap_or_default();
		// SAFETY: a NUL-terminated id; ioquay copies it before it returns
		unsafe { ioquay_sys::ioq_test_default_output(id.as_ptr()) };
	}
	pub fn midi_refresh(&mut self) {
		self.drain_rets();
		self.write_settings();
		self.take_scan();
		if let Some(m) = self.midi.as_mut() {
			m.refresh();
			self.save_midi();
		}
		self.rescan_if_changed(); // (a package written while the app runs is listed within two seconds)
		let Some(audio) = &self.audio else { return };
		// the system's default output changed: play on the new one, if it's the one playing (faded in,
		// at -12 dB at most, as at the start); an output came or went: the chosen one, if that's it;
		// the stream opened again by itself at another rate (its device's format changed): the engine
		// set to it
		let (def, devs) = (audio.take_default_changed(), audio.take_devices_changed());
		let a = self.audio_state();
		let mut restart = a.rate != self.rate || def && (self.config.device.is_empty() || a.missing);
		if devs && !self.config.device.is_empty() {
			let present = audio.devices().iter().any(|d| d.id == self.config.device);
			restart = restart || present == a.missing || a.state == StreamState::Failed;
		}
		if restart {
			let _ = self.restart_audio(def || devs); // (Err: the output's state says why)
		}
	}
	/// Enable one input by MidiPortInfo::id. Accept an unambiguous display
	/// name from older clients, but never select a group of ports by name.
	pub fn midi_enable(&mut self, id: &str, on: bool) {
		let Some(m) = self.midi.as_mut() else { return };
		let ports = m.ports();
		let Some(port) = ports.iter().find(|p| p.id == id).or_else(|| ports.iter().find(|p| p.name == id)) else { return };
		m.enable(&port.id, on);
		self.save_midi();
	}
	fn save_midi(&mut self) {
		let Some(m) = self.midi.as_ref() else { return };
		let (ids, names) = m.disabled();
		if ids != &self.settings.midi_off_ids || names != &self.settings.midi_off {
			self.settings.midi_off_ids.clone_from(ids);
			self.settings.midi_off.clone_from(names);
			self.save_settings();
		}
	}
	/// UMP words straight into the sound, as from a port (tests, smoke runs)
	pub fn ump(&mut self, w: &[u32]) {
		let t = now_ns();
		let mut i = 0;
		while i < w.len() {
			let n = ump::words(w[i]).min(w.len() - i);
			let mut e = MidiEv { ns: t, ..Default::default() };
			e.w[..n].copy_from_slice(&w[i..i + n]);
			self.inject.push(e);
			self.shared.midi_count.fetch_add(1, Ordering::Relaxed);
			i += n;
		}
	}
	/// MIDI 1.0 bytes straight into the sound, as from a port (one or more whole messages)
	pub fn midi1(&mut self, bytes: &[u8]) {
		let w = midi1_to_ump(bytes);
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
			i.state = StreamState::Failed;
			i.message = d.message;
			i.backend = d.backend;
		}
		i
	}

	/// the output: what plays, what was asked for, the endpoint's bus, what it learned, the output
	/// chosen and whether it's there (the notice: the line that says it isn't)
	pub fn audio(&self) -> AudioInfo {
		let i = self.audio_state();
		let notice = if i.missing {
			let n = &self.settings.output_device_name;
			format!("{} isn't connected: playing the default", if n.is_empty() { "The output chosen" } else { n.as_str() })
		} else {
			String::new()
		};
		AudioInfo {
			backend: i.backend,
			device: i.device,
			state: i.state,
			message: i.message,
			rate: i.rate as i64,
			buffer: i.buffer as i64,
			mode: i.mode,
			wanted: self.config.mode,
			frames: self.config.frames as i64,
			exclusive_available: i.exclusive_available,
			volume: i.volume as f64,
			bus: i.bus,
			learned: i.learned,
			chosen: self.config.device.clone(),
			missing: i.missing,
			notice,
		}
	}

	/// every output endpoint, read without opening one
	pub fn audio_devices(&self) -> Vec<OutputDeviceInfo> {
		self.audio.as_ref().map(|a| a.devices().into_iter().map(OutputDevice::info).collect()).unwrap_or_default()
	}

	/// the output: an id audio_devices() lists, or "" the system's default; restarts the audio on it,
	/// faded in at -12 dB at most, as at the start; kept for the next start (with its name, for the
	/// line when it's missing). Err: no such output
	pub fn set_audio_device(&mut self, id: &str) -> Result<(), Error> {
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
				return Err(Error::NoOutput);
			}
		}
		self.config.device = id.to_string();
		self.settings.output_device = id.to_string();
		self.settings.output_device_name = name;
		self.save_settings();
		self.restart_audio(true)
	}

	/// the output mode: shared (the default) or exclusive (Windows: the device to this app alone, the
	/// Windows volume applied by the app; frames: the buffer asked for, 0 the device's smallest, None
	/// keeps it); restarts the audio, faded in. Kept for the next start.
	pub fn set_audio_mode(&mut self, mode: AudioMode, frames: Option<i32>) -> Result<(), Error> {
		self.config.mode = mode;
		if mode == AudioMode::Exclusive {
			// (asked again: the endpoint's buffer measured again)
			let a = self.audio_state();
			if !a.endpoint.is_empty() {
				self.config.learned.remove(&a.endpoint);
				self.settings.learned.remove(&a.endpoint);
			}
		}
		if let Some(f) = frames {
			self.config.frames = if f == 0 { 0 } else { f.clamp(16, 4096) }; // (0: the smallest)
		}
		self.settings.audio_mode = mode;
		self.settings.exclusive_buffer = Some(self.config.frames);
		self.save_settings();
		if let Some(a) = self.audio.as_mut() {
			a.configure(&self.config);
		}
		self.restart_audio(false)
	}

	/// the audio thread's glitches into the data folder's audio.log, with the stream's state
	fn log_glitches(&mut self) {
		let Some(path) = self.data_dir.as_ref().map(|d| d.join("audio.log")) else { return };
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
				a.mode.name(),
				a.rate,
				a.buffer,
				a.period,
				a.glitches,
				a.recoveries
			));
		}
		let mut old = files::read(&path, 1 << 20).unwrap_or_default();
		if old.len() > 1 << 19 {
			old = old[old.len() - (1 << 18)..].to_vec(); // (the last 256 KB kept)
		}
		old.extend_from_slice(s.as_bytes());
		let _ = files::write(&path, &old);
	}

	/// what the stream learned about its endpoint (a Bluetooth endpoint's buffer, or shared only)
	/// into the settings, for the next start
	fn remember_endpoint(&mut self) {
		let Some(audio) = &self.audio else { return };
		let a = audio.info();
		if a.endpoint.is_empty() || a.learned == Learned::Nothing {
			return;
		}
		self.config.learned.insert(a.endpoint.clone(), a.learned);
		if self.settings.learned.get(&a.endpoint) != Some(&a.learned) {
			self.settings.learned.insert(a.endpoint, a.learned);
			self.save_settings();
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
	/// or the default playing changed): the level at -12 dB at most, as at the start. Err: the engine
	/// doesn't run at the output's rate (the sound plays on without a device; the output's state says
	/// why)
	pub fn restart_audio(&mut self, new_device: bool) -> Result<(), Error> {
		if self.audio.is_none() {
			return Err(Error::NotStarted);
		}
		let before = self.audio_state(); // (the counts carry over a restart)
		self.glitches_base = before.glitches;
		self.recoveries_base = before.recoveries;
		self.remember_endpoint();
		self.stop_audio();
		let cfg = self.config.clone();
		if let Some(audio) = self.audio.as_mut() {
			audio.configure(&cfg); // (with what the stream learned)
		}
		let r = self.open_audio();
		self.run_audio(new_device);
		r
	}

	/// the stream opened, not started, on the output configured (no audio thread runs); the engine
	/// set to the rate it opened at. Err: the engine doesn't run at that rate: the stream refused, the
	/// null sink at the engine's rate instead (the sound keeps running without a device, as when
	/// there's none)
	fn open_audio(&mut self) -> Result<(), Error> {
		self.shared.apply_all(); // (what the audio thread hadn't taken, applied here)
		self.drain_rets();
		self.fallback = None;
		let cb: Arc<dyn AudioCallback> = self.shared.clone();
		let Some(audio) = self.audio.as_mut() else { return Ok(()) };
		let mut r = Ok(());
		if audio.open(cb.clone()) {
			let rate = audio.rate();
			r = self.set_rate(rate);
			if let (Err(why), Some(audio)) = (&r, self.audio.as_mut()) {
				audio.refuse(&why.to_string());
			}
		}
		if self.audio.as_ref().is_some_and(|a| !a.is_open()) {
			let mut f = AudioOut::null(self.rate);
			f.open(cb);
			self.fallback = Some(f);
		}
		r
	}

	/// the engine and the effects at the stream's rate (the engine initialised again, its sound
	/// kept); Err: the effects or the engine don't run at it (nothing changed: Player::set_rate)
	fn set_rate(&mut self, r: i32) -> Result<(), Error> {
		let mut a = self.shared.side();
		if r != a.player.rate() {
			a.player.set_rate(r).map_err(|e| match e {
				RateError::Effects(r) => Error::Effects(r),
				RateError::Init(e) => Error::Init(e),
			})?;
			a.held = Held::default();
			self.rate = r;
		}
		Ok(())
	}

	/// the stream opened, started: the effects and the safety chain from silence at its rate, faded
	/// in (new_device: at -12 dB at most, as at the start); a new stream's clock (no xrun across the
	/// gap) and a new window of MIDI latency
	fn run_audio(&mut self, new_device: bool) {
		let lowered = new_device && self.master_db > START_MAX_DB;
		{
			let mut a = self.shared.side();
			a.player.restart();
			if lowered {
				a.player.safety_mut().set_target_db(START_MAX_DB);
			}
			a.player.safety_mut().fade_in(0.300);
			a.clock = XrunClock::default();
		}
		let sh = &self.shared;
		sh.lat_n.store(0, Ordering::SeqCst);
		sh.lat_sum.store(0, Ordering::SeqCst);
		sh.lat_min.store(i64::MAX, Ordering::SeqCst);
		sh.lat_max.store(i64::MIN, Ordering::SeqCst);
		if lowered {
			self.master_db = START_MAX_DB;
			self.settings.master_db = Some(START_MAX_DB);
			self.save_settings();
		}
		match (&mut self.fallback, &mut self.audio) {
			(Some(f), _) => f.run(),
			(None, Some(a)) => a.run(),
			_ => {}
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

	/// the UI's theme, kept between starts
	pub fn theme(&self) -> Theme {
		self.settings.theme
	}
	pub fn set_theme(&mut self, t: Theme) {
		self.settings.theme = t;
		self.save_settings();
	}
	/// the settings changed: written at the next refresh (every second or two) and at the stop
	fn save_settings(&mut self) {
		self.settings_dirty = true;
	}
	/// the settings into the data folder, if they changed; a failed write is tried again at the next
	/// refresh, and the status says so meanwhile
	fn write_settings(&mut self) {
		if !self.settings_dirty {
			return;
		}
		let written = self.data_dir.as_ref().is_none_or(|d| self.settings.write(&d.join("settings.json")).is_ok());
		self.settings_dirty = !written;
		self.settings_unsaved = !written;
	}
}

/// the data folder held by this process alone: its awva.lock locked (the OS lets it go when the
/// process ends, however it ends); Err: another process holds it
fn hold_folder(d: &Path) -> Result<std::fs::File, Error> {
	make_dirs(d);
	let f = std::fs::OpenOptions::new()
		.create(true)
		.truncate(false)
		.write(true)
		.open(d.join("awva.lock"))
		.map_err(|e| Error::DataFolder(d.into(), e.to_string()))?;
	match f.try_lock() {
		Ok(()) => Ok(f),
		Err(std::fs::TryLockError::WouldBlock) => Err(Error::Held),
		Err(std::fs::TryLockError::Error(e)) => Err(Error::DataFolder(d.into(), e.to_string())),
	}
}

impl Drop for Core {
	fn drop(&mut self) {
		self.stop();
	}
}

/// a master effect's icon: the effects' parameters have none (awva-fx's text: a label and a hover
/// text), so the screen shows the icon vocabulary's closest concept (docs/icons.md), or none where no
/// concept names the effect (the phaser, the delay, the reverb's level, the pan, the width, bypass)
fn fx_icon(name: &str) -> &'static str {
	match name {
		"drive" => "drive",
		"tilt" | "dltone" => "tone",
		"chmix" => "ensemble+amount",
		"chrate" => "ensemble+rate",
		"chdepth" => "ensemble+depth",
		"chens" => "ensemble",
		"trdepth" => "tremolo+depth",
		"trrate" => "tremolo+rate",
		"rvdecay" => "decay",
		"level" => "level",
		_ => "",
	}
}

#[cfg(test)]
mod tests {
	use super::{MidiEv, XrunClock, port};

	#[test]
	fn a_reused_port_distinguishes_messages_queued_before_close() {
		let (mut tx, mut rx) = port();
		tx.push(MidiEv { w: [0x2090_3c70, 0, 0, 0], ..Default::default() });
		tx.close();
		tx.push(MidiEv { w: [0x2090_4070, 0, 0, 0], ..Default::default() });
		let prior = rx.ring.pop().expect("old input");
		let current = rx.ring.pop().expect("new input");
		let epoch = rx.epoch.load(std::sync::atomic::Ordering::Acquire);
		assert_ne!(prior.epoch, epoch);
		assert_eq!(current.epoch, epoch);
	}

	#[test]
	fn a_callback_late_on_its_stream_is_an_xrun_and_a_new_streams_first_never() {
		let (n, rate) = (1024, 48000); // (a period of 21.3 ms: late past 53.3 ms)
		let mut c = XrunClock::default();
		assert!(!c.late(1_000_000_000, n, rate), "the first callback");
		assert!(!c.late(1_021_000_000, n, rate), "on time");
		assert!(!c.late(1_074_000_000, n, rate), "2.49 periods");
		assert!(c.late(1_128_000_000, n, rate), "2.53 periods: an xrun");
		// a restart: the stream closed for half a second, a new one's clock
		let mut c = XrunClock::default();
		assert!(!c.late(1_628_000_000, n, rate), "a new stream's first callback, however long the gap");
	}
}
