// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// Audio out on ioquay (core/third_party/ioquay: WASAPI, CoreAudio, ALSA): one output stream on the
// output chosen (AudioConfig::device; one that isn't there plays the default, AudioState::missing)
// or the system's default, each opened on its device's id: when the default moves, the core follows
// it (a restart at the start level), never ioquay by itself.
//   shared (the default): the system mixer's rate and format; one period queued ahead of the mixer
//     (WASAPI: the smallest IAudioClient3 period of at least 128 frames), so the latency is the
//     period and what the driver reports.
//   exclusive (on request): the device's own buffer, the size asked for (at least its smallest); the
//     Windows volume applied by ioquay as the mixer would. A device whose volume can't be read,
//     that another app holds, or that ioquay's Bluetooth policy keeps shared plays shared, and
//     the message says why. A Bluetooth endpoint's buffer starts at its default period and doubles
//     on its glitches (what it learned: AudioState::learned, kept by the app per endpoint).
// The glitches (late wake-ups, slow renders, stalls, failures) are ioquay's; a storm of them opens
// the stream again; a device that fails or goes away leaves the stream running in real time
// without it. The null sink is a ioquay null device (no device: the callback in real time), or,
// for tests, a fake endpoint (AudioConfig::simulate_*) with the same policy on a schedule.
//
// A stream opens paused: the core sets the engine to the rate it opened at (rate()), then starts it
// (run()). The callback is given stereo float buffers to fill, the host time of the buffer and the
// rate the stream plays it at; after the backend's own last stage (the exclusive mode's volume) it
// is given the exact samples the device gets (tap()).
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use ioquay_sys as ioq;

use crate::info::{AudioMode, Bus, Learned, StreamState};
use crate::platform::now_ns;

/// the most frames a render call is given
pub const MAX_FRAMES: usize = 8192;

pub trait AudioCallback: Send + Sync {
	/// fill l and r (at most MAX_FRAMES); host_ns: the buffer's time on now_ns()'s clock; rate: the
	/// stream's, as it plays this buffer (a stream opened again by itself may run at another)
	fn render(&self, l: &mut [f32], r: &mut [f32], host_ns: u64, rate: i32);
	/// the samples as they go to the device (after the backend's own volume stage, if any)
	fn tap(&self, _l: &[f32], _r: &[f32]) {}
}

/// a glitch, as the audio thread saw it: kind 1 a late wake-up (dt_us since the last), 2 a render
/// that took most of the period (render_us), 3 no event for 200 ms, 4 the device failed
#[derive(Clone, Copy, Debug, Default)]
pub struct Glitch {
	pub ns: u64,
	pub kind: i32,
	pub dt_us: i64,
	pub render_us: i64,
	pub pad: u32,
}

/// an output endpoint, as devices() lists it (nothing opened): its id (WASAPI's endpoint id,
/// CoreAudio's device UID, ALSA's PCM name), its name, its bus, the system's default; a simulated
/// one (the tests' fake list) its rate too, the rate its fake stream opens at
#[derive(Clone, Debug, Default)]
pub struct OutputDevice {
	pub id: String,
	pub name: String,
	pub bus: Bus,
	pub is_default: bool,
	#[cfg(feature = "testing")]
	pub rate: i32,
}

impl OutputDevice {
	/// as the UI lists it
	pub fn info(self) -> crate::info::OutputDeviceInfo {
		crate::info::OutputDeviceInfo { id: self.id, name: self.name, bus: self.bus, is_default: self.is_default }
	}
}

#[derive(Clone, Debug)]
pub struct AudioConfig {
	/// the output chosen (an OutputDevice id); "" the system's default
	pub device: String,
	/// shared, or WASAPI exclusive mode (Windows) on request only
	pub mode: AudioMode,
	/// the exclusive buffer asked for, frames (the device aligns it; 0: its smallest)
	pub frames: i32,
	/// what earlier streams learned per endpoint (its id)
	pub learned: BTreeMap<String, Learned>,
	/// the null sink as an endpoint (tests)
	#[cfg(feature = "testing")]
	pub simulate: Simulation,
}

