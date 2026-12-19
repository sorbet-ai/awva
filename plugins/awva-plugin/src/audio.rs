// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The audio thread (the plugin active): CLAP notes, their expressions, MIDI 1.0 and MIDI 2.0 as
//! UMP into the component's queue, each waiting for its 32-frame block; the blocks played out at any
//! host block size (a late event to the next block); the NOTE_ENDs the component hands back;
//! parameter values at their time; subnormals flushed.
use std::sync::atomic::Ordering;

use clack_extensions::params::PluginAudioProcessorParams;
use clack_plugin::prelude::*;
use clap_sys::events::{
	CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI2, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF,
	CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE, CLAP_NOTE_EXPRESSION_BRIGHTNESS, CLAP_NOTE_EXPRESSION_PRESSURE,
	CLAP_NOTE_EXPRESSION_TUNING, clap_event_header, clap_event_midi, clap_event_midi2, clap_event_note, clap_event_note_expression,
	clap_event_param_value,
};

use crate::component::{NSC_BLOCK, NscEvent, NscGlobals, NscVoice};
use crate::plugin::{MainThread, Shared};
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
/// a subnormal sample as zero, its sign kept: hosts and validators reject subnormals, and they are
/// below anything audible (the engine's own arithmetic is left as it is: nsc.h)
fn flush(x: f32) -> f32 {
	if x != 0.0 && x.abs() < f32::MIN_POSITIVE { 0.0f32.copysign(x) } else { x }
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

/// an event waiting for its block
#[derive(Clone, Copy)]
struct Ev {
	frame: u64,
	w: [u32; 4],
	note_id: i32,
}
const QUEUE: usize = 4096;
const BLOCK_EVENTS: usize = 1024;

/// The audio thread's part
pub struct Audio<'a> {
	s: &'a Shared<'a>,
	frame: u64,  // frames processed since activation
	blocks: u64, // blocks rendered
	pos: usize,  // the next frame of buf to play (NSC_BLOCK: render one)
	buf: [[f32; NSC_BLOCK]; 2],
	queue: Box<[Ev]>, // a ring, in time order
	head: usize,
	count: usize,
	block_ev: Box<[NscEvent]>,
	notes: [Note; NOTES],
	call_frame: u32, // the frame of the process() call being rendered
	source: Option<VoiceSource>,
	vc: Vec<NscVoice>,
	g: NscGlobals,
}

impl<'a> Audio<'a> {
	fn clear(&mut self) {
		self.frame = 0;
		self.blocks = 0;
		self.pos = NSC_BLOCK;
		self.head = 0;
		self.count = 0;
		self.notes = [FREE; NOTES];
	}

