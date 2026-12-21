// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Mono (awva/mono.h): one voice, played by every held key at once. The host gives every key's
//! controls to note(), calls step() once a control step, and plays voice() on its one voice. How
//! loudness, pitch (by the engine's family: glide, finger, struck), timbre and the strike follow
//! the held keys is mono.h's, written out there; this is its port.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use crate::dsp::{MonoFamily, NOTE_AT_REST, NoteControls};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonoStyle {
	pub family: MonoFamily,
	/// the share of two keys' pressure at which one takes the fingering over
	pub threshold: f32,
	/// it takes over above threshold + this (and gives back below threshold - this)
	pub hysteresis: f32,
	/// a key pressed during another whose strike passes this is re-articulated
	pub strike: f32,
	/// how long a press may take to show its strike
	pub decide_s: f32,
	/// the pitch's move: this share of the roll's time
	pub roll: f32,
	/// its shortest
	pub fastest_s: f32,
	/// and longest
	pub slowest_s: f32,
	/// and never faster than this a semitone
	pub per_semitone_s: f32,
}

impl MonoStyle {
	pub const DEFAULT: MonoStyle = MonoStyle {
		family: MonoFamily::Finger,
		threshold: 0.5,
		hysteresis: 0.05,
		strike: 0.5,
		decide_s: 0.010,
		roll: 0.25,
		fastest_s: 0.015,
		slowest_s: 0.150,
		per_semitone_s: 0.0025,
	};
	/// a family's defaults: glide moves as fast as the fingers (no bore to slap)
	pub const fn of(f: MonoFamily) -> MonoStyle {
		let mut m = Self::DEFAULT;
		m.family = f;
		if matches!(f, MonoFamily::Glide) {
			m.fastest_s = 0.005;
			m.per_semitone_s = 0.0;
		}
		m
	}
}

impl Default for MonoStyle {
	fn default() -> Self {
		Self::DEFAULT
	}
}

#[derive(Clone, Copy)]
struct Key {
	id: i32,
	c: NoteControls,
	pprev: f32,    // its pressure at the last step (the share's speed)
	strike: f32,   // its strike since its press (the most within decide_s)
	age: f32,      // seconds since its press
	slurred: bool, // pressed while another was held, its press not over
	art: bool,     // re-articulated
}

const KEY_ZERO: Key = Key {
	id: 0,
	c: NoteControls { pitch: 0.0, pressure: 0.0, pressure_rate: 0.0, timbre: 0.0, velocity: 0.0, release: 0.0, gate: 0, starts: 0 },
	pprev: 0.0,
	strike: 0.0,
	age: 0.0,
	slurred: false,
	art: false,
};

/// the held keys added up (Mono::sum_keys)
struct Sums {
	/// the pressures' sum and the strongest
	big_p: f32,
	pmax: f32,
	/// timbre weighted by pressure
	y: f32,
	/// pressure squared, and pitch weighted by it
	w: f32,
	wn: f32,
	/// the strike: the pressure rates, a slurred key's press left out
	rate: f32,
	/// the re-articulated key (-1: none)
	art: i32,
}

/// where the pitch goes this step: to target over seconds, or (seconds < 0) following it
struct Move {
	target: f32,
	seconds: f32,
}

pub struct Mono<const MAX: usize> {
	st: MonoStyle,
	k: [Key; MAX],
	n: usize,
	v: NoteControls,
	sounding: bool,
	finger: i32,
	pitch: f32,
	target: f32,
	off: f32,
	mv_t: f32,
	mv_len: f32,
	strike_out: f32, // (struck: the new key's strike, for one step)
	ref_: f32,       // the level the voice had as the keys began to overlap
	started: bool,   // a new note starts on the voice (step() says so once)
}

impl<const MAX: usize> Mono<MAX> {
	const _CHECK: () = assert!(MAX >= 2, "a stack");