impl Default for AudioConfig {
	fn default() -> Self {
		Self {
			device: String::new(),
			mode: AudioMode::Shared,
			frames: 256,
			learned: BTreeMap::new(),
			#[cfg(feature = "testing")]
			simulate: Simulation::default(),
		}
	}
}

/// Tests (the feature "testing": ioquay's test build): the null sink as an endpoint, on ioquay's
/// fake endpoints and test volume
#[cfg(feature = "testing")]
#[derive(Clone, Debug, Default)]
pub struct Simulation {
	/// apply an exclusive endpoint volume of this level
	pub volume_db: Option<f32>,
	/// a fake exclusive endpoint: its bus (None: none), the least time between its wake-ups (ms: a
	/// late wake-up whenever a period is shorter)
	pub bus: Option<Bus>,
	pub wake_ms: f64,
	/// a fake endpoint list: devices() gives it; the one chosen (or the default) is the fake
	/// endpoint, on its bus, at its rate (0: the null sink's)
	pub devices: Vec<OutputDevice>,
	/// the system's default among them, by id ("": the first); Core::simulate_default_output moves it
	/// (as the system's watch reports a move)
	pub default: String,
	/// the time an output takes to open, ms (a device's takes tens of them)
	pub open_ms: f64,
}

/// the null sink's simulation as ioquay's test setup of its stream, and the fake endpoint's name; its
/// id and whether the output chosen is missing from the list into id and missing
#[cfg(feature = "testing")]
fn simulation(cfg: &AudioConfig, c: &mut ioq::ioq_stream_config, id: &mut String, missing: &mut bool) -> (ioq::ioq_test_stream, String) {
	let sim = &cfg.simulate;
	let mut t = ioq::ioq_test_stream::default();
	let mut name = String::new();
	if sim.bus.is_some() || !sim.devices.is_empty() {
		// the fake endpoint: the one chosen from the fake list (or its default), else "fake-endpoint"
		*id = "fake-endpoint".into();
		let mut bus = sim.bus.unwrap_or_default().ioquay();
		let list = simulated_devices(sim);
		if let (Some(d), m) = resolve(&cfg.device, &list) {
			*missing = m;
			id.clone_from(&d.id);
			name.clone_from(&d.name);
			bus = d.bus.ioquay();
			c.rate = d.rate;
		}
		t.fake = 1;
		t.bus = bus;
		t.wake_us = (sim.wake_ms * 1000.0).round() as i32;
		c.exclusive = (cfg.mode == AudioMode::Exclusive) as i32;
		ioq::set_text(&mut c.device, id);
	}
	if let Some(db) = sim.volume_db {
		t.volume_on = 1;
		t.volume = if db >= 0.0 { 1.0 } else { 10.0f32.powf(db / 20.0) };
	}
	(t, name)
}

/// the stream as it is
#[derive(Clone, Debug)]
pub struct AudioState {
	pub backend: String,
	pub device: String,
	pub message: String,
	/// what plays (the null sink: the state says so)
	pub mode: AudioMode,
	pub state: StreamState,
	pub rate: i32,
	/// the device buffer, frames (reported by the driver)
	pub buffer: i32,
	/// the frames the app writes per wake-up
	pub period: i32,
	/// the device's own latency, ms, as the driver reports it (-1: unknown)
	pub stream_ms: f32,
	/// exclusive: the Windows volume the app applies (linear), -1 none
	pub volume: f32,
	pub exclusive_available: bool,
	/// the endpoint's id ("" unknown)
	pub endpoint: String,
	/// the output chosen isn't there: the default plays
	pub missing: bool,
	pub bus: Bus,
	/// what the stream learned about its endpoint
	pub learned: Learned,
	/// since the start
	pub glitches: u32,
	/// streams opened again by themselves
	pub recoveries: u32,
}

impl Default for AudioState {
	fn default() -> Self {
		Self {
			backend: String::new(),
			device: String::new(),
			message: String::new(),
			mode: AudioMode::Shared,
			state: StreamState::Off,
			rate: 48000,
			buffer: 0,
			period: 0,
			stream_ms: -1.0,
			volume: -1.0,
			exclusive_available: false,
			endpoint: String::new(),
			missing: false,
			bus: Bus::UNKNOWN,
			learned: Learned::Nothing,
			glitches: 0,
			recoveries: 0,
		}
	}
}