	// --- events ----------------------------------------------------------------------------------
	fn push(&mut self, f: u64, w: [u32; 4], note_id: i32) {
		if self.count == QUEUE {
			return; // (4096 events ahead of the audio: dropped)
		}
		self.queue[(self.head + self.count) % QUEUE] = Ev { frame: f, w, note_id };
		self.count += 1;
	}
	fn midi1(&mut self, f: u64, m: [u8; 3]) {
		let s = m[0] & 0xf0;
		if s < 0x80 || s == 0xf0 {
			return; // (system messages: not notes)
		}
		let two = s == 0xc0 || s == 0xd0;
		let d2 = if two { 0 } else { (m[2] & 0x7f) as u32 };
		self.push(f, [0x2000_0000 | (m[0] as u32) << 16 | ((m[1] & 0x7f) as u32) << 8 | d2, 0, 0, 0], -1);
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
	fn note_on(&mut self, f: u64, e: &clap_event_note) {
		if !(0..=127).contains(&e.key) {
			return;
		}
		let channel = if (0..16).contains(&e.channel) { e.channel } else { 0 };
		let mut slot = None;
		for (k, n) in self.notes.iter_mut().enumerate() {
			if n.used && n.held && n.channel == channel && n.key == e.key {
				n.superseded = true; // (its channel and key are the new note's now)
			}
			if slot.is_none() && !n.used {
				slot = Some(k);
			}
		}
		let Some(k) = slot else { return }; // (128 notes not yet ended: dropped)
		let token = self.s.next_token.load(Ordering::Relaxed);
		self.notes[k] = Note { used: true, held: true, superseded: false, token, id: e.note_id, port: e.port_index, channel, key: e.key };
		self.s.next_token.store((token + 1) & 0x7fff_ffff, Ordering::Relaxed);
		self.push(f, [w0_of(0x90, channel as u8, e.key as u8, 0), u16_of(e.velocity) << 16, 0, 0], token);
	}
	fn note_off(&mut self, f: u64, e: &clap_event_note) {
		for k in 0..NOTES {
			let n = self.notes[k];
			if !Self::matches(&n, e.note_id, e.port_index, e.channel, e.key) {
				continue;
			}
			self.notes[k].held = false;
			if !n.superseded {
				self.push(f, [w0_of(0x80, n.channel as u8, n.key as u8, 0), u16_of(e.velocity) << 16, 0, 0], -1);
			}
		}
	}
	fn expression(&mut self, f: u64, e: &clap_event_note_expression) {
		for k in 0..NOTES {
			let n = self.notes[k];
			if !Self::matches(&n, e.note_id, e.port_index, e.channel, e.key) || n.superseded {
				continue;
			}
			let (ch, key) = (n.channel as u8, n.key as u8);
			match e.expression_id {
				CLAP_NOTE_EXPRESSION_PRESSURE => self.push(f, [w0_of(0xa0, ch, key, 0), u32_of(e.value), 0, 0], -1),
				CLAP_NOTE_EXPRESSION_TUNING => {
					// Pitch 7.25: the note's absolute pitch, semitones
					let pitch = (n.key as f64 + e.value).clamp(0.0, 127.99999);
					self.push(f, [w0_of(0x00, ch, key, 3), (pitch * 33554432.0) as u32, 0, 0], -1);
				}
				CLAP_NOTE_EXPRESSION_BRIGHTNESS => self.push(f, [w0_of(0x00, ch, key, 74), u32_of(e.value), 0, 0], -1),
				_ => {} // volume, pan, vibrato, expression: not engine inputs
			}
		}
	}
	/// the notes the component handed back since the last block: their NOTE_END, at frame t of the call
	fn ended_notes(&mut self, t: u32, out: &mut Option<&mut OutputEvents>) {
		use clack_plugin::events::event_types::NoteEndEvent;
		let mut ids = [0i32; 32];
		loop {
			let got = self.s.inst.ended(&mut ids).max(0) as usize;
			for &id in &ids[..got] {
				for n in self.notes.iter_mut() {
					if !n.used || n.token != id {
						continue;
					}
					if let Some(out) = out {
						let _ = out.try_push(NoteEndEvent::new(t, Pckn::from_raw(n.port, n.channel, n.key, n.id)));
					}
					*n = FREE;
				}
			}
			if got < 32 {
				return;
			}
		}
	}
	/// a note, its expression or MIDI, at frame start + its time
	fn event(&mut self, start: u64, h: &clap_event_header) {
		if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
			return;
		}
		let f = start + h.time as u64;
		let p = h as *const clap_event_header;
		// SAFETY: the host's event, its type checked first (a header is the start of its event)
		unsafe {
			match h.type_ {
				CLAP_EVENT_NOTE_ON => self.note_on(f, &*p.cast::<clap_event_note>()),
				CLAP_EVENT_NOTE_OFF | CLAP_EVENT_NOTE_CHOKE => self.note_off(f, &*p.cast::<clap_event_note>()),
				CLAP_EVENT_NOTE_EXPRESSION => self.expression(f, &*p.cast::<clap_event_note_expression>()),
				CLAP_EVENT_MIDI => self.midi1(f, (*p.cast::<clap_event_midi>()).data),
				CLAP_EVENT_MIDI2 => self.push(f, (*p.cast::<clap_event_midi2>()).data, -1),
				_ => {}
			}
		}
	}

	// --- audio -----------------------------------------------------------------------------------
	fn render_block(&mut self, out: &mut Option<&mut OutputEvents>) {
		let b0 = self.blocks * NSC_BLOCK as u64;
		let mut n = 0;
		while self.count > 0 && n < BLOCK_EVENTS {
			let e = self.queue[self.head];
			if e.frame >= b0 + NSC_BLOCK as u64 {
				break;
			}
			// (an event that came after its block was rendered: before this block, a late event, -31 .. -1)
			let f = e.frame as i64 - b0 as i64;
			self.block_ev[n] = NscEvent { frame: f as i32, note_id: e.note_id, words: e.w };
			n += 1;
			self.head = (self.head + 1) % QUEUE;
			self.count -= 1;
		}
		if let Some(src) = self.source {
			// SAFETY: the test host's callback, with nv voices to fill (voice_controls.h)
			unsafe { (src.block)(src.ctx, self.blocks, self.vc.as_mut_ptr(), self.s.nv, &mut self.g) };
			self.s.inst.process_voices(&self.vc, &self.g, &mut self.buf);
		} else {
			// (a block a call: the engine's own, as the events are queued)
			self.s.inst.process(&self.block_ev[..n], &mut self.buf);
			self.ended_notes(self.call_frame, out);
		}
		if self.s.d().channels < 2 {
			self.buf[1] = self.buf[0];
		}
		self.blocks += 1;
		self.pos = 0;
	}
	/// frames from .. to of the host's two channels
	fn render(&mut self, l: *mut f32, r: *mut f32, from: u32, to: u32, out: &mut Option<&mut OutputEvents>) {
		for i in from..to {
			if self.pos == NSC_BLOCK {
				self.call_frame = i;
				self.render_block(out);
			}
			// SAFETY: the host's buffers hold frames_count frames (process() checked them)
			unsafe {
				*l.add(i as usize) = flush(self.buf[0][self.pos]);
				*r.add(i as usize) = flush(self.buf[1][self.pos]);
			}
			self.pos += 1;
		}
	}
	/// a loaded preset or state, applied before the block: the host is told on the main thread
	fn apply_pending(&self) {
		if self.s.apply_pending() {
			self.s.rescan.store(true, Ordering::Release);
			self.s.host.request_callback();
		}
	}
}

