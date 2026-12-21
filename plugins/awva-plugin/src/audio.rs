// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The audio thread (the plugin active): CLAP notes, their expressions, MIDI 1.0 and MIDI 2.0 as
//! UMP into the engine (awva-host's, as every host plays it: each event waits for its 32-frame
//! block, played out at any host block size, each block through the master effects at the values
//! the plugin keeps); the NOTE_ENDs the component hands back, and every note's when the engine ends
//! them all (an event its queue couldn't take, a broken engine); parameter values at their time.
use std::sync::atomic::Ordering;

use clack_extensions::params::PluginAudioProcessorParams;
use clack_extensions::tail::HostTail;
use clack_plugin::prelude::*;
use clack_plugin::process::ConstantMask;
use clap_sys::events::{
	CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI2, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF,
	CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE, CLAP_NOTE_EXPRESSION_BRIGHTNESS, CLAP_NOTE_EXPRESSION_PRESSURE,
	CLAP_NOTE_EXPRESSION_TUNING, clap_event_header, clap_event_midi, clap_event_midi2, clap_event_note, clap_event_note_expression,
	clap_event_param_value,
};

use awva_host::Instance;
use awva_host::blocks::QUIET;
use awva_host::fx::{self, Fx};
use awva_host::player::Engine;

use crate::plugin::{Live, MainThread, Shared};

/// 0 .. 1 -> 0 .. 0xffffffff
fn u32_of(v: f64) -> u32 {
	(v.clamp(0.0, 1.0) * 4294967295.0 + 0.5) as u32
}
fn u16_of(v: f64) -> u32 {
	(v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32
}
/// a UMP MIDI 2.0 channel voice message's first word
fn w0_of(status: u8, ch: u8, d1: u8, d2: u8) -> u32 {
	0x4000_0000 | ((status | ch) as u32) << 16 | (d1 as u32) << 8 | d2 as u32
}

/// a CLAP note, from its Note On to its NOTE_END
#[derive(Clone, Copy)]
struct Note {
	used: bool,       // until its NOTE_END
	held: bool,       // no note-off yet
	superseded: bool, // a newer note took its key: its note-off and expressions don't go out
	token: i32,       // its id in the component (nsc_event.note_id)
	id: i32,
	port: i16,
	channel: i16, // as the host named it (its MIDI channel too)
	key: i16,
}
const FREE: Note = Note { used: false, held: false, superseded: false, token: -1, id: -1, port: 0, channel: 0, key: 0 };
const NOTES: usize = 128;
/// an instance sleeps (CLAP_PROCESS_SLEEP) after this long with nothing to play and nothing changed:
/// an engine's smoothing of a change is done well within it
const SETTLE_SECONDS: f64 = 0.5;

/// The audio thread's part
pub struct Audio<'a> {
	s: &'a Shared<'a>,
	/// what plays: the engine, its time counted from activation (the main thread's again at
	/// deactivate)
	live: Live,
	/// what the engine plays into: the notes, the master effects
	sound: Sound,
	/// frames since anything happened (an event, a change, a sound): it sleeps once it is settled
	quiet: u64,
	/// the host, its tail extension, and the effects' values it was last told the tail for (it is
	/// told when that tail changes)
	host: HostAudioProcessorHandle<'a>,
	host_tail: Option<HostTail>,
	told: [f32; fx::COUNT],
}

/// Keep the slot until the host accepts the NOTE_END. A retired token
/// cannot match an engine callback, expression or release while it waits.
fn note_end(n: &mut Note, t: u32, out: &mut Option<&mut OutputEvents>) {
	use clack_plugin::events::event_types::NoteEndEvent;
	if let Some(out) = out
		&& out.try_push(NoteEndEvent::new(t, Pckn::from_raw(n.port, n.channel, n.key, n.id))).is_ok()
	{
		*n = FREE;
	} else {
		n.held = false;
		n.token = -1;
	}
}

/// What the engine plays into, beside it: the CLAP notes (their NOTE_ENDs) and the master effects
struct Sound {
	notes: [Note; NOTES],
	// Spare slots for rejected Note Ons when every tracking slot is busy.
	refused: [Note; NOTES],
	fx: Fx,
}