// ioquay's number for what a stream learned (its frames, -1 shared only, 0 nothing)
fn learned_of(n: i32) -> Learned {
	match n {
		..0 => Learned::SharedOnly,
		0 => Learned::Nothing,
		n => Learned::Frames(n as u32),
	}
}
fn ioquay_learned(l: Learned) -> i32 {
	match l {
		Learned::Nothing => 0,
		Learned::Frames(n) => n.min(i32::MAX as u32) as i32,
		Learned::SharedOnly => -1,
	}
}

pub fn backend_name() -> &'static str {
	if cfg!(windows) {
		"WASAPI"
	} else if cfg!(target_os = "macos") {
		"CoreAudio"
	} else {
		"ALSA"
	}
}

/// ioquay, once for the process: the system backend for a device (null and fake streams run beside
/// it), else the null backend (a process with the null sink only, tests: no audio system touched)
pub fn ioq_ready(device: bool) -> bool {
	static M: Mutex<()> = Mutex::new(());
	let _g = M.lock().unwrap_or_else(|e| e.into_inner());
	// SAFETY: ioquay's process-wide setup, serialised here
	unsafe {
		let b = ioq::ioq_backend();
		if b < 0 {
			return ioq::ioq_init(if device { ioq::IOQ_BACKEND_SYSTEM } else { ioq::IOQ_BACKEND_NULL }) == ioq::IOQ_OK;
		}
		!device || b == ioq::IOQ_BACKEND_SYSTEM
	}
}

/// the system's output devices, enumerated again (nothing opened)
/// the output a stream opens on: the one chosen when it is listed, else the system's default (and
/// whether the one chosen is missing). The stream is opened on that device's id, never on "" (which
/// ioquay would follow to a new default by itself, at the level playing): the core alone moves the
/// output to a new default, through its restart at the start level (Core::midi_refresh).
fn resolve<'a>(chosen: &str, list: &'a [OutputDevice]) -> (Option<&'a OutputDevice>, bool) {
	match list.iter().find(|d| !chosen.is_empty() && d.id == chosen) {
		Some(d) => (Some(d), false),
		None => (list.iter().find(|d| d.is_default), !chosen.is_empty()),
	}
}

/// the fake endpoint list, its default marked
#[cfg(feature = "testing")]
fn simulated_devices(sim: &Simulation) -> Vec<OutputDevice> {
	let mut v = sim.devices.clone();
	let marked = v.iter().any(|d| d.id == sim.default);
	for (k, d) in v.iter_mut().enumerate() {
		d.is_default = if marked { d.id == sim.default } else { k == 0 };
	}
	v
}

pub fn system_devices() -> Vec<ioq::ioq_device> {
	let mut v = Vec::new();
	// SAFETY: plain queries of ioquay's device list
	unsafe {
		ioq::ioq_enumerate();
		for i in 0..ioq::ioq_device_count(0) {
			let mut d = ioq::ioq_device::default();
			if ioq::ioq_device_get(0, i, &mut d) == ioq::IOQ_OK {
				v.push(d);
			}
		}
	}
	v
}

/// what the device thread works with: the callback and its buffers (on the heap: ioquay holds its
/// address)
struct Ctx {
	cb: Arc<dyn AudioCallback>,
	l: Vec<f32>,
	r: Vec<f32>,
	tl: Vec<f32>,
	tr: Vec<f32>,
}

/// the device thread: the engine renders into l and r, interleaved into the device's buffer (its
/// other channels silent)
unsafe extern "C" fn fill(user: *mut c_void, data: *mut f32, b: *const ioq::ioq_block) {
	// SAFETY: user is the stream's Ctx, alive until the stream is closed; data holds b's frames
	let (ctx, b) = unsafe { (&mut *(user as *mut Ctx), &*b) };
	let ch = b.channels.max(1) as usize;
	// SAFETY: frames x channels floats
	let out = unsafe { std::slice::from_raw_parts_mut(data, b.frames.max(0) as usize * ch) };
	let t = now_ns();
	let mut done = 0usize;
	let frames = b.frames.max(0) as usize;
	while done < frames {
		let n = (frames - done).min(MAX_FRAMES);
		ctx.cb.render(&mut ctx.l[..n], &mut ctx.r[..n], t, b.rate);
		let o = &mut out[done * ch..(done + n) * ch];
		if ch == 2 {
			for i in 0..n {
				o[2 * i] = ctx.l[i];
				o[2 * i + 1] = ctx.r[i];
			}
		} else {
			for i in 0..n {
				for c in 0..ch {
					o[i * ch + c] = if c == 0 {
						ctx.l[i]
					} else if c == 1 {
						ctx.r[i]
					} else {
						0.0
					};
				}
			}
		}
		done += n;
	}
}

