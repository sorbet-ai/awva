// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The slur (docs/conformance.md): in mono a key pressed while another is held takes the voice
//! over as the keys' pressures say, without a click. The keys go through the host's mono player
//! (awva-component's mono.rs, the engine's family: nsc_desc.mono) as a key path's do. A click: a
//! 1 ms block whose largest sample-to-sample jump is over 3x every jump from 2 to 20 ms on both
//! sides of it and over 1 % of the render's peak (a buzzing waveform's edges recur within 20 ms, so
//! they don't count; an isolated pop does).
//!   slur  every preset, on the middle of its tuning range: a line of slurs up and down by 1, 2, 3,
//!         5, 7 and 12 semitones, soft (0.25) and firm (0.7), the next key pressed gently (over
//!         25 ms) louder or softer than the one held and the last let go 30 ms later, each note held
//!         0.35 s. From each slur's press to 50 ms after the last key lets go, no click (a struck
//!         engine's first 20 ms after the new key takes over are its attack).
//!   roll  every preset, by 2, 5 and 12 semitones up and down from the middle: the fingers rolling
//!         from one key to the next over 300 ms (slow) and 20 ms (fast), both keys held at one
//!         pressure for 400 ms, and the next key pressed hard (a strike: re-articulated) while the
//!         last is held. From the press to 400 ms after it, no click (a hard press's first 20 ms are
//!         its attack, as are a struck engine's 20 ms after the new key takes over).
use awva_component::abi::{NSC_BLOCK as BLOCK, NscVoice};
use awva_component::dsp::{INSTRUMENT_AT_REST, MonoFamily, NOTE_AT_REST};
use awva_component::midi::mono::{Mono, MonoStyle};

use crate::contract::play::{SR, Under, blocks, gate_of};
use crate::contract::{Report, Subject};

const NOTE_S: f64 = 0.35; // s, each note
const OVERLAP_S: f64 = 0.03; // s, both keys down
const AFTER_S: f64 = 0.05; // s, a slur's scope after the last key lets go
const MS: usize = SR as usize / 1000;
const RATIO: f32 = 3.0;
const FLOOR: f32 = 0.01;
const NEAR_MS: usize = 2;
const FAR_MS: usize = 20;

/// the clicks of x (ms from its start): 1 ms blocks whose largest jump is over RATIO x every
/// block's from NEAR_MS to FAR_MS on both sides, and over FLOOR of the peak
fn clicks(x: &[f32]) -> Vec<usize> {
	let nb = (x.len() / MS).saturating_sub(1);
	let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
	let bm: Vec<f32> = (0..nb).map(|b| (b * MS..(b + 1) * MS).fold(0.0f32, |m, i| m.max((x[i + 1] - x[i]).abs()))).collect();
	let mut out: Vec<usize> = Vec::new();
	for b in 0..nb {
		let mut reference = 2.5e-8f32;
		for d in NEAR_MS..=FAR_MS {
			if b >= d {
				reference = reference.max(bm[b - d]);
			}
			if b + d < nb {
				reference = reference.max(bm[b + d]);
			}
		}
		let m = bm[b];
		if m > RATIO * reference && m > FLOOR * peak.max(1e-9) && out.last().is_none_or(|&l| b - l > 2) {
			out.push(b);
		}
	}
	out
}

/// the engine's mono family (nsc_desc.mono; None: not one of nsc.h's)
fn family(s: &Subject) -> Option<MonoFamily> {
	[MonoFamily::Glide, MonoFamily::Finger, MonoFamily::Struck].into_iter().find(|&f| f as i32 == s.desc().mono)
}

/// the mono player's voice played on voice 0 of e, one block
fn mono_block(e: &mut Under, vc: &mut [NscVoice], mono: &mut Mono<16>, out: &mut Vec<f32>) {
	let started = mono.step(BLOCK as f32 / SR as f32);
	let starts = vc[0].starts.wrapping_add(started as u32); // (the voice counts its notes; mono says when one starts)
	vc[0] = NscVoice { starts, ..*mono.voice() };
	out.extend_from_slice(e.block(vc, &INSTRUMENT_AT_REST));
}

/// two keys pressed gently: each rises to its level over RISE_S and lets go over FALL_S, the
/// pressure rate as the key path gives it (a slur's press, under the player's strike)
struct Gentle {
	vc: [NscVoice; 2],
	target: [f32; 2],
	top: [f32; 2],
}

impl Gentle {
	const RISE_S: f32 = 0.025;
	const FALL_S: f32 = 0.015;
	fn press(&mut self, v: usize, note: f32, pres: f32) {
		self.vc[v].pitch = note;
		self.target[v] = pres;
		self.top[v] = pres;
	}
	fn step(&mut self) {
		let dt = BLOCK as f32 / SR as f32;
		for v in 0..2 {
			let (p, t) = (self.vc[v].pressure, self.target[v]);
			let (up, down) = (self.top[v] * dt / Self::RISE_S, self.top[v] * dt / Self::FALL_S);
			let np = if p < t { t.min(p + up) } else { t.max(p - down) };
			self.vc[v].pressure_rate = ((np - p) / dt * 0.0125).clamp(-1.0, 1.0);
			self.vc[v].pressure = np;
			gate_of(&mut self.vc[v]);
		}
	}
}