impl Sound {
	/// the engine ended every note (Engine::push, Engine::render): their NOTE_ENDs at frame t
	fn all_ended(&mut self, t: u32, out: &mut Option<&mut OutputEvents>) {
		for n in self.notes.iter_mut().filter(|n| n.used && n.token >= 0) {
			note_end(n, t, out);
		}
	}
	/// the audio rendered up to frame `to` of the call, each parameter value applied at its time
	fn advance(&mut self, s: &Shared, e: &mut Engine, c: &mut Call, to: u32) {
		// (CLAP's get is defined for an index under the list's size only)
		while let Some(ev) = (c.param < c.input.len()).then(|| c.input.get(c.param)).flatten() {
			// SAFETY: the host's event header
			let h = unsafe { &*ev.as_raw() };
			if is_param(h) {
				let t = h.time.min(c.n);
				if t > to {
					break;
				}
				self.render(s, e, c, t);
				// SAFETY: a parameter value event (its type checked)
				let v = unsafe { &*(h as *const clap_event_header).cast::<clap_event_param_value>() };
				s.param(e.instance_mut(), v.param_id, v.value);
			}
			c.param += 1;
		}
		self.render(s, e, c, to);
	}
	/// the call's frames from where it got to `to` (nothing if it is there), into the host's two
	/// channels (distinct buffers of at least `to` frames). A broken engine (Engine::render's
	/// fault) has ended every note: their NOTE_ENDs at the last of these frames
	fn render(&mut self, s: &Shared, e: &mut Engine, c: &mut Call, to: u32) {
		if to <= c.done {
			return;
		}
		let (from, n) = (c.done, (to - c.done) as usize);
		// SAFETY: the host's two channels: distinct buffers of frames_count frames (process() checked)
		let (l, r) = unsafe {
			(std::slice::from_raw_parts_mut(c.l.add(from as usize), n), std::slice::from_raw_parts_mut(c.r.add(from as usize), n))
		};
		let (notes, out) = (&mut self.notes, &mut c.out);
		let ended = |i: usize, id: i32| {
			// (the note the component handed back: its NOTE_END at its block's frame)
			for n in notes.iter_mut().filter(|n| n.used && n.token == id) {
				note_end(n, from + i as u32, out);
			}
		};
		let fault = e.render(l, r, &mut self.fx, &s.fx_values(), ended).is_err();
		c.done = to;
		if fault {
			self.all_ended(to - 1, &mut c.out);
		}
	}
}

/// A process call as the audio thread plays it: the host's events and buffers, and how far it got
struct Call<'c> {
	input: &'c InputEvents<'c>,
	out: Option<&'c mut OutputEvents<'c>>,
	l: *mut f32,
	r: *mut f32,
	n: u32,
	/// the call's first frame (its events' times count from it)
	start: u64,
	/// the frames rendered
	done: u32,
	/// the next event to look at for a parameter value (the ones before it applied)
	param: u32,
}

fn is_param(h: &clap_event_header) -> bool {
	h.space_id == CLAP_CORE_EVENT_SPACE_ID && h.type_ == CLAP_EVENT_PARAM_VALUE
}