/// the exact samples the device gets (after ioquay's volume stage)
unsafe extern "C" fn post(user: *mut c_void, data: *const f32, b: *const ioq::ioq_block) {
	// SAFETY: as fill()'s
	let (ctx, b) = unsafe { (&mut *(user as *mut Ctx), &*b) };
	let ch = b.channels.max(1) as usize;
	let frames = b.frames.max(0) as usize;
	// SAFETY: frames x channels floats
	let x = unsafe { std::slice::from_raw_parts(data, frames * ch) };
	let mut done = 0usize;
	while done < frames {
		let n = (frames - done).min(MAX_FRAMES);
		let x = &x[done * ch..];
		for i in 0..n {
			ctx.tl[i] = x[i * ch];
			ctx.tr[i] = if ch > 1 { x[i * ch + 1] } else { x[i * ch] };
		}
		ctx.cb.tap(&ctx.tl[..n], &ctx.tr[..n]);
		done += n;
	}
}

struct Opened {
	missing: bool,
	name: String,
}

/// One output on ioquay: a device's, or the null sink (a null device, or a fake endpoint for tests).
pub struct AudioOut {
	null: bool,
	rate: i32,
	pub config: AudioConfig,
	fake: bool,
	s: *mut ioq::ioq_stream,
	/// the stream's Ctx (a raw pointer, never a Box: the device thread's reference to it must stay
	/// valid while the AudioOut moves; null when no stream is open)
	ctx: *mut Ctx,
	failed: Option<AudioState>,
	opened: Opened,
	glitch_seq: u32,
	glitches_base: u32,
	recoveries_base: u32,
}

// SAFETY: the stream handle and the Ctx pointer are used from the UI thread only (the device thread
// reaches the Ctx through the stream alone); ioquay's calls on a stream are thread-safe
unsafe impl Send for AudioOut {}

impl Drop for AudioOut {
	fn drop(&mut self) {
		self.stop();
	}
}

impl AudioOut {
	/// the null sink (no device: the callback in real time)
	pub fn null(rate: i32) -> Self {
		Self::new(true, rate)
	}
	/// WASAPI, CoreAudio or ALSA
	pub fn device() -> Self {
		Self::new(false, 48000)
	}
	fn new(null: bool, rate: i32) -> Self {
		Self {
			null,
			rate,
			config: AudioConfig::default(),
			fake: false,
			s: std::ptr::null_mut(),
			ctx: std::ptr::null_mut(),
			failed: None,
			opened: Opened { missing: false, name: String::new() },
			glitch_seq: 0,
			glitches_base: 0,
			recoveries_base: 0,
		}
	}
	pub fn configure(&mut self, c: &AudioConfig) {
		self.config = c.clone();
	}

