// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! MIDI in (awva/ump.h): the one decoder from Universal MIDI Packets to the engines' per-note
//! controls and the instrument's messages. MIDI 2.0 channel voice messages (UMP type 4) and MIDI
//! 1.0 channel voice messages in UMP (type 2, MPE included), each in its own resolution; every
//! group is taken as one. The mapping (which message is which control, in which scale) is ump.h's,
//! where it is written out in full; this is its port, every expression in the same order and types.
//!
//! A note without a measured rate gets a strike: its Note On's velocity as its pressure_rate,
//! fading x0.6 every 2 ms while above 0.01, then 0; its Note Off's velocity as a negative rate.
//! Until pressure comes its pressure is the velocity, and while it is held its pressure stays at
//! 1/127 or more. A sensor's note (one that sent its rate) is taken as measured. With every note
//! slot held, a new note takes the oldest one.
#![allow(clippy::needless_range_loop, clippy::neg_cmp_op_on_partial_ord, clippy::manual_clamp)] // (the C++'s loops and comparisons, NaN behaviour included)
use super::step_pow;
use crate::dsp::NoteControls;

/// the strike's fade: x0.6 every 2 ms
pub const STRIKE_FADE: f64 = 0.6;
pub const STRIKE_SECONDS: f64 = 0.002;

/// a Universal MIDI Packet's length in words, from its first word's message type (UMP 1.1)
pub const fn words(w0: u32) -> usize {
	const N: [u8; 16] = [1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4];
	N[(w0 >> 28) as usize] as usize
}

// --- MIDI 2.0's scales ---

/// a 32-bit value as a float, unsigned 0 .. 1, times a range
#[inline]
pub fn unsigned32(v: u32, range: f64) -> f32 {
	(v as f64 / 4294967295.0 * range) as f32
}
/// bipolar -1 .. 1 (the centre 0x80000000 is 0 exactly, each side scaled to its own end), times a range
#[inline]
pub fn bipolar32(v: u32, range: f64) -> f32 {
	let c = 2147483648.0;
	let d = v as f64 - c;
	((if d < 0.0 { d / c } else { d / 2147483647.0 }) * range) as f32
}
#[inline]
pub fn velocity16(w1: u32) -> f32 {
	((w1 >> 16) as f64 / 65535.0) as f32
}
#[inline]
pub fn pitch725(v: u32) -> f32 {
	(v as f64 / 33554432.0) as f32
}
/// unsigned 4.28 (1.0 = 0x10000000)
#[inline]
pub fn fixed428(v: u32) -> f64 {
	v as f64 / 268435456.0
}

/// to the nearest (v >= 0)
#[inline]
pub fn round_u32(v: f64) -> u32 {
	(v + 0.5) as u32
}
/// the 32-bit value whose decoding is x (to the nearest; clamped to the scale's ends)
pub fn to_unsigned32(x: f32, range: f64) -> u32 {
	let v = x as f64 / range * 4294967295.0;
	if !(v > 0.0) {
		0
	} else if v >= 4294967294.5 {
		0xffff_ffff
	} else {
		round_u32(v)
	}
}
pub fn to_bipolar32(x: f32, range: f64) -> u32 {
	let y = x as f64 / range;
	if !(y > -1.0) {
		return 0;
	}
	if y >= 1.0 {
		return 0xffff_ffff;
	}
	if y <= 0.0 { 0x8000_0000 - round_u32(-y * 2147483648.0) } else { 0x8000_0000 + round_u32(y * 2147483647.0) }
}
pub fn to_velocity16(x: f32) -> u16 {
	if !(x > 0.0) {
		0
	} else if x >= 1.0 {
		0xffff
	} else {
		round_u32(x as f64 * 65535.0) as u16
	}
}
pub fn to_pitch725(note: f32) -> u32 {
	let v = note as f64 * 33554432.0;
	if !(v > 0.0) {
		0
	} else if v >= 4294967294.5 {
		0xffff_ffff
	} else {
		round_u32(v)
	}
}
pub fn to_fixed428(x: f64) -> u32 {
	if x <= 0.0 {
		0
	} else if x >= 15.999999 {
		0xffff_ffff
	} else {
		round_u32(x * 268435456.0)
	}
}

// --- MIDI 2.0's channel voice messages (type 4, two words) ---

pub const OP_REGISTERED_PNC: u8 = 0x0;
pub const OP_ASSIGNABLE_PNC: u8 = 0x1;
pub const OP_REGISTERED_CONTROLLER: u8 = 0x2;
pub const OP_ASSIGNABLE_CONTROLLER: u8 = 0x3;
pub const OP_PER_NOTE_PITCH_BEND: u8 = 0x6;
pub const OP_NOTE_OFF: u8 = 0x8;
pub const OP_NOTE_ON: u8 = 0x9;
pub const OP_POLY_PRESSURE: u8 = 0xa;
pub const OP_CONTROL_CHANGE: u8 = 0xb;
pub const OP_CHANNEL_PRESSURE: u8 = 0xd;
pub const OP_PITCH_BEND: u8 = 0xe;
/// the controllers read beyond the registered ones: a sensor's per-note rate and timbre, a
/// channel's sensor range and motion
pub const APNC_PRESSURE_RATE: u8 = 1;
pub const APNC_TIMBRE: u8 = 2;
pub const AC_SENSOR_RANGE: u8 = 1;
pub const AC_ACCEL: u8 = 0x10;
pub const AC_SPIN: u8 = 0x14; // .. 0x16
pub const RPNC_PITCH: u8 = 3;
pub const RPNC_BRIGHTNESS: u8 = 74;

