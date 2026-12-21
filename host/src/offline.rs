// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An engine rendered offline, the one way every program renders one: block by block through
//! the Player (the app's sound: the same engine, effects and safety chain), from MIDI at frames
//! (the component's MIDI side) or from the voices' controls (process_voices: the embedded profile),
//! tapped at the engine, after the effects or at the output; and the MPE controller performance
//! the checks and smoke runs play.
use std::fmt;

use awva_component::abi::{NSC_BLOCK, NSC_MODE_KEEP_DENORMALS, NscGlobals, NscVoice};

use crate::catalog::Preset;
use crate::component::Component;
use crate::instance::{InitError, Instance, PresetError};
use crate::player::{Engine, MAX_VOICES, Player};
use crate::safety::DELAY;

/// a UMP packet at an absolute frame
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedUmp {
	pub frame: u64,
	pub w: [u32; 4],
}

/// Where an offline render takes its samples, along the way out
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tap {
	/// the engine's own samples, as the component gives them (both channels: a mono engine's on
	/// both): the goldens'
	Engine,
	/// after the master effects: what the safety chain is given (the plugins' output)
	Effects,
	/// after the safety chain: what the app sends to its output
	#[default]
	Output,
}

/// How an engine is rendered offline. `Render::default()`: its default sound, polyphonic with the
/// player's voices, MIDI taken every block, at 48 kHz, subnormals flushed (every host's mode on a
/// PC), the master level at 0 dB, after the safety chain
#[derive(Clone, Copy, Debug)]
pub struct Render<'a> {
	/// the preset (None: the engine's default sound)
	pub preset: Option<&'a Preset>,
	/// the engine in mono mode (its MIDI side's)
	pub mono: bool,
	/// the voices (the component's max_voices if fewer)
	pub voices: i32,
	/// the control rate MIDI is taken at, Hz (0: every block; an embedded host's scan, e.g. 500)
	pub control_hz: i32,
	pub rate: i32,
	/// subnormals kept (NSC_MODE_KEEP_DENORMALS: an embedded host's arithmetic, the goldens')
	pub keep_denormals: bool,
	/// the master level, at once (no fade)
	pub master_db: f32,
	pub tap: Tap,
}

impl Default for Render<'_> {
	fn default() -> Self {
		Render {
			preset: None,
			mono: false,
			voices: MAX_VOICES,
			control_hz: 0,
			rate: 48000,
			keep_denormals: false,
			master_db: 0.0,
			tap: Tap::Output,
		}
	}
}

/// Why an offline render didn't play
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
	/// the engine refused the rate, its voices or the control rate
	Init(InitError),
	/// the engine has no mono (NSC_MODE_MONO)
	NoMono,
	/// the engine has no floating-point mode (NSC_MODE_KEEP_DENORMALS)
	NoKeepDenormals,
	/// the master effects don't run at the rate
	Effects(i32),
	/// the engine refused the preset file
	Preset(PresetError),
}

impl fmt::Display for RenderError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			RenderError::Init(e) => e.fmt(f),
			RenderError::NoMono => f.write_str("the engine has no mono (NSC_MODE_MONO)"),
			RenderError::NoKeepDenormals => f.write_str("the engine has no floating-point mode (NSC_MODE_KEEP_DENORMALS)"),
			RenderError::Effects(rate) => write!(f, "the effects don't run at {rate} Hz"),
			RenderError::Preset(e) => write!(f, "the preset is refused: {e}"),
		}
	}
}

impl std::error::Error for RenderError {}

/// An engine being rendered offline: block by block, from its events (in time order, at frames
/// from the render's start) or from the voices' controls. At Tap::Output the safety chain's
/// look-ahead (DELAY frames) is dropped: the first sample out is frame 0's.
pub struct Offline<'e> {
	player: Player,
	tap: Tap,
	events: &'e [TimedUmp],
	next: usize,
	frame: u64,
	/// the frames still to drop (the safety chain's look-ahead)
	skip: usize,
}