	/// opens the device, paused (its rate known before a callback: rate()); run() starts calling cb.
	/// false: info().message says why
	pub fn open(&mut self, cb: Arc<dyn AudioCallback>) -> bool {
		self.stop();
		if !ioq_ready(!self.null) {
			self.failed = Some(AudioState {
				backend: backend_name().into(),
				state: StreamState::Failed,
				message: "the audio system can't be started".into(),
				..Default::default()
			});
			return false;
		}
		self.failed = None;
		let cfg = &self.config;
		let mut c = ioq::ioq_stream_config { channels: 2, ..Default::default() };
		let mut id = String::new();
		let mut missing = false;
		#[cfg(feature = "testing")]
		let (test, name) = if self.null { simulation(cfg, &mut c, &mut id, &mut missing) } else { Default::default() };
		#[cfg(feature = "testing")]
		{
			self.fake = test.fake != 0;
		}
		#[cfg(not(feature = "testing"))]
		let name = String::new();
		if self.null {
			if c.rate <= 0 {
				c.rate = self.rate;
			}
			c.period = cfg.frames;
			if !self.fake {
				c.null_device = 1;
				if c.period <= 0 {
					c.period = 256;
				}
			}
		} else {
			// the output chosen when it is there, else the default (resolve: opened on its id, so
			// ioquay never follows a new default by itself); the endpoint the policy is about
			let list = self.devices();
			let (d, m) = resolve(&cfg.device, &list);
			missing = m;
			if let Some(d) = d {
				id.clone_from(&d.id);
				ioq::set_text(&mut c.device, &id);
			}
			let exclusive = cfg.mode == AudioMode::Exclusive;
			c.exclusive = exclusive as i32;
			c.period = if exclusive { cfg.frames } else { 128 }; // (shared: the smallest engine period of at least 128 frames)
			c.shared_queue = 1; // (one period ahead of the mixer)
			c.reopen_on_storm = 1;
			c.keep_running = 1;
			c.whole_buffers = 1;
		}
		// what an earlier stream learned on the endpoint, for that endpoint ("": none)
		ioq::set_text(&mut c.learned_device, &id);
		c.learned = ioquay_learned(cfg.learned.get(&id).copied().unwrap_or_default());
		c.paused = 1; // (run() starts it, once the engine is at the rate it opened at)
		#[cfg(feature = "testing")]
		if self.null && cfg.simulate.open_ms > 0.0 {
			std::thread::sleep(std::time::Duration::from_secs_f64(cfg.simulate.open_ms / 1000.0));
		}
		self.opened = Opened { missing, name };
		self.glitch_seq = 0;
		// (the device thread's from here on, through this pointer alone: freed once the stream is closed)
		self.ctx = Box::into_raw(Box::new(Ctx {
			cb,
			l: vec![0.0; MAX_FRAMES],
			r: vec![0.0; MAX_FRAMES],
			tl: vec![0.0; MAX_FRAMES],
			tr: vec![0.0; MAX_FRAMES],
		}));
		let callbacks = ioq::ioq_callbacks { fn_: Some(fill), post: Some(post), packet: None, user: self.ctx.cast() };
		// SAFETY: the config and callbacks are valid; ctx outlives the stream (closed in stop())
		#[cfg(feature = "testing")]
		let s = unsafe { ioq::ioq_test_stream_open(&c, &callbacks, &test) };
		// SAFETY: as above
		#[cfg(not(feature = "testing"))]
		let s = unsafe { ioq::ioq_stream_open(&c, &callbacks) };
		self.s = s;
		if self.s.is_null() {
			self.stop();
			return false;
		}
		// (the events from now on)
		let mut ev = [ioq::ioq_event::default(); 64];
		loop {
			// SAFETY: a buffer of 64 events
			let n = unsafe { ioq::ioq_events(self.glitch_seq, ev.as_mut_ptr(), 64) };
			if n <= 0 {
				break;
			}
			self.glitch_seq = ev[n as usize - 1].seq;
		}
		true
	}

	pub fn is_open(&self) -> bool {
		!self.s.is_null()
	}

	/// the rate the stream opened at (or opened again at, by itself)
	pub fn rate(&self) -> i32 {
		let r = if self.s.is_null() { 0 } else { self.status().rate };
		if r > 0 { r } else { self.rate }
	}

	/// the stream opened, started (a device that fails to start leaves it running without one:
	/// keep_running)
	pub fn run(&mut self) {
		if !self.s.is_null() {
			// SAFETY: our open stream
			unsafe { ioq::ioq_stream_start(self.s) };
		}
	}

	/// the stream opened, closed unplayed: info() says why
	pub fn refuse(&mut self, why: &str) {
		let i = self.info();
		self.stop();
		self.failed = Some(AudioState {
			backend: i.backend,
			device: i.device,
			state: StreamState::Failed,
			message: why.into(),
			..Default::default()
		});
	}