/// a line's clicks in its slurs' scopes: how many, how many slurs, where the first is
struct Line {
	clicks: usize,
	slurs: usize,
	first: Option<String>,
}

/// a line of slurs from note: the keys alternate (key 0, key 1, ...), each pressed gently to its
/// level while the last is held
fn line(s: &Subject, family: MonoFamily, p: i32, note: f32, level: f32, louder: f32) -> Line {
	const STEPS: [i32; 12] = [2, -2, 5, -5, 1, -1, 7, -7, 3, -3, 12, -12];
	let n_steps = STEPS.len();
	let mut e = s.fresh(p);
	let mut k = Gentle { vc: [NOTE_AT_REST; 2], target: [0.0; 2], top: [0.0; 2] };
	let mut mono = Mono::<16>::new(MonoStyle::of(family));
	let mut vc = vec![NOTE_AT_REST; e.voices() as usize];
	let (b_note, b_over) = (blocks(NOTE_S, SR) as usize, blocks(OVERLAP_S, SR) as usize);
	let n = b_note * (n_steps + 1) + blocks(0.5, SR) as usize;
	// each slur's press, the last key's lift, when the voice reached the note (None: never), its note
	let (mut press_b, mut lift_b, mut take_b, mut to) = (Vec::new(), Vec::new(), Vec::<Option<usize>>::new(), Vec::new());
	let mut pitch = note;
	let mut out = Vec::with_capacity(n * BLOCK);
	for b in 0..n {
		let (i, at) = (b / b_note, b % b_note);
		if at == 0 && i <= n_steps {
			if i > 0 {
				pitch += STEPS[i - 1] as f32;
			}
			// the next key a little louder or softer than the held one, so its rise crosses it or not
			k.press(i % 2, pitch, (if i > 0 && i % 2 == 1 { level * louder } else { level }).min(1.0));
			if i > 0 {
				press_b.push(b);
				to.push(pitch);
				take_b.push(None);
			}
		}
		if at == b_over && i > 0 && i <= n_steps {
			k.target[(i + 1) % 2] = 0.0;
			lift_b.push(b);
		}
		if i == n_steps + 1 && at == 0 {
			k.target = [0.0; 2];
		}
		k.step();
		for (key, c) in k.vc.iter().enumerate() {
			mono.note(key as i32, c); // (the gate with the pressure)
		}
		mono_block(&mut e, &mut vc, &mut mono, &mut out);
		if let (Some(t @ None), Some(&to)) = (take_b.last_mut(), to.last())
			&& vc[0].pitch == to
		{
			*t = Some(b);
		}
	}
	let ck = clicks(&out);
	let mut l = Line { clicks: 0, slurs: press_b.len(), first: None };
	for j in 0..press_b.len() {
		let mut a = press_b[j] * BLOCK / MS;
		if let Some(t) = take_b[j].filter(|_| family == MonoFamily::Struck) {
			a = a.max(t * BLOCK / MS + 20); // (a struck engine's takeover is its attack)
		}
		let z = (lift_b[j] * BLOCK + (AFTER_S * SR as f64) as usize) / MS;
		for &c in ck.iter().filter(|&&c| c >= a && c <= z) {
			l.clicks += 1;
			l.first
				.get_or_insert_with(|| format!("the slur by {} at {} ms, {} ms after its press", STEPS[j], press_b[j] * BLOCK / MS, c - a));
		}
	}
	l
}

pub fn slur(s: &Subject, r: &mut Report) {
	const CASES: [(&str, f32, f32); 4] = [("soft", 0.25, 1.4), ("soft", 0.25, 0.7), ("firm", 0.7, 1.3), ("firm", 0.7, 0.8)];
	let Some(family) = family(s) else {
		r.fail(format!("{}: mono family {} is none of nsc.h's", s.name(), s.desc().mono));
		return;
	};
	for p in s.presets() {
		let t = s.tuning(p);
		let note = (0.5 * (t.low + t.high)).round() - 6.0; // (the line goes up to +6 and down to -6 of it)
		let (mut clicks, mut slurs, mut first) = (0, 0, None);
		for (how, level, louder) in CASES {
			let l = line(s, family, p, note, level, louder);
			slurs += l.slurs;
			clicks += l.clicks;
			if first.is_none() {
				first = l.first.map(|w| format!("{how}, the next key {}: {w}", if louder > 1.0 { "louder" } else { "softer" }));
			}
		}
		let line = format!(
			"{} preset {}: {clicks} clicks in {slurs} slurs{}",
			s.name(),
			s.label(p),
			first.map_or(String::new(), |f| format!("; the first: {f}"))
		);
		r.note(&line);
		r.conform("slur", p, clicks == 0, || line.clone());
	}
}