impl<'a> Audio<'a> {
	// --- events ----------------------------------------------------------------------------------
	/// an event into the engine's queue (Engine::push: a full queue first plays the audio up to the
	/// event, a parameter before it applied at its time); false when it couldn't take it: lost, and
	/// every note ended for it (their NOTE_ENDs at its time)
	fn push(&mut self, c: &mut Call, f: u64, w: [u32; 4], note_id: i32) -> bool {
		let (s, sound, t) = (self.s, &mut self.sound, (f - c.start) as u32);
		if self.live.engine.push(f, w, note_id, |e| sound.advance(s, e, c, t)).is_ok() {
			return true;
		}
		sound.all_ended(t, &mut c.out);
		false
	}
	/// the audio rendered up to frame `to` of the call, each parameter value applied at its time
	fn advance(&mut self, c: &mut Call, to: u32) {
		self.sound.advance(self.s, &mut self.live.engine, c, to);
	}
	fn midi1(&mut self, c: &mut Call, f: u64, m: [u8; 3]) {
		let s = m[0] & 0xf0;
		if s < 0x80 || s == 0xf0 {
			return; // (system messages: not notes)
		}
		let two = s == 0xc0 || s == 0xd0;
		let d2 = if two { 0 } else { (m[2] & 0x7f) as u32 };
		self.push(c, f, [0x2000_0000 | (m[0] as u32) << 16 | ((m[1] & 0x7f) as u32) << 8 | d2, 0, 0, 0], -1);
	}
	fn matches(n: &Note, id: i32, port: i16, channel: i16, key: i16) -> bool {
		if !n.used || !n.held {
			return false;
		}
		if id >= 0 {
			return n.id == id;
		}
		(port < 0 || n.port == port) && (channel < 0 || n.channel == channel) && (key < 0 || n.key == key)
	}
	/// a note: a slot and the component's id for it; one it can't take (128 not yet ended, or the
	/// queue full: every note ended with it) ends at once, as the component ends a Note On its own
	/// queue can't take
	fn note_on(&mut self, c: &mut Call, t: u32, e: &clap_event_note) {
		if !(0..=127).contains(&e.key) {
			return;
		}
		let channel = if (0..16).contains(&e.channel) { e.channel } else { 0 };
		let token = self.s.next_token.load(Ordering::Relaxed);
		let w = [w0_of(0x90, channel as u8, e.key as u8, 0), u16_of(e.velocity) << 16, 0, 0];
		let free = |notes: &[Note; NOTES]| notes.iter().position(|n| !n.used);
		let mut slot = free(&self.sound.notes);
		if slot.is_none() {
			self.advance(c, t); // (the audio up to the note: the notes that ended by then free theirs)
			slot = free(&self.sound.notes);
		}
		let Some(k) = slot.filter(|_| self.push(c, c.start + t as u64, w, token)) else {
			self.advance(c, t); // (its NOTE_END after every event the audio before it sent: in time order)
			let mut n = Note { used: true, id: e.note_id, port: e.port_index, channel, key: e.key, ..FREE };
			note_end(&mut n, t, &mut c.out);
			if n.used
				&& let Some(k) = free(&self.sound.refused)
			{
				self.sound.refused[k] = n;
			}
			return;
		};
		self.s.next_token.store((token + 1) & 0x7fff_ffff, Ordering::Relaxed);
		for n in self.sound.notes.iter_mut().filter(|n| n.used && n.held && n.channel == channel && n.key == e.key) {
			n.superseded = true; // (its channel and key are the new note's now)
		}
		self.sound.notes[k] =
			Note { used: true, held: true, superseded: false, token, id: e.note_id, port: e.port_index, channel, key: e.key };
	}
	fn note_off(&mut self, c: &mut Call, f: u64, e: &clap_event_note) {
		for k in 0..NOTES {
			let n = self.sound.notes[k];
			if !Self::matches(&n, e.note_id, e.port_index, e.channel, e.key) {
				continue;
			}
			// (a superseded note's note-off doesn't go out; one the queue can't take ended every note)
			if n.superseded || self.push(c, f, [w0_of(0x80, n.channel as u8, n.key as u8, 0), u16_of(e.velocity) << 16, 0, 0], -1) {
				self.sound.notes[k].held = false;
			}
		}
	}
	fn expression(&mut self, c: &mut Call, f: u64, e: &clap_event_note_expression) {
		for k in 0..NOTES {
			let n = self.sound.notes[k];
			if !Self::matches(&n, e.note_id, e.port_index, e.channel, e.key) || n.superseded {
				continue;
			}
			let (ch, key) = (n.channel as u8, n.key as u8);
			match e.expression_id {
				CLAP_NOTE_EXPRESSION_PRESSURE => {
					self.push(c, f, [w0_of(0xa0, ch, key, 0), u32_of(e.value), 0, 0], -1);
				}
				CLAP_NOTE_EXPRESSION_TUNING => {
					// Pitch 7.25: the note's absolute pitch, semitones
					let pitch = (n.key as f64 + e.value).clamp(0.0, 127.99999);
					self.push(c, f, [w0_of(0x00, ch, key, 3), (pitch * 33554432.0) as u32, 0, 0], -1);
				}
				CLAP_NOTE_EXPRESSION_BRIGHTNESS => {
					self.push(c, f, [w0_of(0x00, ch, key, 74), u32_of(e.value), 0, 0], -1);
				}
				_ => {} // volume, pan, vibrato, expression: not engine inputs
			}
		}
	}
	/// a note, its expression or MIDI, at its time in the call
	fn event(&mut self, c: &mut Call, h: &clap_event_header) {
		if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
			return;
		}
		let t = h.time.min(c.n.saturating_sub(1)); // (a host's time past its buffer: its last frame)
		let f = c.start + t as u64;
		let p = h as *const clap_event_header;
		// SAFETY: the host's event, its type checked first (a header is the start of its event)
		unsafe {
			match h.type_ {
				CLAP_EVENT_NOTE_ON => self.note_on(c, t, &*p.cast::<clap_event_note>()),
				// (a choke releases the note, as a note-off: nsc.h has no per-note stop at once, and a
				// note already released goes on into its tail; lib.rs)
				CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => self.note_off(c, f, &*p.cast::<clap_event_note>()),
				CLAP_EVENT_NOTE_EXPRESSION => self.expression(c, f, &*p.cast::<clap_event_note_expression>()),
				CLAP_EVENT_MIDI => self.midi1(c, f, (*p.cast::<clap_event_midi>()).data),
				CLAP_EVENT_MIDI2 => {
					self.push(c, f, (*p.cast::<clap_event_midi2>()).data, -1);
				}
				_ => {}
			}
		}
	}

	// --- audio -----------------------------------------------------------------------------------
	/// the host told when the effects' values change their tail (CLAP: on the audio thread)
	fn tell_tail(&mut self) {
		let v = self.s.fx_values();
		if v != self.told {
			let changed = fx::tail_seconds(&v) != fx::tail_seconds(&self.told);
			self.told = v;
			if changed && let Some(t) = self.host_tail {
				t.changed(&mut self.host);
			}
		}
	}
	/// nothing can sound until the host's next event: no event waits for its block, the engine is
	/// idle, every released note has had its NOTE_END
	fn idle(&self) -> bool {
		let e = &self.live.engine;
		e.idle() && e.instance().active_voices() == 0 && !self.sound.notes.iter().chain(&self.sound.refused).any(|n| n.used && !n.held)
	}
	/// a load waiting for the audio thread, applied before the block (the host is told on the main
	/// thread): true if there was one, or one is being written (the next call takes it)
	fn apply_pending(&mut self) -> bool {
		match self.s.apply_pending(self.live.engine.instance_mut()) {
			Some(true) => {
				self.s.rescan.store(true, Ordering::Release);
				self.s.host.request_callback();
				true
			}
			Some(false) => false,
			None => true,
		}
	}
}