	pub fn stop(&mut self) {
		if !self.s.is_null() {
			let st = self.status();
			self.glitches_base += st.glitches;
			self.recoveries_base += st.recoveries;
			// SAFETY: our open stream; it calls back no more once closed
			unsafe { ioq::ioq_stream_close(self.s) };
			self.s = std::ptr::null_mut();
		}
		if !self.ctx.is_null() {
			// SAFETY: open()'s Box::into_raw; no stream calls back with it any more
			drop(unsafe { Box::from_raw(self.ctx) });
			self.ctx = std::ptr::null_mut();
		}
	}

	fn status(&self) -> ioq::ioq_stream_status {
		let mut st = ioq::ioq_stream_status::default();
		// SAFETY: our open stream
		unsafe { ioq::ioq_stream_status_get(self.s, &mut st) };
		st
	}

	pub fn info(&self) -> AudioState {
		if self.s.is_null() {
			return self.failed.clone().unwrap_or_default();
		}
		let st = self.status();
		let mut i = AudioState {
			backend: if self.null { "null".into() } else { backend_name().into() },
			missing: self.opened.missing,
			rate: if st.rate > 0 { st.rate } else { self.rate },
			period: st.period,
			buffer: if self.null { st.period } else { st.buffer },
			stream_ms: if self.null { -1.0 } else { (st.stream_latency_us as f64 / 1000.0) as f32 },
			glitches: self.glitches_base + st.glitches,
			recoveries: self.recoveries_base + st.recoveries,
			..Default::default()
		};
		if self.null && !self.fake {
			i.device = "no audio device".into();
			i.state = StreamState::Null;
		} else {
			i.device = if !self.opened.name.is_empty() { self.opened.name.clone() } else { ioq::text(&st.device_name) };
			// (a fake endpoint: the listed one the stream is on, as a device's own name is)
			#[cfg(feature = "testing")]
			if let Some(d) = self.config.simulate.devices.iter().find(|d| d.id == ioq::text(&st.device_id)) {
				i.device.clone_from(&d.name);
			}
			i.mode = if st.exclusive != 0 { AudioMode::Exclusive } else { AudioMode::Shared };
			i.state = if self.null {
				StreamState::Null
			} else if st.state == ioq::IOQ_STREAM_RUNNING {
				StreamState::Running
			} else {
				StreamState::Failed
			};
			i.endpoint = ioq::text(&st.device_id);
			i.bus = Bus::of(st.bus);
			i.learned = learned_of(st.learned);
			i.exclusive_available = cfg!(windows) || self.fake;
			i.message = message(&st);
		}
		#[cfg(feature = "testing")]
		let simulated_volume = self.null && self.config.simulate.volume_db.is_some();
		#[cfg(not(feature = "testing"))]
		let simulated_volume = false;
		if st.exclusive != 0 || simulated_volume {
			i.volume = st.volume;
		}
		i
	}

	/// every output endpoint (properties only: nothing opened, nothing played)
	pub fn devices(&self) -> Vec<OutputDevice> {
		if self.null {
			#[cfg(feature = "testing")]
			return simulated_devices(&self.config.simulate);
			#[cfg(not(feature = "testing"))]
			return Vec::new();
		}
		if !ioq_ready(true) {
			return Vec::new();
		}
		system_devices()
			.iter()
			.map(|d| OutputDevice {
				id: ioq::text(&d.id),
				name: ioq::text(&d.name),
				bus: Bus::of(d.bus),
				is_default: d.is_default != 0,
				#[cfg(feature = "testing")]
				rate: d.shared_rate,
			})
			.collect()
	}

	/// the system's default output changed since the last call (the core then restarts on it)
	pub fn take_default_changed(&self) -> bool {
		// SAFETY: a plain query
		let system = !self.null && unsafe { ioq::ioq_backend() } == ioq::IOQ_BACKEND_SYSTEM;
		// (fake endpoints: a move of the simulated default, ioq_test_default_output)
		#[cfg(feature = "testing")]
		let system = system || self.fake;
		// SAFETY: a plain query
		system && unsafe { ioq::ioq_default_changed() } != 0
	}
	/// an output came or went since the last call (the core restarts when the chosen one did)
	pub fn take_devices_changed(&self) -> bool {
		// SAFETY: plain queries
		!self.null && unsafe { ioq::ioq_backend() == ioq::IOQ_BACKEND_SYSTEM && ioq::ioq_devices_changed() != 0 }
	}