/// a MIDI 2.0 channel voice message
pub const fn message(op: u8, channel: i32, b2: i32, b3: i32, data: u32) -> [u32; 2] {
	[0x4000_0000 | ((op as u32) << 20) | (((channel & 0xf) as u32) << 16) | (((b2 & 0x7f) as u32) << 8) | (b3 & 0xff) as u32, data]
}

// --- packets to send: a host's events (nsc_event.words: the packet, then zeros) ---
// The layout only; the values in MIDI 2.0's resolutions (the to_* functions above give them from
// the engines' scales: to_velocity16, to_unsigned32, to_bipolar32, to_pitch725). Group 0: a
// component takes every group as one.

/// a MIDI 2.0 channel voice message as an event's words
pub const fn event(op: u8, channel: u8, b2: u8, b3: u8, data: u32) -> [u32; 4] {
	let m = message(op, channel as i32, b2 as i32, b3 as i32, data);
	[m[0], m[1], 0, 0]
}
/// Note On, its 16-bit velocity (no attribute)
pub const fn note_on(channel: u8, key: u8, velocity: u16) -> [u32; 4] {
	event(OP_NOTE_ON, channel, key, 0, (velocity as u32) << 16)
}
/// Note Off, its 16-bit release velocity
pub const fn note_off(channel: u8, key: u8, velocity: u16) -> [u32; 4] {
	event(OP_NOTE_OFF, channel, key, 0, (velocity as u32) << 16)
}
/// a note's pressure (poly pressure, unsigned 32-bit: full scale the engine's full pressure)
pub const fn poly_pressure(channel: u8, key: u8, pressure: u32) -> [u32; 4] {
	event(OP_POLY_PRESSURE, channel, key, 0, pressure)
}
/// the channel's pressure (unsigned 32-bit)
pub const fn channel_pressure(channel: u8, pressure: u32) -> [u32; 4] {
	event(OP_CHANNEL_PRESSURE, channel, 0, 0, pressure)
}
/// the channel's pitch bend (bipolar 32-bit: 0x8000_0000 the centre)
pub const fn pitch_bend(channel: u8, bend: u32) -> [u32; 4] {
	event(OP_PITCH_BEND, channel, 0, 0, bend)
}
/// a note's pitch bend (bipolar 32-bit, relative to the note's tuning)
pub const fn per_note_pitch_bend(channel: u8, key: u8, bend: u32) -> [u32; 4] {
	event(OP_PER_NOTE_PITCH_BEND, channel, key, 0, bend)
}
/// a note's own pitch, absolute (Registered Per-Note Controller 3, Pitch 7.25: to_pitch725)
pub const fn note_pitch(channel: u8, key: u8, pitch: u32) -> [u32; 4] {
	event(OP_REGISTERED_PNC, channel, key, RPNC_PITCH, pitch)
}
/// a note's registered controller (e.g. RPNC_BRIGHTNESS, its timbre)
pub const fn registered_per_note(channel: u8, key: u8, index: u8, value: u32) -> [u32; 4] {
	event(OP_REGISTERED_PNC, channel, key, index, value)
}
/// a note's assignable controller (APNC_PRESSURE_RATE, APNC_TIMBRE: a sensor's)
pub const fn assignable_per_note(channel: u8, key: u8, index: u8, value: u32) -> [u32; 4] {
	event(OP_ASSIGNABLE_PNC, channel, key, index, value)
}
/// a Control Change (7-bit index, 32-bit value)
pub const fn control_change(channel: u8, index: u8, value: u32) -> [u32; 4] {
	event(OP_CONTROL_CHANGE, channel, index, 0, value)
}
/// a MIDI 1.0 channel voice message in UMP (type 2): its status byte (channel included) and data
pub const fn midi1(status: u8, data1: u8, data2: u8) -> [u32; 4] {
	[0x2000_0000 | (status as u32) << 16 | ((data1 & 0x7f) as u32) << 8 | (data2 & 0x7f) as u32, 0, 0, 0]
}

/// What the decoder calls (ump.h's host): at flush() for every changed note, in the order they
/// first changed, and at once for the instrument's messages. A note's id is its slot.
pub trait DecoderHost {
	/// a Note On: give it a voice
	fn note_started(&mut self, id: usize, c: &NoteControls);
	/// its controls changed (to its voice)
	fn note_changed(&mut self, id: usize, c: &NoteControls);
	/// its sound ends now (taken by a newer note)
	fn note_silenced(&mut self, id: usize);
	/// it ends silently (all_off)
	fn note_dropped(&mut self, id: usize);
	/// the host's own notes went out on this channel lately: their echo is not played
	fn echoed(&self, channel: usize) -> bool;
	/// the notes' pitch bend range, semitones
	fn bend_range(&self) -> f32;
	/// a bend range on this channel is the zone master's own
	fn zone_master(&self, channel: usize) -> bool;
	fn set_bend_range(&mut self, semitones: f32);
	/// an MCM came
	fn zone_configured(&mut self, channel: usize, members: i32);
	/// CC64, 0 .. 1
	fn set_sustain(&mut self, p: f32);
	/// the host sends its own bends there: a bend from it is an echo
	fn bends_out_on(&self, channel: usize) -> bool;
	/// the instrument's bend changes by delta (before the notes)
	fn bend_moved(&mut self, delta: f32);
	fn set_accel(&mut self, g: f32);
	fn set_spin(&mut self, axis: usize, s: f32);
}