impl<'a> PluginAudioProcessor<'a, Shared<'a>, MainThread<'a>> for Audio<'a> {
	fn activate(
		host: HostAudioProcessorHandle<'a>,
		_main: &MainThread<'a>,
		s: &'a Shared<'a>,
		cfg: PluginAudioConfiguration,
	) -> Result<Self, PluginError> {
		let new_sr = cfg.sample_rate.round() as i32;
		// (the effects first: a rate they don't run at is refused before anything changes)
		let fx = Fx::new(new_sr).ok_or(PluginError::Message("a sample rate the effects don't run at"))?;
		let mut home = s.home();
		let Some(live) = home.as_mut() else { return Err(PluginError::Message("active already")) };
		if new_sr != s.sr.load(Ordering::Acquire) {
			// init at the new rate (nsc.h): the sound kept (refused: nothing changed)
			live.engine.reinit(new_sr).map_err(|e| PluginError::Error(Box::new(e)))?;
			s.sr.store(new_sr, Ordering::Release);
		}
		live.engine.reset(); // (its time from activation)
		let live = home.take().expect("checked above");
		drop(home);
		let a = Audio {
			s,
			live,
			sound: Sound { notes: [FREE; NOTES], refused: [FREE; NOTES], fx },
			quiet: 0,
			host_tail: host.shared().get_extension(),
			host,
			told: s.fx_values(),
		};
		s.active.store(true, Ordering::Release);
		Ok(a)
	}

	fn process(&mut self, _process: Process, mut audio: Audio_, events: Events) -> Result<ProcessStatus, PluginError> {
		let n = audio.frames_count();
		let outs = audio.raw_output_buffers();
		if outs.is_empty() || outs[0].channel_count < 2 || outs[0].data32.is_null() {
			return Err(PluginError::Message("no stereo output"));
		}
		// SAFETY: two channels' pointers (checked above)
		let (l, r) = unsafe { (*outs[0].data32, *outs[0].data32.add(1)) };
		if l.is_null() || r.is_null() || l == r {
			return Err(PluginError::Message("no stereo output"));
		}
		let mut c = Call { input: events.input, out: Some(events.output), l, r, n, start: self.live.engine.frame(), done: 0, param: 0 };
		for note in self.sound.notes.iter_mut().chain(&mut self.sound.refused).filter(|n| n.used && n.token < 0) {
			note_end(note, 0, &mut c.out);
		}
		let mut stirred = self.apply_pending() || !c.input.is_empty();
		if let Some(o) = c.out.as_deref_mut() {
			stirred |= self.s.gui_drain(&mut self.live, o);
		}
		// the notes and MIDI of the whole call first (each waits for its block: a block takes every
		// event of its frames), then the audio, a parameter applied at its time
		for e in c.input.iter() {
			// SAFETY: the host's event header
			let h = unsafe { &*e.as_raw() };
			if !is_param(h) {
				self.event(&mut c, h);
			}
		}
		self.advance(&mut c, n);
		// silence is said (the constant mask); an instance idle and unchanged for SETTLE_SECONDS, and
		// for as long as a sound can stay inside the effects unheard (an echo to come), lets the
		// host sleep it until its next event (its time then goes on from where it slept: as if
		// the silence had been shorter)
		// SAFETY: the host's two channels of n frames (checked above), written by render
		let out = unsafe { [std::slice::from_raw_parts(l, n as usize), std::slice::from_raw_parts(r, n as usize)] };
		let zero = out.iter().all(|c| c.iter().all(|&x| x == 0.0));
		if let Some(mut port) = audio.output_port(0) {
			port.set_constant_mask(if zero { ConstantMask::FULLY_CONSTANT } else { ConstantMask::FULLY_DYNAMIC });
		}
		let quiet = out.iter().all(|c| c.iter().all(|&x| x.abs() < QUIET)); // (asleep, the host plays exact zeros)
		self.quiet = if quiet && !stirred && self.idle() { self.quiet + n as u64 } else { 0 };
		self.tell_tail();
		let settled = self.quiet as f64 >= SETTLE_SECONDS * self.s.sr.load(Ordering::Acquire) as f64 + self.sound.fx.hold_frames() as f64;
		Ok(if settled { ProcessStatus::Sleep } else { ProcessStatus::Continue })
	}

	fn deactivate(mut self, main: &MainThread<'a>) {
		let s = self.s;
		s.active.store(false, Ordering::Release);
		let applied = s.finish_pending(self.live.engine.instance_mut()); // (a load the audio thread didn't get to)
		*s.home() = Some(self.live);
		if applied {
			main.rescan_values();
		}
	}

	fn reset(&mut self) {
		self.live.engine.reset();
		self.sound.fx.reset();
		self.sound.notes = [FREE; NOTES];
		self.sound.refused = [FREE; NOTES];
		self.quiet = 0;
	}
}

impl<'a> PluginAudioProcessorParams for Audio<'a> {
	fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
		let applied = self.apply_pending();
		if self.s.gui_drain(&mut self.live, output) | params_in(self.s, self.live.engine.instance_mut(), input) | applied {
			// (a sleeping instance runs again until the change has settled)
			self.quiet = 0;
			self.s.host.request_process();
		}
	}
}

/// the parameter values of a flush into the instance (the audio thread, or the main thread while
/// inactive): true if there were any
pub fn params_in(s: &Shared, inst: &mut Instance, input: &InputEvents) -> bool {
	let mut any = false;
	for e in input.iter() {
		// SAFETY: the host's event header
		let h = unsafe { &*e.as_raw() };
		if h.space_id == CLAP_CORE_EVENT_SPACE_ID && h.type_ == CLAP_EVENT_PARAM_VALUE {
			// SAFETY: a parameter value event (its type checked)
			let v = unsafe { &*(h as *const clap_event_header).cast::<clap_event_param_value>() };
			s.param(inst, v.param_id, v.value);
			any = true;
		}
	}
	any
}

/// clack's audio buffers (prelude's Audio is this module's processor's name)
type Audio_<'b> = clack_plugin::process::Audio<'b>;