	/// the glitches since the last call: ioquay's events of this stream (the UI thread logs them)
	pub fn take_glitches(&mut self, max: usize) -> Vec<Glitch> {
		let mut out = Vec::new();
		if self.s.is_null() {
			return out;
		}
		// SAFETY: our open stream
		let me = unsafe { ioq::ioq_stream_number(self.s) };
		let mut ev = [ioq::ioq_event::default(); 64];
		while out.len() < max {
			// SAFETY: a buffer of 64 events
			let n = unsafe { ioq::ioq_events(self.glitch_seq, ev.as_mut_ptr(), 64) };
			if n <= 0 {
				break;
			}
			for e in &ev[..n as usize] {
				self.glitch_seq = e.seq;
				if e.stream != me || out.len() >= max {
					continue;
				}
				let mut g = Glitch { ns: e.t_us as u64 * 1000, ..Default::default() };
				match e.type_ {
					ioq::IOQ_EV_LATE => (g.kind, g.dt_us) = (1, e.a as i64),
					ioq::IOQ_EV_SLOW => (g.kind, g.render_us) = (2, e.a as i64),
					ioq::IOQ_EV_STALL => (g.kind, g.dt_us) = (3, e.a as i64),
					ioq::IOQ_EV_FAILED => g.kind = 4,
					_ => continue,
				}
				out.push(g);
			}
		}
		out
	}
}

fn message(st: &ioq::ioq_stream_status) -> String {
	if st.state == ioq::IOQ_STREAM_FAILED {
		return if st.error == ioq::IOQ_ERR_LOST {
			"the audio device went away".into()
		} else if st.error == ioq::IOQ_ERR_NOT_FOUND {
			"no audio output device".into()
		} else {
			format!("the audio device refused the stream ({})", st.os_result)
		};
	}
	if st.note == ioq::IOQ_NOTE_BT_SHARED {
		let upto = if st.tried > 0 { format!(" up to {} frames", st.tried) } else { String::new() };
		return format!("Bluetooth output: exclusive mode glitched{upto}, playing shared");
	}
	match st.excl_result {
		ioq::IOQ_EXCL_NO_VOLUME => "the Windows volume can't be read: playing shared".into(),
		ioq::IOQ_EXCL_BUSY => "exclusive mode refused (another app holds the device): playing shared".into(),
		ioq::IOQ_EXCL_NONE | ioq::IOQ_EXCL_POLICY | ioq::IOQ_EXCL_NA => String::new(),
		r => format!("exclusive mode refused ({r}): playing shared"),
	}
}

/// every output endpoint, read without opening one (nothing plays, no device is taken)
pub fn output_devices() -> Vec<crate::info::OutputDeviceInfo> {
	AudioOut::device().devices().into_iter().map(OutputDevice::info).collect()
}

/// what the default output offers, asked without opening a stream (ioquay's enumeration: nothing
/// plays, the device isn't taken): its bus and USB IDs, its native format, the shared and exclusive
/// rates, its smallest and default periods (JSON)
pub fn output_offer() -> String {
	if !ioq_ready(true) {
		return "{\"error\":\"no default output\"}".into();
	}
	for d in system_devices() {
		if d.is_default == 0 {
			continue;
		}
		let mut j = serde_json::json!({"name": ioq::text(&d.name), "id": ioq::text(&d.id), "bus": Bus::of(d.bus).name()});
		if d.usb_vid != 0 {
			j["usb_vid"] = d.usb_vid.into();
			j["usb_pid"] = d.usb_pid.into();
		}
		for (k, v) in [
			("shared_rate", d.shared_rate),
			("exclusive_rate", d.exclusive_rate),
			("native_bits", d.native_bits),
			("native_channels", d.native_channels),
			("period_min_frames", d.period_min),
			("period_default_frames", d.period_default),
		] {
			j[k] = v.into();
		}
		return j.to_string();
	}
	"{\"error\":\"no default output\"}".into()
}