const STARTED: u8 = 1;
const CHANGED: u8 = 2;
const SILENCED: u8 = 4;
const DROPPED: u8 = 8;

#[derive(Clone, Copy)]
struct Slot {
	channel: i8, // -1: free
	key: u8,
	on: bool,
	strike: bool,   // its rate is the strike's (it fades), not a sensor's
	sensor: bool,   // a sensor's note: its rate measured, its controls as they come
	pressure: bool, // pressure received: it follows that, not the velocity
	absolute: bool, // its pitch came as Pitch 7.25
	own_timbre: bool,
	queued: bool,
	pending: u8,
	age: u32,
	abs_pitch: f32,
	note_bend: f32,
	pitch: f32,
	pres: f32,
	rate: f32,
	timbre: f32,
	velocity: f32,
	release: f32,
}

const SLOT_FREE: Slot = Slot {
	channel: -1,
	key: 0,
	on: false,
	strike: false,
	sensor: false,
	pressure: false,
	absolute: false,
	own_timbre: false,
	queued: false,
	pending: 0,
	age: 0,
	abs_pitch: 0.0,
	note_bend: 0.0,
	pitch: 69.0,
	pres: 0.0,
	rate: 0.0,
	timbre: 0.0,
	velocity: 0.0,
	release: 0.0,
};

#[inline]
fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
	if x > hi {
		hi
	} else if x < lo {
		lo
	} else {
		x
	}
}
/// a held note's pressure stays above 0 (pressure 0 is a release for the engines)
#[inline]
fn held_pres(p: f32) -> f32 {
	if p > 1.0 / 127.0 { p } else { 1.0 / 127.0 }
}

/// The decoder, NOTES note slots (NOTES <= 255). It lives in its host's memory: init() writes it.
pub struct Decoder<const NOTES: usize> {
	slot: [Slot; NOTES],
	queue: [u8; NOTES],
	queued: usize,
	fading: bool,
	fade: f32, // the strike's fade a step
	age: u32,
	members: i32,
	bend: f32,                  // the instrument's bend (semitones)
	chan_bend: [f32; 16],       // semitones, member channels
	note_bend_range: [f32; 16], // Registered Controller 0/7, independent of the MPE range
	chan_timbre: [f32; 16],
	chan_pres: [f32; 16],
	chan_pres_set: [bool; 16],
	range: [f64; 16],
	rpn_lsb: [u8; 16],
	rpn_msb: [u8; 16],
}

impl<const NOTES: usize> Decoder<NOTES> {
	const _CHECK: () = assert!(NOTES >= 1 && NOTES <= 255, "note ids are u8");

	/// as constructed (in place)
	pub fn init(&mut self) {
		let () = Self::_CHECK;
		for s in self.slot.iter_mut() {
			*s = SLOT_FREE;
		}
		self.queue = [0; NOTES];
		self.queued = 0;
		self.fading = false;
		self.fade = STRIKE_FADE as f32;
		self.age = 0;
		self.members = 15;
		self.bend = 0.0;
		self.chan_bend = [0.0; 16];
		self.note_bend_range = [48.0; 16];
		self.chan_timbre = [0.0; 16];
		self.chan_pres = [0.0; 16];
		self.chan_pres_set = [false; 16];
		self.range = [1.0; 16];
		self.rpn_lsb = [0x7f; 16];
		self.rpn_msb = [0x7f; 16];
	}

	/// one UMP packet (type 4: two words, type 2: one); the host flushes after it
	pub fn packet<H: DecoderHost>(&mut self, h: &mut H, w: &[u32; 2]) {
		let t = w[0] >> 28;
		if t == 2 {
			self.midi1(h, ((w[0] >> 16) & 0x0f) as u8, ((w[0] >> 16) & 0xf0) as u8, ((w[0] >> 8) & 0x7f) as u8, (w[0] & 0x7f) as u8);
		} else if t == 4 {
			self.midi2(h, w[0], w[1]);
		}
	}

	/// the host hears of every note changed since the last flush, in the order they first changed
	pub fn flush<H: DecoderHost>(&mut self, h: &mut H) {
		for k in 0..self.queued {
			let id = self.queue[k] as usize;
			let p = self.slot[id].pending;
			self.slot[id].pending = 0;
			self.slot[id].queued = false;
			if p & SILENCED != 0 {
				h.note_silenced(id);
			}
			if p & DROPPED != 0 {
				h.note_dropped(id);
				continue;
			}
			if p & (STARTED | CHANGED) != 0 {
				let c = self.controls(id);
				if p & STARTED != 0 {
					h.note_started(id, &c);
				}
				h.note_changed(id, &c);
			}
		}
		self.queued = 0;
	}