impl<'a> PluginAudioProcessor<'a, Shared<'a>, MainThread<'a>> for Audio<'a> {
	fn activate(
		_host: HostAudioProcessorHandle<'a>,
		_main: &MainThread<'a>,
		s: &'a Shared<'a>,
		cfg: PluginAudioConfiguration,
	) -> Result<Self, PluginError> {
		let d = s.d();
		let new_sr = cfg.sample_rate.round() as i32;
		if new_sr < d.min_rate || new_sr > d.max_rate {
			return Err(PluginError::Message("a sample rate the engine doesn't run at")); // (init() refuses it)
		}
		if new_sr != s.sr.load(Ordering::Acquire) {
			// init at the new rate (nsc.h): the preset, the values and mono again
			let preset = s.inst.preset();
			let values: Vec<f32> = (0..s.num_params()).map(|i| s.inst.param(i)).collect();
			if s.inst.init(new_sr, s.nv) != 0 {
				return Err(PluginError::Message("the component refused the sample rate"));
			}
			s.sr.store(new_sr, Ordering::Release);
			s.apply(preset, s.mono.load(Ordering::Acquire) as i32, |i| values[i]);
		} else {
			s.inst.reset();
		}
		let source = *s.source.lock().unwrap_or_else(|e| e.into_inner());
		let mut a = Audio {
			s,
			frame: 0,
			blocks: 0,
			pos: NSC_BLOCK,
			buf: [[0.0; NSC_BLOCK]; 2],
			queue: vec![Ev { frame: 0, w: [0; 4], note_id: -1 }; QUEUE].into_boxed_slice(),
			head: 0,
			count: 0,
			block_ev: vec![NscEvent { frame: 0, note_id: -1, words: [0; 4] }; BLOCK_EVENTS].into_boxed_slice(),
			notes: [FREE; NOTES],
			call_frame: 0,
			source,
			// SAFETY: plain numbers, all zero (nsc_voice{} as the C++ host value-initializes it)
			vc: vec![unsafe { std::mem::zeroed::<NscVoice>() }; s.nv as usize],
			// SAFETY: as vc
			g: unsafe { std::mem::zeroed::<NscGlobals>() },
		};
		a.clear();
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
		let start = self.frame; // the call's first frame: its events' times count from it
		let mut out = Some(events.output);
		self.apply_pending();
		if let Some(o) = out.as_deref_mut() {
			self.s.gui_drain(o);
		}
		// the notes and MIDI of the whole call first (each waits for its block), then the audio, a
		// parameter applied at its time
		let is_param = |h: &clap_event_header| h.space_id == CLAP_CORE_EVENT_SPACE_ID && h.type_ == CLAP_EVENT_PARAM_VALUE;
		for e in events.input.iter() {
			// SAFETY: the host's event header
			let h = unsafe { &*e.as_raw() };
			if !is_param(h) {
				self.event(start, h);
			}
		}
		let mut done = 0u32;
		for e in events.input.iter() {
			// SAFETY: the host's event header
			let h = unsafe { &*e.as_raw() };
			if !is_param(h) {
				continue;
			}
			let t = h.time.min(n);
			if t > done {
				self.render(l, r, done, t, &mut out);
				done = t;
			}
			// SAFETY: a parameter value event (its type checked)
			let v = unsafe { &*(h as *const clap_event_header).cast::<clap_event_param_value>() };
			self.s.param(v.param_id, v.value);
		}
		self.render(l, r, done, n, &mut out);
		self.frame = start + n as u64;
		Ok(ProcessStatus::Continue)
	}

	fn deactivate(self, main: &MainThread<'a>) {
		let s = self.s;
		s.active.store(false, Ordering::Release);
		if s.apply_pending() {
			main.rescan_values(); // (a load the audio thread didn't get to)
		}
	}

	fn reset(&mut self) {
		self.s.inst.reset();
		self.clear();
	}
}

impl<'a> PluginAudioProcessorParams for Audio<'a> {
	fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
		self.apply_pending();
		self.s.gui_drain(output);
		params_in(self.s, input);
	}
}

/// the parameter values of a flush (the audio thread, or the main thread while inactive)
pub fn params_in(s: &Shared, input: &InputEvents) {
	for e in input.iter() {
		// SAFETY: the host's event header
		let h = unsafe { &*e.as_raw() };
		if h.space_id == CLAP_CORE_EVENT_SPACE_ID && h.type_ == CLAP_EVENT_PARAM_VALUE {
			// SAFETY: a parameter value event (its type checked)
			let v = unsafe { &*(h as *const clap_event_header).cast::<clap_event_param_value>() };
			s.param(v.param_id, v.value);
		}
	}
}

/// clack's audio buffers (prelude's Audio is this module's processor's name)
type Audio_<'b> = clack_plugin::process::Audio<'b>;