impl<'e> Offline<'e> {
	/// the engine initialised and set up as `how` says, to play these events
	pub fn new(c: Component, how: &Render, events: &'e [TimedUmp]) -> Result<Offline<'e>, RenderError> {
		let voices = how.voices.min(c.desc().max_voices);
		let mut inst = Instance::new_at(c, how.rate, voices, how.control_hz).map_err(RenderError::Init)?;
		if how.keep_denormals && inst.mode(NSC_MODE_KEEP_DENORMALS, 1) != 1 {
			return Err(RenderError::NoKeepDenormals);
		}
		if how.mono && !inst.set_mono(true) {
			return Err(RenderError::NoMono);
		}
		if let Some(p) = how.preset {
			p.apply(&mut inst).map_err(RenderError::Preset)?;
		}
		let mut player = Player::default();
		player.set_rate(how.rate).map_err(|_| RenderError::Effects(how.rate))?; // (no engine yet: the effects')
		let _ = player.swap(Some(Engine::of(inst)));
		player.safety_mut().set_now_db(how.master_db); // (at once: no fade-in)
		let skip = if how.tap == Tap::Output { DELAY } else { 0 };
		Ok(Offline { player, tap: how.tap, events, next: 0, frame: 0, skip })
	}
	/// the engine's instance (its parameters, its preset, its voices)
	pub fn instance(&self) -> &Instance {
		self.player.engine().expect("an offline render's engine").instance()
	}
	pub fn instance_mut(&mut self) -> &mut Instance {
		self.player.engine_mut().expect("an offline render's engine").instance_mut()
	}
	/// the next block (NSC_BLOCK frames) from the events, appended to l and r
	pub fn block(&mut self, l: &mut Vec<f32>, r: &mut Vec<f32>) {
		self.play(None, l, r);
	}
	/// the next block from the voices' controls (the instance's voices of them), appended to l and r
	pub fn block_controls(&mut self, voices: &[NscVoice], g: &NscGlobals, l: &mut Vec<f32>, r: &mut Vec<f32>) {
		self.play(Some((voices, g)), l, r);
	}
	/// the first `frames` frames from the events: the left and right samples
	pub fn render(mut self, frames: u64) -> (Vec<f32>, Vec<f32>) {
		let n = frames as usize;
		let (mut l, mut r) = (Vec::with_capacity(n + NSC_BLOCK), Vec::with_capacity(n + NSC_BLOCK));
		while l.len() < n {
			self.block(&mut l, &mut r);
		}
		l.truncate(n);
		r.truncate(n);
		(l, r)
	}
	fn play(&mut self, controls: Option<(&[NscVoice], &NscGlobals)>, l: &mut Vec<f32>, r: &mut Vec<f32>) {
		let end = self.frame + NSC_BLOCK as u64;
		while let Some(e) = self.events.get(self.next).filter(|e| e.frame < end) {
			self.player.event(e.frame, &e.w);
			self.next += 1;
		}
		let (mut a, mut b) = ([0.0f32; NSC_BLOCK], [0.0f32; NSC_BLOCK]);
		self.player.block(controls, self.tap, &mut a, &mut b);
		self.frame = end;
		let k = self.skip.min(NSC_BLOCK);
		self.skip -= k;
		l.extend_from_slice(&a[k..]);
		r.extend_from_slice(&b[k..]);
	}
}

/// std::clamp for ints
fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
	if v < lo {
		lo
	} else if hi < v {
		hi
	} else {
		v
	}
}
/// std::min / std::max for doubles (as C++ writes them)
fn mind(a: f64, b: f64) -> f64 {
	if b < a { b } else { a }
}
fn maxd(a: f64, b: f64) -> f64 {
	if a < b { b } else { a }
}