	/// the strikes fade one step (then flush)
	pub fn tick<H: DecoderHost>(&mut self, h: &mut H) {
		let mut fading = false;
		for id in 0..NOTES {
			let fade = self.fade;
			let n = &mut self.slot[id];
			if n.on && n.strike && n.rate > 0.0 {
				n.rate = if n.rate > 0.01 { n.rate * fade } else { 0.0 };
				fading |= n.rate > 0.0;
				self.mark(id, CHANGED);
			}
		}
		self.fading = fading;
		self.flush(h);
	}
	/// a strike is fading: tick() is due every step
	pub fn fading(&self) -> bool {
		self.fading
	}
	/// the step tick() is called at, in seconds (2 ms unless the host says another): the fade a step
	pub fn set_step(&mut self, seconds: f64) {
		self.fade = step_pow::pow_of(STRIKE_FADE, step_pow::LN_0_6, seconds / STRIKE_SECONDS) as f32;
	}

	/// every note off at once, silently (the panic key)
	pub fn all_off<H: DecoderHost>(&mut self, h: &mut H) {
		for s in 0..NOTES {
			if self.slot[s].channel >= 0 {
				self.slot[s].on = false;
				self.mark(s, DROPPED);
				self.slot[s].channel = -1;
			}
		}
		self.chan_pres_set = [false; 16];
		self.flush(h);
	}

	/// the instrument's bend (semitones), which every note follows
	pub fn set_bend<H: DecoderHost>(&mut self, _h: &mut H, semitones: f32) {
		self.bend = semitones;
		self.update(-1);
	}
	pub fn bend(&self) -> f32 {
		self.bend
	}

	/// the MPE zone: member channels 2 .. 1 + n (0: none)
	pub fn set_members(&mut self, n: i32) {
		self.members = n;
	}
	pub fn members(&self) -> i32 {
		self.members
	}
	pub fn member(&self, channel: i32) -> bool {
		channel >= 1 && channel <= self.members
	}

	/// note id's note: its channel (-1: no note) and key
	pub fn channel(&self, id: usize) -> i32 {
		self.slot[id].channel as i32
	}
	pub fn key(&self, id: usize) -> i32 {
		self.slot[id].key as i32
	}
	/// a channel's sensor range (Assignable Controller 1)
	pub fn sensor_range(&self, channel: usize) -> f64 {
		self.range[channel]
	}

	fn mark(&mut self, id: usize, what: u8) {
		let n = &mut self.slot[id];
		n.pending |= what;
		if !n.queued {
			n.queued = true;
			self.queue[self.queued] = id as u8;
			self.queued += 1;
		}
	}
	/// Rebuild a changed allocator from the keys still down, oldest first. A freed
	/// slot can be reused by a newer note, so slot order is not press order.
	pub(super) fn replay_held<H: DecoderHost>(&self, h: &mut H) {
		let mut held = [0u8; NOTES];
		let mut count = 0;
		for (i, slot) in self.slot.iter().enumerate() {
			if slot.on {
				held[count] = i as u8;
				count += 1;
			}
		}
		held[..count].sort_unstable_by_key(|&i| core::cmp::Reverse(self.age.wrapping_sub(self.slot[i as usize].age)));
		for &i in &held[..count] {
			let id = i as usize;
			let c = self.controls(id);
			h.note_started(id, &c);
			h.note_changed(id, &c);
		}
	}

	fn controls(&self, id: usize) -> NoteControls {
		let n = &self.slot[id];
		NoteControls {
			pitch: n.pitch,
			pressure: n.pres,
			pressure_rate: n.rate,
			timbre: n.timbre,
			velocity: n.velocity,
			release: n.release,
			gate: if n.on { 1 } else { 0 },
			starts: 0, // (a note's own controls: the voice it plays counts its starts)
		}
	}
	fn find(&self, channel: i32, key: i32) -> i32 {
		for s in 0..NOTES {
			if self.slot[s].channel as i32 == channel && self.slot[s].key as i32 == key {
				return s as i32;
			}
		}
		-1
	}
	/// A per-note bend offsets either the key with its channel bend or an absolute tuning.
	fn pitch_of(&self, s: usize) -> f32 {
		let m = &self.slot[s];
		let base = if m.absolute {
			m.abs_pitch + self.bend
		} else {
			m.key as f32 + self.bend + if self.member(m.channel as i32) { self.chan_bend[m.channel as usize] } else { 0.0 }
		};
		base + m.note_bend
	}
	fn set_pitch(&mut self, s: usize) {
		self.slot[s].pitch = self.pitch_of(s);
		self.mark(s, CHANGED);
	}