	/// no key held, playing in style s
	pub const fn new(s: MonoStyle) -> Self {
		let () = Self::_CHECK;
		Mono {
			st: s,
			k: [KEY_ZERO; MAX],
			n: 0,
			v: NOTE_AT_REST,
			sounding: false,
			finger: -1,
			pitch: 69.0,
			target: 69.0,
			off: 0.0,
			mv_t: 0.0,
			mv_len: 0.0,
			strike_out: 0.0,
			ref_: 0.0,
			started: false,
		}
	}
	/// as new(), in place
	pub fn init(&mut self, s: MonoStyle) {
		*self = Self::new(s);
	}
	pub fn set_style(&mut self, s: MonoStyle) {
		self.st = s;
	}
	pub fn style(&self) -> &MonoStyle {
		&self.st
	}

	/// key id's controls: held (its gate, pressure above 0) it is pressed or updated, else it leaves
	/// (the last key's release is the voice's). Past MAX held keys the oldest is forgotten.
	pub fn note(&mut self, id: i32, c: &NoteControls) {
		let mut at = self.find(id);
		let held = c.gate != 0 && c.pressure > 0.0;
		if !held {
			if at < 0 {
				return;
			}
			self.remove(at as usize);
			if self.n == 0 {
				// the voice's release, where it is
				self.v.pressure = 0.0;
				self.v.pressure_rate = if c.pressure_rate < 0.0 { c.pressure_rate } else { 0.0 };
				self.v.release = c.release;
				self.v.gate = 0;
				self.sounding = false;
				self.finger = -1;
				self.mv_len = 0.0;
			}
			return;
		}
		if at < 0 {
			// a press: during another key's, a slur unless its strike says otherwise
			if self.n == MAX {
				self.remove(0);
			}
			at = self.n as i32;
			self.n += 1;
			let k = &mut self.k[at as usize];
			k.id = id;
			k.pprev = 0.0;
			k.strike = if c.pressure_rate > 0.0 { c.pressure_rate } else { 0.0 };
			k.age = 0.0;
			k.slurred = at > 0;
			k.art = false;
		} else if self.k[at as usize].age <= self.st.decide_s && c.pressure_rate > self.k[at as usize].strike {
			self.k[at as usize].strike = c.pressure_rate;
		}
		let at = at as usize;
		self.k[at].c = *c;
		let k = self.k[at];
		if k.slurred && !k.art && k.age <= self.st.decide_s && k.strike > self.st.strike {
			self.k[at].art = true; // re-articulated: tongued (a new bow), the pitch goes to it at once
			self.finger = id;
			if self.st.family == MonoFamily::Struck {
				self.move_to(c.pitch, 0.0);
				self.strike_out = k.strike;
				self.started = true; // (struck: every new key strikes a new note)
			} else {
				let f = self.st.fastest_s;
				self.move_to(c.pitch, f);
			}
		}
	}

	/// A control step of `seconds`: the voice from every held key. True: a new note starts on the
	/// voice with this step (the host adds 1 to its voice's NoteControls::starts): the first key
	/// from silence, or in the struck family a key that takes the voice over. A slur, a glide or a
	/// finger's roll to another key is the same note moving.
	#[must_use]
	pub fn step(&mut self, seconds: f32) -> bool {
		if self.n == 0 {
			return false;
		}
		let newest = self.k[self.n - 1];
		if !self.sounding {
			// the first key: the voice starts on it
			self.sounding = true;
			self.started = true;
			self.finger = newest.id;
			self.pitch = newest.c.pitch;
			self.target = newest.c.pitch;
			self.mv_len = 0.0;
		}
		let m = self.sum_keys();
		let mv = if self.st.family == MonoFamily::Glide && m.art < 0 {
			self.glide_move(&m, &newest)
		} else {
			self.finger_move(&newest, seconds)
		};
		self.move_pitch(mv, seconds);
		self.play(&m, &newest);
		for i in 0..self.n {
			self.k[i].age += seconds;
			self.k[i].pprev = if self.k[i].c.pressure > 0.0 { self.k[i].c.pressure } else { 0.0 };
		}
		core::mem::take(&mut self.started)
	}

	/// forget every key (the mode switched, all notes off)
	pub fn clear(&mut self) {
		self.n = 0;
		self.sounding = false;
		self.started = false;
		self.finger = -1;
		self.mv_len = 0.0;
	}

