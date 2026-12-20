// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core without a running core: an offline render through the app's own path (the Player the
// live callback plays through), MIDI 1.0 bytes as UMP, and the MPE controller performance the
// checks and smoke runs play.
use crate::catalog::PresetEntry;
use awva_host::Component;

use crate::instance::Instance;
use crate::player::Player;
use crate::safety::DELAY;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedUmp {
	pub frame: u64,
	pub w: [u32; 4],
}

/// an engine's preset entry (factory or file; None its default sound) played with these events,
/// through the Player: the instance at the rate, the master level at master_db at once (no fade),
/// the safety chain. The output is delayed by the limiter's DELAY frames (removed here: out[0] is
/// frame 0's sample). safety false: the samples the Player gives the safety chain (the engine's, as
/// the plugin's). None: the engine doesn't run at the rate, or refused the preset.
pub fn render_offline(
	c: Component,
	preset: Option<&PresetEntry>,
	mono: bool,
	events: &[TimedUmp],
	frames: u64,
	rate: i32,
	master_db: f32,
	safety: bool,
) -> Option<(Vec<f32>, Vec<f32>)> {
	let mut inst = Instance::new(c, rate).ok()?;
	if let Some(p) = preset {
		if p.factory >= 0 {
			inst.set_preset(p.factory);
		} else if inst.load_preset(p.text.as_bytes()).is_err() {
			return None;
		}
	}
	if mono {
		inst.set_mono(true);
	}
	let mut p = Player::default();
	if !p.prepare(rate) {
		return None;
	}
	p.safety.set_now_db(master_db);
	p.inst = Some(inst);
	const CHUNK: u64 = 256; // (any size gives the same samples: the instance's own block grid)
	if !safety {
		// (the instance alone: what the Player gives the safety chain)
		let mut l = vec![0.0f32; frames as usize];
		let mut r = vec![0.0f32; frames as usize];
		let mut k = 0;
		let mut f = 0;
		while f < frames {
			let n = CHUNK.min(frames - f);
			while k < events.len() && events[k].frame < f + n {
				p.event(events[k].frame, &events[k].w);
				k += 1;
			}
			let (a, b) = (f as usize, (f + n) as usize);
			p.inst.as_mut().expect("set above").render(&mut l[a..b], &mut r[a..b], &mut p.fx, &p.fx_values);
			f += CHUNK;
		}
		return Some((l, r));
	}
	let total = frames + DELAY as u64;
	let mut a = vec![0.0f32; total as usize];
	let mut b = vec![0.0f32; total as usize];
	let mut k = 0;
	let mut f = 0;
	while f < total {
		let n = CHUNK.min(total - f);
		while k < events.len() && events[k].frame < f + n {
			p.event(events[k].frame, &events[k].w);
			k += 1;
		}
		let (x, y) = (f as usize, (f + n) as usize);
		let _ = p.render(&mut a[x..y], &mut b[x..y]);
		f += CHUNK;
	}
	Some((a.split_off(DELAY), b.split_off(DELAY)))
}

/// MIDI 1.0 bytes (whole messages) as MIDI 1.0 in UMP (type 2); system messages skipped
pub fn midi1_to_ump(bytes: &[u8]) -> Vec<u32> {
	let mut out = Vec::new();
	let n = bytes.len();
	let mut i = 0;
	while i < n {
		let s = bytes[i];
		if s < 0x80 {
			i += 1;
			continue;
		}
		if s >= 0xf0 {
			// (system: skipped, a SysEx to its end)
			i += 1;
			if s == 0xf0 {
				while i < n && bytes[i] != 0xf7 {
					i += 1;
				}
			}
			continue;
		}
		let hi = s & 0xf0;
		let len = if hi == 0xc0 || hi == 0xd0 { 2 } else { 3 };
		if i + len > n {
			break;
		}
		let d1 = (bytes[i + 1] & 0x7f) as u32;
		let d2 = if len == 3 { (bytes[i + 2] & 0x7f) as u32 } else { 0 };
		out.push(0x2000_0000 | (s as u32) << 16 | d1 << 8 | d2);
		i += len;
	}
	out
}

/// a UMP packet's length in words, by its message type
pub fn ump_words(w0: u32) -> usize {
	const N: [usize; 16] = [1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4];
	N[(w0 >> 28) as usize]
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

	#[test]
	fn midi1_bytes_to_ump() {
		let b = [0x91, 60, 100, 0xd1, 50, 0xf8, 0xe1, 0x00, 0x40, 0xf0, 1, 2, 3, 0xf7, 0xb1, 74, 64];
		assert_eq!(midi1_to_ump(&b), [0x2091_3c64, 0x20d1_3200, 0x20e1_0040, 0x20b1_4a40]);
	}
}