	// --- MIDI 1.0 (type 2) ---
	fn midi1<H: DecoderHost>(&mut self, h: &mut H, channel: u8, status: u8, d1: u8, d2: u8) {
		let ch = channel as usize;
		if status == 0x80 || (status == 0x90 && d2 == 0) {
			// (always: a note-off of a note that sounds is never an echo)
			self.note_off(channel as i32, d1 as i32, (if status == 0x80 { d2 as i32 } else { 0 }) as f32 * (1.0f32 / 127.0f32));
			return;
		}
		let note_data = status == 0x90
			|| status == 0xa0
			|| status == 0xd0
			|| (status == 0xe0 && self.member(channel as i32))
			|| (status == 0xb0 && (d1 == 1 || d1 == 74));
		if note_data {
			if h.echoed(ch) {
				return; // the host's own notes, echoed
			}
			match status {
				0x90 => self.note_on(channel as i32, d1 as i32, d2 as f32 * (1.0f32 / 127.0f32)),
				0xa0 => self.pressure(channel as i32, d1 as i32, d2 as f32 * (1.0f32 / 127.0f32)),
				0xd0 => self.pressure(channel as i32, -1, d1 as f32 * (1.0f32 / 127.0f32)),
				0xe0 => self.bend_member(h, ch, (((d2 as i32) << 7) + d1 as i32 - 0x2000) as f32 * (1.0f32 / 8192.0f32)),
				_ => {
					// CC1 (mod wheel, 0..1) or CC74 (64 = 0)
					let y = if d1 == 1 {
						d2 as f32 * (1.0f32 / 127.0f32)
					} else {
						clampf((d2 as i32 - 64) as f32 * (1.0f32 / 64.0f32), -1.0, 1.0)
					};
					self.timbre(ch, y);
				}
			}
			return;
		}
		if status == 0xb0 {
			if self.rpn_control(ch, d1, d2) {
				return;
			}
			if d1 == 6 {
				// data entry
				if self.rpn_is(ch, 0, 0) {
					// the notes' bend range: at least 1; the master channel's is not the notes'
					if d2 >= 1 && !h.zone_master(ch) {
						h.set_bend_range(d2 as f32);
					}
				} else if self.rpn_is(ch, 0, 6) {
					// the MPE Configuration Message: the lower zone with d2 member channels
					if channel == 0 && d2 <= 15 {
						self.set_members(d2 as i32);
					}
					h.zone_configured(ch, d2 as i32);
				}
			} else if d1 == 16 && channel == 0 {
				// AWVA motion on the lower-zone master. Zero is rest.
				h.set_accel(1.0 + 1.4 * (d2 as f32 * (1.0 / 127.0)));
			} else if d1 == 64 {
				h.set_sustain(d2 as f32 * (1.0f32 / 127.0f32));
			}
			return;
		}
		if status == 0xe0 {
			self.instrument_bend(h, ch, (((d2 as i32) << 7) + d1 as i32 - 0x2000) as f32 * (2.0f32 / 8192.0f32));
		}
	}