	pub fn empty(&self) -> bool {
		self.n == 0
	}
	pub fn size(&self) -> usize {
		self.n
	}
	pub fn held(&self, id: i32) -> bool {
		self.find(id) >= 0
	}
	/// the newest held key (-1: none)
	pub fn top(&self) -> i32 {
		if self.n > 0 { self.k[self.n - 1].id } else { -1 }
	}
	/// what the one voice plays (after step(); after the last release, its release)
	pub fn voice(&self) -> &NoteControls {
		&self.v
	}

	/// the held keys added up: loudness, timbre, the pitch's weights, the strike
	fn sum_keys(&mut self) -> Sums {
		let mut m = Sums { big_p: 0.0, pmax: 0.0, y: 0.0, w: 0.0, wn: 0.0, rate: 0.0, art: -1 };
		let decide_s = self.st.decide_s;
		for i in 0..self.n {
			let k = &mut self.k[i];
			let p = if k.c.pressure > 0.0 { k.c.pressure } else { 0.0 };
			m.big_p += p;
			m.pmax = if p > m.pmax { p } else { m.pmax };
			m.y += p * k.c.timbre;
			m.w += p * p;
			m.wn += p * p * k.c.pitch;
			// a slurred key's own press is no strike; its press is over when its rate is back at 0
			if k.slurred && !k.art && k.age > decide_s && k.c.pressure_rate <= 0.0 {
				k.slurred = false;
			}
			m.rate += if k.slurred && !k.art && k.c.pressure_rate > 0.0 { 0.0 } else { k.c.pressure_rate };
			if k.art && i == 0 {
				// (the oldest held: nothing left to articulate over, nor to slur from; once more,
				// within decide_s, it was re-articulated again and again)
				k.art = false;
				k.slurred = false;
			}
			if k.art {
				m.art = k.id;
			}
		}
		m
	}
	/// glide: the held pitches weighted by pressure squared (a jump past half a semitone: a snap)
	fn glide_move(&self, m: &Sums, newest: &Key) -> Move {
		let target = if m.w > 0.0 { m.wn / m.w } else { newest.c.pitch };
		let snap = target - self.target > 0.5 || self.target - target > 0.5;
		Move { target, seconds: if snap { self.st.fastest_s } else { -1.0 } }
	}
	/// finger and struck (and a re-articulated glide): the fingering's key's pitch
	fn finger_move(&mut self, newest: &Key, seconds: f32) -> Move {
		let f = self.find(self.finger);
		let seconds = if f < 0 { self.finger_lost() } else { self.finger_taken(f as usize, seconds) };
		let g = self.find(self.finger);
		Move { target: if g >= 0 { self.k[g as usize].c.pitch } else { newest.c.pitch }, seconds }
	}
	/// the fingering's key let go first: the strongest held takes it
	fn finger_lost(&mut self) -> f32 {
		let mut best = self.n - 1;
		for i in 0..self.n {
			if self.k[i].c.pressure > self.k[best].c.pressure {
				best = i;
			}
		}
		self.finger = self.k[best].id;
		if self.st.family == MonoFamily::Struck {
			self.started = true;
			0.0
		} else {
			self.st.fastest_s
		}
	}
	/// another key takes the fingering (held by key f) over past threshold + hysteresis: the move's
	/// time (-1: none takes it)
	fn finger_taken(&mut self, f: usize, seconds: f32) -> f32 {
		let pf = if self.k[f].c.pressure > 0.0 { self.k[f].c.pressure } else { 0.0 };
		let pf0 = self.k[f].pprev;
		let mut best: Option<usize> = None;
		let mut bshare = 0.0f32;
		let mut bspeed = 0.0f32;
		for i in 0..self.n {
			if i == f || (self.k[f].art && i < f) {
				continue; // (a re-articulated note keeps it from the older keys)
			}
			let pj = if self.k[i].c.pressure > 0.0 { self.k[i].c.pressure } else { 0.0 };
			let share = if pj + pf > 0.0 { pj / (pj + pf) } else { 0.0 };
			if share > self.st.threshold + self.st.hysteresis && share > bshare {
				let pj0 = self.k[i].pprev;
				let share0 = if pj0 + pf0 > 0.0 { pj0 / (pj0 + pf0) } else { 0.0 };
				best = Some(i);
				bshare = share;
				bspeed = if seconds > 0.0 { (share - share0) / seconds } else { 0.0 };
			}
		}
		let Some(b) = best else { return -1.0 };
		self.finger = self.k[b].id;
		if self.st.family == MonoFamily::Struck {
			self.strike_out = if self.k[b].strike > 0.2 { self.k[b].strike } else { 0.2 };
			self.started = true;
			return 0.0;
		}
		// `roll` of the time the whole roll takes at this speed
		let t = if bspeed > 0.0 { self.st.roll / bspeed } else { self.st.slowest_s };
		if t < self.st.fastest_s {
			self.st.fastest_s
		} else if t > self.st.slowest_s {
			self.st.slowest_s
		} else {
			t
		}
	}
	/// the pitch this step: a move begun (or a bend followed), then eased in and out along it
	fn move_pitch(&mut self, m: Move, seconds: f32) {
		if m.seconds >= 0.0 {
			self.move_to(m.target, m.seconds);
		} else {
			self.target = m.target; // (a bend: followed)
		}
		if self.mv_len > 0.0 && self.mv_t < self.mv_len {
			self.mv_t += seconds;
		}
		if self.mv_len > 0.0 && self.mv_t < self.mv_len {
			let u = self.mv_t / self.mv_len;
			self.pitch = self.target + self.off * (1.0 - u * u * (3.0 - 2.0 * u)); // (eased in and out)
		} else {
			self.mv_len = 0.0;
			self.pitch = self.target;
		}
	}
	/// the voice: the pitch, the loudness capped while keys overlap, the strike, the timbre, the
	/// fingering key's velocities
	fn play(&mut self, m: &Sums, newest: &Key) {
		let mut rate = m.rate;
		if self.strike_out > 0.0 {
			rate = if rate > self.strike_out { rate } else { self.strike_out };
			self.strike_out = 0.0;
		}
		let g = self.find(self.finger);
		let who = if g >= 0 { self.k[g as usize].c } else { newest.c };
		self.v.pitch = self.pitch;
		if self.n == 1 {
			self.ref_ = m.pmax; // (one key: the voice's level is its own)
		}
		let cap = if m.pmax > self.ref_ { m.pmax } else { self.ref_ };
		self.v.pressure = if m.big_p < cap { m.big_p } else { cap };
		self.ref_ = if self.v.pressure < self.ref_ { self.v.pressure } else { self.ref_ }; // (lifting lowers the cap with it)
		self.v.pressure_rate = if rate < -1.0 {
			-1.0
		} else if rate > 1.0 {
			1.0
		} else {
			rate
		};
		let ty = if m.big_p > 0.0 { m.y / m.big_p } else { newest.c.timbre };
		self.v.timbre = if ty < -1.0 {
			-1.0
		} else if ty > 1.0 {
			1.0
		} else {
			ty
		};
		self.v.velocity = who.velocity;
		self.v.release = who.release;
		self.v.gate = 1;
	}
	/// the pitch moves from where it is to target over seconds (0: at once), following target's bends
	fn move_to(&mut self, target: f32, mut seconds: f32) {
		if seconds > 0.0 {
			let d = if self.pitch > target { self.pitch - target } else { target - self.pitch };
			if seconds < self.st.per_semitone_s * d {
				seconds = self.st.per_semitone_s * d;
			}
		}
		self.mv_len = seconds;
		self.mv_t = 0.0;
		self.off = if seconds > 0.0 { self.pitch - target } else { 0.0 };
		self.target = target;
		if seconds <= 0.0 {
			self.pitch = target;
		}
	}
	fn find(&self, id: i32) -> i32 {
		for i in 0..self.n {
			if self.k[i].id == id {
				return i as i32;
			}
		}
		-1
	}
	fn remove(&mut self, at: usize) {
		let mut i = at;
		while i + 1 < self.n {
			self.k[i] = self.k[i + 1];
			i += 1;
		}
		self.n -= 1;
	}
}
