// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The audio thread (the plugin active): CLAP notes, their expressions, MIDI 1.0 and MIDI 2.0 as
//! UMP into the instance's blocks (awva-host's: each event waits for its 32-frame block, played out
//! at any host block size); the NOTE_ENDs the component hands back; parameter values at their time;
//! each block through the master effects (awva-host's fx, at the values the plugin keeps).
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

use awva_host::abi::{NscGlobals, NscVoice};
use awva_host::blocks::QUIET;
use awva_host::fx::{self, Fx};
use awva_host::{Blocks, Instance};

use crate::plugin::{Live, MainThread, Shared};
use crate::ports::VoiceSource;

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
	/// what plays: the instance (the main thread's again at deactivate)
	live: Live,
	/// the instance's time: its frames since activation, the events waiting for their blocks
	blocks: Blocks,
	notes: [Note; NOTES],
	source: Option<VoiceSource>,
	vc: Vec<NscVoice>,
	g: NscGlobals,
	/// frames since anything happened (an event, a change, a sound): it sleeps once it is settled
	quiet: u64,
	/// the master effects after the engine
	fx: Fx,
	/// the host, its tail extension, and the effects' values it was last told the tail for (it is
	/// told when that tail changes)
	host: HostAudioProcessorHandle<'a>,
	host_tail: Option<HostTail>,
	told: [f32; fx::COUNT],
}