	// --- MIDI 2.0 (type 4) ---
	fn midi2<H: DecoderHost>(&mut self, h: &mut H, w0: u32, w1: u32) {
		let op = ((w0 >> 20) & 0xf) as u8;
		let channel = ((w0 >> 16) & 0x0f) as u8;
		let ch = channel as usize;
		let d1 = ((w0 >> 8) & 0x7f) as u8;
		let d2 = (w0 & 0xff) as u8;
		if op == OP_NOTE_OFF {
			self.note_off(channel as i32, d1 as i32, velocity16(w1));
			return;
		}
		let note_data = op == OP_NOTE_ON
			|| op == OP_PER_NOTE_PITCH_BEND
			|| op == OP_POLY_PRESSURE
			|| op == OP_CHANNEL_PRESSURE
			|| op == OP_REGISTERED_PNC
			|| op == OP_ASSIGNABLE_PNC
			|| (op == OP_PITCH_BEND && self.member(channel as i32))
			|| (op == OP_CONTROL_CHANGE && (d1 == 1 || d1 == 74));
		if note_data {
			if h.echoed(ch) {
				return;
			}
			match op {
				OP_NOTE_ON => self.note_on(channel as i32, d1 as i32, velocity16(w1)),
				OP_POLY_PRESSURE => self.pressure(channel as i32, d1 as i32, unsigned32(w1, self.range[ch])),
				OP_CHANNEL_PRESSURE => self.pressure(channel as i32, -1, unsigned32(w1, self.range[ch])),
				OP_PITCH_BEND => self.bend_member(h, ch, bipolar32(w1, 1.0)),
				OP_PER_NOTE_PITCH_BEND => {
					let s = self.find(channel as i32, d1 as i32);
					if s >= 0 {
						let s = s as usize;
						self.slot[s].note_bend = bipolar32(w1, self.note_bend_range[ch] as f64);
						self.set_pitch(s);
					}
				}
				OP_REGISTERED_PNC => {
					if d2 == RPNC_PITCH {
						// Pitch 7.25: the note's absolute pitch
						let s = self.find(channel as i32, d1 as i32);
						if s >= 0 {
							let s = s as usize;
							self.slot[s].abs_pitch = pitch725(w1);
							self.slot[s].absolute = true;
							self.set_pitch(s);
						}
					} else if d2 == RPNC_BRIGHTNESS {
						// the note's own timbre (bipolar, as CC74)
						self.note_timbre(channel as i32, d1 as i32, bipolar32(w1, 1.0));
					}
				}
				OP_ASSIGNABLE_PNC => {
					if d2 == APNC_PRESSURE_RATE {
						let s = self.find(channel as i32, d1 as i32);
						if s >= 0 {
							let s = s as usize;
							let r = self.range[ch];
							let m = &mut self.slot[s];
							m.sensor = true;
							m.strike = false;
							m.rate = bipolar32(w1, r);
							self.mark(s, CHANGED);
						}
					} else if d2 == APNC_TIMBRE {
						self.note_timbre(channel as i32, d1 as i32, bipolar32(w1, self.range[ch]));
					}
				}
				_ => {
					// CC1 (0 .. 1) or CC74 (bipolar)
					let y = if d1 == 1 { unsigned32(w1, 1.0) } else { bipolar32(w1, 1.0) };
					self.timbre(ch, y);
				}
			}
			return;
		}
		let i7 = (w0 & 0x7f) as u8;
		if op == OP_REGISTERED_CONTROLLER {
			// bank d1, index i7
			let top = (w1 >> 25) as i32;
			if d1 == 0 && i7 == 0 {
				// the bend range: semitones in the top 7 bits, cents in the next 7
				if top >= 1 && !h.zone_master(ch) {
					h.set_bend_range(top as f32 + ((w1 >> 18) & 0x7f) as f32 * 0.01f32);
				}
			} else if d1 == 0 && i7 == 6 {
				if channel == 0 && top <= 15 {
					self.set_members(top);
				}
				h.zone_configured(ch, top);
			} else if d1 == 0 && i7 == 7 {
				self.note_bend_range[ch] = pitch725(w1);
			}
		} else if op == OP_ASSIGNABLE_CONTROLLER && d1 == 0 {
			if i7 == AC_SENSOR_RANGE {
				let r = fixed428(w1);
				self.range[ch] = if r < 1.0 { 1.0 } else { r };
			} else if i7 == AC_ACCEL {
				h.set_accel(unsigned32(w1, 4.0));
			} else if (AC_SPIN..AC_SPIN + 3).contains(&i7) {
				h.set_spin((i7 - AC_SPIN) as usize, bipolar32(w1, 1.0));
			}
		} else if op == OP_CONTROL_CHANGE && d1 == 16 && channel == 0 {
			h.set_accel(1.0 + 1.4 * unsigned32(w1, 1.0));
		} else if op == OP_CONTROL_CHANGE && d1 == 64 {
			h.set_sustain(unsigned32(w1, 1.0));
		} else if op == OP_PITCH_BEND {
			self.instrument_bend(h, ch, bipolar32(w1, 1.0) * 2.0f32);
		}
	}

	/// the RPN selected on each channel by CC 101/100 (an NRPN select deselects it). True: a select.
	fn rpn_control(&mut self, channel: usize, cc: u8, value: u8) -> bool {
		match cc {
			0x64 => {
				self.rpn_lsb[channel] = value;
				true
			}
			0x65 => {
				self.rpn_msb[channel] = value;
				true
			}
			0x62 | 0x63 => {
				self.rpn_lsb[channel] = 0x7f;
				self.rpn_msb[channel] = 0x7f;
				true
			}
			_ => false,
		}
	}
	fn rpn_is(&self, channel: usize, msb: u8, lsb: u8) -> bool {
		self.rpn_lsb[channel] == lsb && self.rpn_msb[channel] == msb
	}

	/// a bend of the whole instrument (outside the zone), unless it is the echo of the host's own bends
	fn instrument_bend<H: DecoderHost>(&mut self, h: &mut H, channel: usize, semitones: f32) {
		if h.bends_out_on(channel) {
			return;
		}
		h.bend_moved(semitones - self.bend);
		self.bend = semitones;
		self.update(-1);
	}

	fn note_on(&mut self, channel: i32, key: i32, velo: f32) {
		let mut s = self.find(channel, key);
		let mut n = 0;
		while s < 0 && n < NOTES {
			if self.slot[n].channel < 0 {
				s = n as i32;
			}
			n += 1;
		}
		if s < 0 {
			// all in use: the oldest, whose sound ends
			let mut o = 0;
			for n in 1..NOTES {
				if self.slot[n].age < self.slot[o].age {
					o = n;
				}
			}
			s = o as i32;
			self.mark(o, SILENCED);
		}
		let s = s as usize;
		let ch = channel as usize;
		self.age = self.age.wrapping_add(1);
		{
			let m = &mut self.slot[s];
			m.channel = channel as i8;
			m.key = key as u8;
			m.age = self.age;
			m.absolute = false;
			m.note_bend = 0.0;
			m.own_timbre = false;
			m.sensor = false;
			m.pressure = self.chan_pres_set[ch]; // MPE: the pressure sent before the Note On
		}
		let pitch = self.pitch_of(s);
		let m = &mut self.slot[s];
		m.pitch = pitch;
		m.pres = held_pres(if m.pressure { self.chan_pres[ch] } else { velo });
		m.rate = velo;
		m.timbre = self.chan_timbre[ch];
		m.velocity = velo;
		m.on = true;
		m.strike = true;
		self.fading = true;
		self.mark(s, STARTED | CHANGED);
	}