/// The MPE stream a typical expressive MPE controller sends over USB MIDI: an MPE Configuration
/// Message on channel 1 (RPN 6, the voices), the bend range on every member channel (RPN 0, 48
/// semitones), then per note on its own member channel from channel 2: the pitch bend first, the Note
/// On, then pitch bend (x as bend: glides and vibrato), channel pressure and CC74 (tilt y: 64 + 64 y)
/// as the finger moves, the Note Off. MIDI 1.0 in UMP (type 2), as WinMM gives it to the core. (Its
/// arithmetic as it was first written: its pi, its order.)
#[allow(clippy::approx_constant)]
pub fn mpe_controller_performance(rate: i32, seconds: f64) -> Vec<TimedUmp> {
	let mut v: Vec<TimedUmp> = Vec::new();
	let cc = |v: &mut Vec<TimedUmp>, f: u64, ch: i32, c: i32, val: i32| {
		v.push(TimedUmp { frame: f, w: [0x20b0_0000 | (ch as u32) << 16 | (c as u32) << 8 | val as u32, 0, 0, 0] });
	};
	let msg = |v: &mut Vec<TimedUmp>, f: u64, status: u32, ch: i32, d1: i32, d2: i32| {
		v.push(TimedUmp { frame: f, w: [0x2000_0000 | (status | ch as u32) << 16 | (d1 as u32) << 8 | d2 as u32, 0, 0, 0] });
	};
	let voices = 4;
	let range = 48.0f64;
	// midi_config(): the MCM on channel 1 (index 0), the bend range on each member channel
	cc(&mut v, 0, 0, 101, 0);
	cc(&mut v, 0, 0, 100, 6);
	cc(&mut v, 0, 0, 6, voices);
	cc(&mut v, 0, 0, 101, 127);
	cc(&mut v, 0, 0, 100, 127);
	for n in 0..voices {
		cc(&mut v, 0, 1 + n, 101, 0);
		cc(&mut v, 0, 1 + n, 100, 0);
		cc(&mut v, 0, 1 + n, 6, range as i32);
		cc(&mut v, 0, 1 + n, 101, 127);
		cc(&mut v, 0, 1 + n, 100, 127);
	}
	// a phrase: four notes, each on its own member channel (voice n: channel 2 + n), overlapping,
	// with a glide on the third and vibrato on the last; the controller's update rate is about 1 kHz
	let keys = [62, 66, 69, 74];
	let on_s = [0.10, 0.55, 1.00, 1.45];
	let len_s = [1.20, 1.10, 1.00, maxd(1.2, seconds - 1.75)];
	let bend14 = |semis: f64| clampi((semis * (8192.0 / range) + 8192.0 + 0.5) as i32, 0, 16383);
	let ratef = rate as f64;
	for n in 0..voices as usize {
		let ch = 1 + n as i32;
		let on = (on_s[n] * ratef) as u64;
		let off = ((on_s[n] + len_s[n]) * ratef) as u64;
		let mut b = bend14(0.0);
		msg(&mut v, on, 0xe0, ch, b & 0x7f, b >> 7); // (the bend before the Note On: the tuning)
		msg(&mut v, on, 0x90, ch, keys[n], 70 + 10 * n as i32);
		let (mut last_p, mut last_y, mut last_b) = (-1, -1, b);
		let step = ((rate / 1000) as u64).max(1); // (a rate under 1 kHz: a frame a step, never none)
		let mut f = on + step;
		while f < off {
			let t = (f - on) as f64 / ratef;
			let big_t = (off - on) as f64 / ratef;
			let env = mind(1.0, t / 0.08) * mind(1.0, (big_t - t) / 0.15);
			let p = clampi(((0.35 + 0.45 * env + 0.1 * (6.0 * t).sin()) * 127.0 * env + 0.5) as i32, 0, 127);
			let y = clampi((64.0 + 64.0 * 0.4 * (1.3 * t + n as f64).sin() + 0.5) as i32, 0, 127);
			let mut semis = 0.0;
			if n == 2 && t > 0.4 {
				semis = mind(2.0, (t - 0.4) * 4.0); // a glide up a tone
			}
			if n == 3 && t > 0.3 {
				semis = 0.25 * (2.0 * 3.14159265358979 * 5.5 * (t - 0.3)).sin(); // vibrato
			}
			b = bend14(semis);
			if b != last_b {
				msg(&mut v, f, 0xe0, ch, b & 0x7f, b >> 7);
				last_b = b;
			}
			if p != last_p {
				msg(&mut v, f, 0xd0, ch, p, 0);
				last_p = p;
			}
			if y != last_y {
				cc(&mut v, f, ch, 74, y);
				last_y = y;
			}
			f += step;
		}
		msg(&mut v, off, 0x80, ch, keys[n], 64);
	}
	v.sort_by_key(|e| e.frame); // (stable)
	v
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ump;
	use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};

	fn va() -> Component {
		Component::new(&awva_va::awva_va_full).expect("va")
	}

	/// a note on at frame 100, off at a quarter second
	const NOTE: [TimedUmp; 2] =
		[TimedUmp { frame: 100, w: ump::note_on(0, 60, 0xC000) }, TimedUmp { frame: 12000, w: ump::note_off(0, 60, 0) }];

	#[test]
	fn midi_at_frames_plays_at_its_frame_and_ends() {
		let how = Render { tap: Tap::Engine, keep_denormals: true, ..Render::default() };
		let mut o = Offline::new(va(), &how, &NOTE).expect("va");
		let (mut l, mut r) = (Vec::new(), Vec::new());
		for _ in 0..3000 {
			o.block(&mut l, &mut r);
		}
		assert_eq!(l.len(), 3000 * NSC_BLOCK);
		assert!(l[..100].iter().all(|&x| x == 0.0), "silent before its note");
		assert!(l[200..12000].iter().any(|&x| x != 0.0), "the note sounds");
		assert_eq!(l, r, "a mono engine on both channels");
		assert_eq!(o.instance().active_voices(), 0, "ended");
	}

	#[test]
	fn render_is_its_blocks_and_every_tap_plays() {
		for tap in [Tap::Engine, Tap::Effects, Tap::Output] {
			let how = Render { tap, ..Render::default() };
			let (l, r) = Offline::new(va(), &how, &NOTE).expect("va").render(10_000);
			let mut o = Offline::new(va(), &how, &NOTE).expect("va");
			let (mut bl, mut br) = (Vec::new(), Vec::new());
			while bl.len() < 10_000 {
				o.block(&mut bl, &mut br);
			}
			assert_eq!((l.len(), &l[..], &r[..]), (10_000, &bl[..10_000], &br[..10_000]), "{tap:?}");
			assert!(l.iter().any(|&x| x.abs() > 1e-3), "{tap:?}: it sounds");
		}
	}

	#[test]
	fn the_voices_controls_play_through_process_voices() {
		let how = Render { tap: Tap::Engine, voices: 4, ..Render::default() };
		let mut o = Offline::new(va(), &how, &[]).expect("va");
		let (mut l, mut r) = (Vec::new(), Vec::new());
		let mut vc = [NOTE_AT_REST; 4];
		o.block_controls(&vc, &INSTRUMENT_AT_REST, &mut l, &mut r);
		assert!(l.iter().all(|&x| x == 0.0), "at rest: silence");
		(vc[0].pitch, vc[0].pressure, vc[0].gate) = (60.0, 0.8, 1);
		for _ in 0..100 {
			o.block_controls(&vc, &INSTRUMENT_AT_REST, &mut l, &mut r);
		}
		assert!(l.iter().any(|&x| x.abs() > 1e-3), "a pressed voice sounds");
		assert_eq!(o.instance().voices(), 4);
	}

	#[test]
	fn the_performance_ends_at_any_rate() {
		// (a rate under 1 kHz made its step 0 frames: it never ended)
		let (tx, rx) = std::sync::mpsc::channel();
		std::thread::spawn(move || tx.send(mpe_controller_performance(500, 2.0).len()));
		let n = rx.recv_timeout(std::time::Duration::from_secs(10));
		assert!(n.is_ok_and(|n| n > 8), "the performance at 500 Hz: {n:?}");
	}
}
