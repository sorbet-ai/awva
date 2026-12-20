// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An engine rendered offline, through the app's own path (the Player the live audio plays
//! through), and the MPE controller performance the checks and smoke runs play.
use std::fmt;

use crate::catalog::Preset;
use crate::component::Component;
use crate::instance::{InitError, PresetError};
use crate::player::{Engine, Player};
use crate::safety::DELAY;

/// a UMP packet at an absolute frame
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedUmp {
	pub frame: u64,
	pub w: [u32; 4],
}

/// Where an offline render takes its samples
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tap {
	/// after the safety chain: what the app sends to its output
	#[default]
	Output,
	/// the engine and the master effects: what the safety chain is given (the plugins' output)
	Engine,
}

/// How an engine is rendered offline. `Render::default()`: its default sound, polyphonic, one second
/// at 48 kHz, the master level at 0 dB, after the safety chain
#[derive(Clone, Copy, Debug)]
pub struct Render<'a> {
	/// the preset (None: the engine's default sound)
	pub preset: Option<&'a Preset>,
	/// the engine in mono mode
	pub mono: bool,
	/// the frames rendered
	pub frames: u64,
	pub rate: i32,
	/// the master level, at once (no fade)
	pub master_db: f32,
	pub tap: Tap,
}

impl Default for Render<'_> {
	fn default() -> Self {
		Render { preset: None, mono: false, frames: 48000, rate: 48000, master_db: 0.0, tap: Tap::Output }
	}
}

/// Why an offline render didn't play
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
	/// the engine refused the rate (or its voices)
	Init(InitError),
	/// the master effects don't run at the rate
	Effects(i32),
	/// the engine refused the preset file
	Preset(PresetError),
}

impl fmt::Display for RenderError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			RenderError::Init(e) => e.fmt(f),
			RenderError::Effects(rate) => write!(f, "the effects don't run at {rate} Hz"),
			RenderError::Preset(e) => write!(f, "the preset is refused: {e}"),
		}
	}
}

impl std::error::Error for RenderError {}

/// an engine played with these events (in time order) as `how` says, through the Player: its
/// left and right samples. The safety chain's look-ahead delay (DELAY frames) is removed: the
/// first sample is frame 0's.
pub fn render_offline(c: Component, events: &[TimedUmp], how: &Render) -> Result<(Vec<f32>, Vec<f32>), RenderError> {
	let mut e = Engine::new(c, how.rate).map_err(RenderError::Init)?;
	if let Some(p) = how.preset {
		p.apply(e.instance_mut()).map_err(RenderError::Preset)?;
	}
	if how.mono {
		e.instance_mut().set_mono(true);
	}
	let mut p = Player::default();
	if !p.prepare(how.rate) {
		return Err(RenderError::Effects(how.rate));
	}
	let _ = p.swap(Some(e));
	p.safety_mut().set_now_db(how.master_db); // (at once: no fade-in)
	// (the safety chain's output comes DELAY frames late)
	let delay = if how.tap == Tap::Output { DELAY } else { 0 };
	let total = how.frames + delay as u64;
	let (mut l, mut r) = (vec![0.0f32; total as usize], vec![0.0f32; total as usize]);
	const CHUNK: u64 = 256; // (any size gives the same samples: the engine's own block grid)
	let mut k = 0;
	let mut f = 0;
	while f < total {
		let n = CHUNK.min(total - f);
		while k < events.len() && events[k].frame < f + n {
			p.event(events[k].frame, &events[k].w);
			k += 1;
		}
		let (a, b) = (f as usize, (f + n) as usize);
		match how.tap {
			Tap::Output => {
				let _ = p.render(&mut l[a..b], &mut r[a..b]);
			}
			Tap::Engine => p.render_engine(&mut l[a..b], &mut r[a..b]),
		}
		f += CHUNK;
	}
	Ok((l.split_off(delay), r.split_off(delay)))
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

	#[test]
	fn the_performance_ends_at_any_rate() {
		// (a rate under 1 kHz made its step 0 frames: it never ended)
		let (tx, rx) = std::sync::mpsc::channel();
		std::thread::spawn(move || tx.send(mpe_controller_performance(500, 2.0).len()));
		let n = rx.recv_timeout(std::time::Duration::from_secs(10));
		assert!(n.is_ok_and(|n| n > 8), "the performance at 500 Hz: {n:?}");
	}
}