	/// release: the Note Off's velocity
	fn note_off(&mut self, channel: i32, key: i32, release: f32) {
		let s = self.find(channel, key);
		if s < 0 {
			return;
		}
		let s = s as usize;
		let m = &mut self.slot[s];
		if !m.sensor {
			m.pres = 0.0;
			m.rate = -release;
		}
		m.release = release;
		m.on = false;
		self.mark(s, CHANGED);
		self.slot[s].channel = -1;
		let mut any = false;
		for x in self.slot.iter() {
			any |= x.channel as i32 == channel;
		}
		if !any {
			self.chan_pres_set[channel as usize] = false; // pressure is per note (MPE)
		}
	}

	/// pressure of the notes of a channel (key -1: channel pressure)
	fn pressure(&mut self, channel: i32, key: i32, p: f32) {
		if key < 0 {
			self.chan_pres[channel as usize] = p;
			self.chan_pres_set[channel as usize] = true;
		}
		for s in 0..NOTES {
			let m = &mut self.slot[s];
			if m.channel as i32 == channel && (key < 0 || m.key as i32 == key) {
				m.pressure = true;
				m.pres = if m.sensor { p } else { held_pres(p) };
				self.mark(s, CHANGED);
			}
		}
	}

	/// a member channel's bend, -1 .. 1 (x the bend range)
	fn bend_member<H: DecoderHost>(&mut self, h: &mut H, channel: usize, b: f32) {
		self.chan_bend[channel] = b * h.bend_range();
		self.update(channel as i32);
	}

	/// one note's own timbre (MIDI 2.0 per-note): from now on it, not the channel's CC74
	fn note_timbre(&mut self, channel: i32, key: i32, y: f32) {
		let s = self.find(channel, key);
		if s < 0 {
			return;
		}
		let s = s as usize;
		self.slot[s].own_timbre = true;
		self.slot[s].timbre = y;
		self.mark(s, CHANGED);
	}
	/// a channel's timbre (a note with its own keeps it)
	fn timbre(&mut self, channel: usize, y: f32) {
		self.chan_timbre[channel] = y;
		for s in 0..NOTES {
			if self.slot[s].channel as i32 == channel as i32 && !self.slot[s].own_timbre {
				self.slot[s].timbre = y;
				self.mark(s, CHANGED);
			}
		}
	}