/// the notes the component handed back since the last block: their NOTE_END, at frame t of the call
fn ended_notes(inst: &mut Instance, notes: &mut [Note; NOTES], t: u32, out: &mut Option<&mut OutputEvents>) {
	use clack_plugin::events::event_types::NoteEndEvent;
	let mut ids = [0i32; 32];
	loop {
		let got = inst.ended(&mut ids);
		for &id in &ids[..got] {
			for n in notes.iter_mut().filter(|n| n.used && n.token == id) {
				if let Some(out) = out {
					let _ = out.try_push(NoteEndEvent::new(t, Pckn::from_raw(n.port, n.channel, n.key, n.id)));
				}
				*n = FREE;
			}
		}
		if got < ids.len() {
			return;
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
	fn clear(&mut self) {
		self.blocks.clear();
		self.notes = [FREE; NOTES];
	}

	// --- events ----------------------------------------------------------------------------------
	/// an event into the queue: false when it can't take it. A full queue first plays the audio up
	/// to the event (its blocks take their events, the parameters before it are applied), so a
	/// call's events are lost only past 4096 at about one time (the component's own queue,
	/// max_events, is the bound there anyway: a flood at one moment overflows it first).
	fn push(&mut self, c: &mut Call, f: u64, w: [u32; 4], note_id: i32) -> bool {
		if self.blocks.push(f, w, note_id).is_ok() {
			return true;
		}
		self.advance(c, (f - c.start) as u32);
		self.blocks.push(f, w, note_id).is_ok()
	}
	/// the audio rendered up to frame `to` of the call, each parameter value applied at its time
	fn advance(&mut self, c: &mut Call, to: u32) {
		// (CLAP's get is defined for an index under the list's size only)
		while let Some(e) = (c.param < c.input.len()).then(|| c.input.get(c.param)).flatten() {
			// SAFETY: the host's event header
			let h = unsafe { &*e.as_raw() };
			if is_param(h) {
				let t = h.time.min(c.n);
				if t > to {
					break;
				}
				self.render(c, t);
				// SAFETY: a parameter value event (its type checked)
				let v = unsafe { &*(h as *const clap_event_header).cast::<clap_event_param_value>() };
				self.s.param(&mut self.live.inst, v.param_id, v.value);
			}
			c.param += 1;
		}
		self.render(c, to);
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
	/// queue full) ends at once, as the component ends a Note On its own queue can't take
	fn note_on(&mut self, c: &mut Call, t: u32, e: &clap_event_note) {
		use clack_plugin::events::event_types::NoteEndEvent;
		if !(0..=127).contains(&e.key) {
			return;
		}
		let channel = if (0..16).contains(&e.channel) { e.channel } else { 0 };
		let token = self.s.next_token.load(Ordering::Relaxed);
		let w = [w0_of(0x90, channel as u8, e.key as u8, 0), u16_of(e.velocity) << 16, 0, 0];
		let free = |notes: &[Note; NOTES]| notes.iter().position(|n| !n.used);
		let mut slot = free(&self.notes);
		if slot.is_none() {
			self.advance(c, t); // (the audio up to the note: the notes that ended by then free theirs)
			slot = free(&self.notes);
		}
		let Some(k) = slot.filter(|_| self.push(c, c.start + t as u64, w, token)) else {
			self.advance(c, t); // (its NOTE_END after every event the audio before it sent: in time order)
			if let Some(out) = c.out.as_deref_mut() {
				let _ = out.try_push(NoteEndEvent::new(t, Pckn::from_raw(e.port_index, channel, e.key, e.note_id)));
			}
			return;
		};
		self.s.next_token.store((token + 1) & 0x7fff_ffff, Ordering::Relaxed);
		for n in self.notes.iter_mut().filter(|n| n.used && n.held && n.channel == channel && n.key == e.key) {
			n.superseded = true; // (its channel and key are the new note's now)
		}
		self.notes[k] = Note { used: true, held: true, superseded: false, token, id: e.note_id, port: e.port_index, channel, key: e.key };
	}
	fn note_off(&mut self, c: &mut Call, f: u64, e: &clap_event_note) {
		for k in 0..NOTES {
			let n = self.notes[k];
			if !Self::matches(&n, e.note_id, e.port_index, e.channel, e.key) {
				continue;
			}
			// (a superseded note's note-off doesn't go out; one the queue can't take leaves the note
			// held, as the component has it)
			if n.superseded || self.push(c, f, [w0_of(0x80, n.channel as u8, n.key as u8, 0), u16_of(e.velocity) << 16, 0, 0], -1) {
				self.notes[k].held = false;
			}
		}
	}
	fn expression(&mut self, c: &mut Call, f: u64, e: &clap_event_note_expression) {
		for k in 0..NOTES {
			let n = self.notes[k];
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
	/// the call's frames from where it got to `to` (nothing if it is there)
	fn render(&mut self, c: &mut Call, to: u32) {
		if to > c.done {
			self.render_frames(c.l, c.r, c.done, to, &mut c.out);
			c.done = to;
		}
	}
	/// frames from .. to of the host's two channels (distinct buffers of at least `to` frames)
	fn render_frames(&mut self, l: *mut f32, r: *mut f32, from: u32, to: u32, out: &mut Option<&mut OutputEvents>) {
		let n = (to - from) as usize;
		// SAFETY: the host's two channels: distinct buffers of frames_count frames (process() checked)
		let (l, r) =
			unsafe { (std::slice::from_raw_parts_mut(l.add(from as usize), n), std::slice::from_raw_parts_mut(r.add(from as usize), n)) };
		let (s, inst, notes, source, vc, g, fx) =
			(self.s, &mut self.live.inst, &mut self.notes, self.source, &mut self.vc, &mut self.g, &mut self.fx);
		self.blocks.play(l, r, |i, block, events, buf| {
			if let Some(src) = source {
				// SAFETY: the test host's callback, with nv voices to fill (voice_controls.h)
				unsafe { (src.block)(src.ctx, block, vc.as_mut_ptr(), s.nv, g) };
				inst.process_voices(vc, g, buf);
			} else {
				// (a block a call: the engine's own, as the events are queued)
				inst.process(events, buf);
				ended_notes(inst, notes, from + i as u32, out);
			}
			fx.sync(&s.fx_values());
			fx.process(buf);
		});
	}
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
	/// idle, every released note has had its NOTE_END (and no voice source plays without events)
	fn idle(&self) -> bool {
		self.source.is_none() && self.blocks.idle() && self.live.inst.active_voices() == 0 && !self.notes.iter().any(|n| n.used && !n.held)
	}
	/// a load waiting for the audio thread, applied before the block (the host is told on the main
	/// thread): true if there was one, or one is being written (the next call takes it)
	fn apply_pending(&mut self) -> bool {
		match self.s.apply_pending(&mut self.live.inst) {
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
		let mut home = s.home();
		let Some(live) = home.as_mut() else { return Err(PluginError::Message("active already")) };
		if new_sr != s.sr.load(Ordering::Acquire) {
			// init at the new rate (nsc.h): the sound kept (refused: nothing changed)
			live.inst.reinit(new_sr, s.nv).map_err(|e| PluginError::Error(Box::new(e)))?;
			s.sr.store(new_sr, Ordering::Release);
		} else {
			live.inst.reset();
		}
		let live = home.take().expect("checked above");
		drop(home);
		let source = *s.source.lock().unwrap_or_else(|e| e.into_inner());
		let a = Audio {
			s,
			live,
			blocks: Blocks::new(s.d().max_events),
			notes: [FREE; NOTES],
			source,
			// SAFETY: plain numbers, all zero (nsc_voice{} as the C++ host value-initializes it)
			vc: vec![unsafe { std::mem::zeroed::<NscVoice>() }; s.nv as usize],
			// SAFETY: as vc
			g: unsafe { std::mem::zeroed::<NscGlobals>() },
			quiet: 0,
			fx: Fx::new(new_sr).ok_or(PluginError::Message("a sample rate the effects don't run at"))?,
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
		let mut c = Call { input: events.input, out: Some(events.output), l, r, n, start: self.blocks.frame(), done: 0, param: 0 };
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
		let settled = self.quiet as f64 >= SETTLE_SECONDS * self.s.sr.load(Ordering::Acquire) as f64 + self.fx.hold_frames() as f64;
		Ok(if settled { ProcessStatus::Sleep } else { ProcessStatus::Continue })
	}

	fn deactivate(mut self, main: &MainThread<'a>) {
		let s = self.s;
		s.active.store(false, Ordering::Release);
		let applied = s.finish_pending(&mut self.live.inst); // (a load the audio thread didn't get to)
		*s.home() = Some(self.live);
		if applied {
			main.rescan_values();
		}
	}

	fn reset(&mut self) {
		self.live.inst.reset();
		self.fx.reset();
		self.clear();
		self.quiet = 0;
	}
}

impl<'a> PluginAudioProcessorParams for Audio<'a> {
	fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
		let applied = self.apply_pending();
		if self.s.gui_drain(&mut self.live, output) | params_in(self.s, &mut self.live.inst, input) | applied {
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