/// two keys rolled, held or struck from note to note + by: the voice through the player; the
/// clicks from the second key's press to 400 ms after it
fn roll(s: &Subject, family: MonoFamily, p: i32, note: f32, by: f32, how: &str) -> usize {
	const L: f32 = 0.6;
	let mut e = s.fresh(p);
	let mut mono = Mono::<16>::new(MonoStyle::of(family));
	let mut vc = vec![NOTE_AT_REST; e.voices() as usize];
	let dt = BLOCK as f32 / SR as f32;
	let tb = 0.6; // the second key's press
	let n = blocks(tb + 1.2, SR);
	let (mut pa, mut pb) = (0.0f32, 0.0f32);
	let mut take_ms: Option<i32> = None; // (when the voice reached the second key's note)
	let mut out = Vec::with_capacity(n as usize * BLOCK);
	let ramp = |t: f64, t0: f64, t1: f64, a: f32, b: f32| {
		if t <= t0 {
			a
		} else if t >= t1 {
			b
		} else {
			a + (b - a) * ((t - t0) / (t1 - t0)) as f32
		}
	};
	for b in 0..n {
		let t = b as f64 * dt as f64;
		// the second key's press, and how the first lets go: (its press, the first's release)
		let (press, lift) = match how {
			"slow" => ((tb, tb + 0.3), (tb, tb + 0.3)),
			"fast" => ((tb, tb + 0.02), (tb, tb + 0.02)),
			"both" => ((tb, tb + 0.1), (tb + 0.5, tb + 0.6)),
			_ => ((tb, tb + 0.01), (tb + 0.1, tb + 0.12)), // hard: a strike while the first key is held
		};
		let mut nb = ramp(t, press.0, press.1, 0.0, L);
		let na = if t > lift.0 { ramp(t, lift.0, lift.1, L, 0.0) } else { ramp(t, 0.0, 0.08, 0.0, L) };
		if t > tb + 0.8 {
			nb = ramp(t, tb + 0.8, tb + 0.85, L, 0.0);
		}
		let (ra, rb) = ((na - pa) / dt * 0.0125, (nb - pb) / dt * 0.0125); // (the key path's rate)
		(pa, pb) = (na, nb);
		let key = |pitch: f32, pressure: f32, rate: f32| NscVoice {
			pitch,
			pressure,
			pressure_rate: rate.clamp(-1.0, 1.0),
			timbre: 0.0,
			velocity: 0.0,
			release: 0.0,
			gate: (pressure > 0.0) as u8,
			starts: 0, // (a key's controls: the mono player's voice counts the notes)
		};
		mono.note(0, &key(note, pa, ra));
		mono.note(1, &key(note + by, pb, rb));
		mono_block(&mut e, &mut vc, &mut mono, &mut out);
		if take_ms.is_none() && vc[0].pitch == note + by {
			take_ms = Some((t * 1000.0) as i32);
		}
	}
	let mut a = (tb * 1000.0) as i32 + if how == "hard" { 20 } else { 0 };
	if family == MonoFamily::Struck {
		a = a.max(take_ms.unwrap_or(-1) + 20); // (a struck engine's takeover is its attack)
	}
	let z = (tb * 1000.0) as i32 + 400;
	clicks(&out).into_iter().filter(|&c| c as i32 >= a && c as i32 <= z).count()
}

pub fn rolls(s: &Subject, r: &mut Report) {
	const HOWS: [&str; 4] = ["slow", "fast", "both", "hard"];
	const BYS: [f32; 6] = [2.0, -2.0, 5.0, -5.0, 12.0, -12.0];
	let Some(family) = family(s) else {
		r.fail(format!("{}: mono family {} is none of nsc.h's", s.name(), s.desc().mono));
		return;
	};
	for p in s.presets() {
		let t = s.tuning(p);
		let mid = (0.5 * (t.low + t.high)).round();
		let (mut clicks, mut cases, mut first) = (0, 0, None);
		for how in HOWS {
			for by in BYS {
				let c = roll(s, family, p, mid - 0.5 * by, by, how); // (the two notes about the middle)
				cases += 1;
				if c > 0 && first.is_none() {
					first = Some(format!("{how} by {}", by as i32));
				}
				clicks += c;
			}
		}
		let line = format!(
			"{} preset {}: {clicks} clicks in {cases} rolls{}",
			s.name(),
			s.label(p),
			first.map_or(String::new(), |f| format!("; the first: {f}"))
		);
		r.note(&line);
		r.conform("roll", p, clicks == 0, || line.clone());
	}
}