	/// the pitches of the notes of a channel (-1: all) after a change of its bend
	fn update(&mut self, channel: i32) {
		for s in 0..NOTES {
			if self.slot[s].channel >= 0 && (channel < 0 || self.slot[s].channel as i32 == channel) {
				self.set_pitch(s);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	extern crate std;
	use super::*;
	use std::vec::Vec;

	#[derive(Default)]
	struct Rec {
		started: Vec<(usize, NoteControls)>,
		changed: Vec<(usize, NoteControls)>,
		range: f32,
		sustain: f32,
	}
	impl DecoderHost for Rec {
		fn note_started(&mut self, id: usize, c: &NoteControls) {
			self.started.push((id, *c));
		}
		fn note_changed(&mut self, id: usize, c: &NoteControls) {
			self.changed.push((id, *c));
		}
		fn note_silenced(&mut self, _: usize) {}
		fn note_dropped(&mut self, _: usize) {}
		fn echoed(&self, _: usize) -> bool {
			false
		}
		fn bend_range(&self) -> f32 {
			48.0
		}
		fn zone_master(&self, c: usize) -> bool {
			c == 0
		}
		fn set_bend_range(&mut self, s: f32) {
			self.range = s;
		}
		fn zone_configured(&mut self, _: usize, _: i32) {}
		fn set_sustain(&mut self, p: f32) {
			self.sustain = p;
		}
		fn bends_out_on(&self, _: usize) -> bool {
			false
		}
		fn bend_moved(&mut self, _: f32) {}
		fn set_accel(&mut self, _: f32) {}
		fn set_spin(&mut self, _: usize, _: f32) {}
	}

	fn decoder() -> std::boxed::Box<Decoder<16>> {
		// SAFETY: every field of a Decoder is valid as zeros; init() writes them
		let mut d: std::boxed::Box<Decoder<16>> = unsafe { std::boxed::Box::new_zeroed().assume_init() };
		d.init();
		d
	}

	#[test]
	fn the_packets_to_send_are_the_standard_layout() {
		assert_eq!(note_on(3, 60, 0xffff), [0x4093_3c00, 0xffff_0000, 0, 0]);
		assert_eq!(note_off(15, 127, 0x4000), [0x408f_7f00, 0x4000_0000, 0, 0]);
		assert_eq!(poly_pressure(0, 64, 0x8000_0000), [0x40a0_4000, 0x8000_0000, 0, 0]);
		assert_eq!(channel_pressure(1, 7), [0x40d1_0000, 7, 0, 0]);
		assert_eq!(pitch_bend(2, 0x8000_0000), [0x40e2_0000, 0x8000_0000, 0, 0]);
		assert_eq!(per_note_pitch_bend(2, 64, 0x8000_0000), [0x4062_4000, 0x8000_0000, 0, 0]);
		assert_eq!(note_pitch(0, 64, to_pitch725(64.5)), [0x4000_4003, 0x8100_0000, 0, 0]);
		assert_eq!(registered_per_note(0, 64, RPNC_BRIGHTNESS, 1), [0x4000_404a, 1, 0, 0]);
		assert_eq!(assignable_per_note(0, 64, APNC_TIMBRE, 1), [0x4010_4002, 1, 0, 0]);
		assert_eq!(control_change(0, 64, 0xffff_ffff), [0x40b0_4000, 0xffff_ffff, 0, 0]);
		assert_eq!(midi1(0x93, 60, 100), [0x2093_3c64, 0, 0, 0]);
	}

	#[test]
	fn midi1_note_on_pressure_and_off() {
		let mut d = decoder();
		let mut h = Rec::default();
		d.packet(&mut h, &[0x2093_3c64, 0]); // note on 60, velocity 100, channel 4
		d.flush(&mut h);
		let (id, c) = h.started[0];
		assert_eq!(id, 0);
		assert_eq!(c.pitch, 60.0);
		assert_eq!(c.velocity, 100.0 * (1.0f32 / 127.0));
		assert_eq!(c.pressure, c.velocity);
		assert_eq!(c.gate, 1);
		d.packet(&mut h, &[0x20d3_4000, 0]); // channel pressure 64
		d.flush(&mut h);
		assert_eq!(h.changed.last().unwrap().1.pressure, 64.0 * (1.0f32 / 127.0));
		d.packet(&mut h, &[0x2083_3c20, 0]); // note off, release 32
		d.flush(&mut h);
		let c = h.changed.last().unwrap().1;
		assert_eq!((c.gate, c.pressure, c.release, c.pressure_rate), (0, 0.0, 32.0 * (1.0f32 / 127.0), -32.0 * (1.0f32 / 127.0)));
		assert_eq!(d.channel(0), -1);
	}

	#[test]
	fn midi2_note_pitch_and_scales() {
		let mut d = decoder();
		let mut h = Rec::default();
		d.packet(&mut h, &message(OP_NOTE_ON, 0, 64, 0, 0xffff_0000));
		d.packet(&mut h, &message(OP_REGISTERED_PNC, 0, 64, RPNC_PITCH as i32, to_pitch725(64.5)));
		d.packet(&mut h, &message(OP_POLY_PRESSURE, 0, 64, 0, 0xffff_ffff));
		d.flush(&mut h);
		let c = h.changed.last().unwrap().1;
		assert_eq!((c.pitch, c.pressure, c.velocity), (64.5, 1.0, 1.0));
		assert_eq!(bipolar32(0x8000_0000, 1.0), 0.0);
		assert_eq!(bipolar32(0, 1.0), -1.0);
		assert_eq!(bipolar32(0xffff_ffff, 1.0), 1.0);
		assert_eq!(to_bipolar32(bipolar32(0x8000_0000, 1.0), 1.0), 0x8000_0000);
		assert_eq!(to_bipolar32(-1.0, 1.0), 0);
		// the bend range: 12 semitones and 50 cents
		d.packet(&mut h, &message(OP_REGISTERED_CONTROLLER, 3, 0, 0, (12 << 25) | (50 << 18)));
		assert_eq!(h.range, 12.0 + 50.0 * 0.01f32);
		assert_eq!(words(0x4000_0000), 2);
	}

	#[test]
	fn midi2_per_note_bend_follows_the_note_without_restarting_it() {
		let mut d = decoder();
		let mut h = Rec::default();
		for packet in [
			[0x4020_0007, to_pitch725(2.5)], // per-note sensitivity on channel 1
			[0x4090_3c00, 0xffff_0000],
			[0x4090_4000, 0xffff_0000],
			[0x4091_3c00, 0xffff_0000],
			[0x4060_3c00, 0xffff_ffff],        // full up
			[0x4061_3c00, 0x4000_0000],        // half down at the default ±48 on channel 2
			[0x4000_3c03, to_pitch725(60.25)], // tune while bent
			[0x40e0_0000, 0xc000_0000],        // instrument +1
		] {
			d.packet(&mut h, &packet);
			d.flush(&mut h);
		}
		assert_eq!(h.started.len(), 3);
		assert_eq!((d.controls(0).pitch, d.controls(1).pitch, d.controls(2).pitch), (63.75, 65.0, 37.0));
		d.packet(&mut h, &[0x4060_3c00, 0x8000_0000]); // centre, tuning still applies
		assert_eq!(d.controls(0).pitch, 61.25);
		d.packet(&mut h, &[0x4060_3c00, 0]);
		assert_eq!(d.controls(0).pitch, 58.75);
		d.packet(&mut h, &[0x4080_3c00, 0]);
		d.packet(&mut h, &[0x4090_3c00, 0xffff_0000]);
		assert_eq!(d.controls(0).pitch, 61.0); // a new note starts unbent
	}

	#[test]
	fn strike_fades() {
		let mut d = decoder();
		let mut h = Rec::default();
		d.set_step(0.002);
		d.packet(&mut h, &[0x2090_3c7f, 0]);
		d.flush(&mut h);
		assert!(d.fading());
		d.tick(&mut h);
		assert_eq!(h.changed.last().unwrap().1.pressure_rate, 1.0 * 0.6f32);
	}
}
