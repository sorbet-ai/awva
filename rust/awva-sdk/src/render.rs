// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! An engine played offline, block by block, through awva-host as every host plays it: MIDI at
//! frames through awva-host's block driver (Blocks) into the component's own MIDI side, or the
//! voices' controls straight into the component (process_voices); then the master effects
//! (awva-fx, awva-host's) when they are on. The samples are the component's as it gives them, in
//! the floating-point mode asked for: the host's own (subnormals kept, NSC_MODE_KEEP_DENORMALS: the
//! goldens), or flushed as a plugin's process() runs.
use awva_component::abi::{NSC_BLOCK, NSC_MODE_KEEP_DENORMALS, NSC_MODE_MONO, NscGlobals, NscVoice};
use awva_host::fx::Fx;
use awva_host::{Blocks, Component, Instance};

use crate::input::TimedUmp;

/// How the instance runs
#[derive(Clone, Copy, Debug)]
pub struct Config {
	pub rate: i32,
	pub voices: i32,
	/// the control rate MIDI is taken at, Hz (0: every block; an embedded host's scan, e.g. 500)
	pub control_hz: i32,
	/// MIDI in mono (the engine's family)
	pub mono: bool,
	/// subnormals flushed, as a plugin's process() runs (else the host's own mode)
	pub ftz: bool,
	/// through the master effects (stereo)
	pub fx: bool,
}

/// An instance of an engine played offline
pub struct Render {
	pub inst: Instance,
	blocks: Blocks,
	fx: Option<Fx>,
	queued: usize,
	buf: [[f32; NSC_BLOCK]; 2],
}

impl Render {
	/// the engine's instance initialized for this; Err: why it doesn't run so
	pub fn new(c: Component, cfg: Config) -> Result<Render, String> {
		let mut inst = Instance::new_at(c, cfg.rate, cfg.voices, cfg.control_hz)
			.map_err(|why| format!("the engine {} doesn't run at {} Hz with {} voices ({why})", c.id(), cfg.rate, cfg.voices))?;
		if inst.mode(NSC_MODE_KEEP_DENORMALS, !cfg.ftz as i32) != 1 {
			return Err(format!("the engine {} has no floating-point mode (NSC_MODE_KEEP_DENORMALS)", c.id()));
		}
		if cfg.mono && inst.mode(NSC_MODE_MONO, 1) != 1 {
			return Err(format!("the engine {} has no mono (NSC_MODE_MONO)", c.id()));
		}
		let fx = match cfg.fx {
			true => Some(Fx::new(cfg.rate).ok_or_else(|| format!("the effects don't run at {} Hz", cfg.rate))?),
			false => None,
		};
		Ok(Render { inst, blocks: Blocks::new(c.desc().max_events), fx, queued: 0, buf: [[0.0; NSC_BLOCK]; 2] })
	}
	/// the output's channels: 2 through the effects, else the engine's first
	pub fn channels(&self) -> usize {
		if self.fx.is_some() { 2 } else { 1 }
	}
	/// the next block from MIDI: the events of `events` before its end (the ones not yet given,
	/// in frame order, each `offset` frames later) queued, then the block rendered, appended to out
	pub fn block_events(&mut self, events: &[TimedUmp], offset: u64, out: &mut Vec<f32>) {
		let end = self.blocks.frame() + NSC_BLOCK as u64;
		while let Some(e) = events.get(self.queued).filter(|e| e.frame + offset < end) {
			if self.blocks.push(e.frame + offset, e.w, -1).is_err() {
				break; // (the queue full: the rest wait for the next blocks, late)
			}
			self.queued += 1;
		}
		let (_, ev) = self.blocks.next_block();
		self.inst.process(ev, &mut self.buf);
		self.out(out);
	}
	/// the next block from the voices' controls (the component's process_voices), appended to out
	pub fn block_controls(&mut self, vc: &[NscVoice], g: &NscGlobals, out: &mut Vec<f32>) {
		let _ = self.blocks.next_block(); // (the instance's time, as the events' blocks count it)
		self.inst.process_voices(vc, g, &mut self.buf);
		self.out(out);
	}
	fn out(&mut self, out: &mut Vec<f32>) {
		match &mut self.fx {
			Some(fx) => {
				fx.process(&mut self.buf);
				out.extend(self.buf[0].iter().zip(&self.buf[1]).flat_map(|(&l, &r)| [l, r]));
			}
			None => out.extend_from_slice(&self.buf[0]),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engines::{LINKED, engine};
	use crate::input::at_rest;
	use awva_component::dsp::INSTRUMENT_AT_REST;

	const CFG: Config = Config { rate: 48000, voices: 10, control_hz: 0, mono: false, ftz: false, fx: false };

	fn note(frame: u64, on: bool) -> TimedUmp {
		TimedUmp { frame, w: [if on { 0x4090_3c00 } else { 0x4080_3c00 }, 0xc000_0000, 0, 0] }
	}

	#[test]
	fn midi_at_frames_plays_and_ends() {
		let mut r = Render::new(engine("sine").expect("sine").c, CFG).expect("render");
		let ev = [note(100, true), note(24000, false)];
		let mut out = Vec::new();
		for _ in 0..3000 {
			r.block_events(&ev, 0, &mut out);
		}
		assert_eq!(out.len(), 3000 * NSC_BLOCK);
		assert!(out[..100].iter().all(|&x| x == 0.0), "silent before its note");
		assert!(out[200..24000].iter().any(|&x| x != 0.0), "the note sounds");
		assert_eq!(r.inst.active_voices(), 0, "ended");
	}

	#[test]
	fn an_event_later_by_the_offset_and_the_effects_stereo() {
		let c = engine("sine").expect("sine").c;
		let (mut a, mut b) = (Render::new(c, CFG).expect("a"), Render::new(c, CFG).expect("b"));
		let (mut oa, mut ob) = (Vec::new(), Vec::new());
		for _ in 0..100 {
			a.block_events(&[note(64, true)], 0, &mut oa);
			b.block_events(&[note(0, true)], 64, &mut ob);
		}
		assert_eq!(oa, ob);
		let mut fx = Render::new(c, Config { fx: true, ..CFG }).expect("fx");
		let (vc, g) = at_rest(10);
		let mut o = Vec::new();
		fx.block_controls(&vc, &g, &mut o);
		assert_eq!((fx.channels(), o.len()), (2, 2 * NSC_BLOCK));
	}

	/// blocks of an engine from MIDI 1.0 in UMP at frames
	fn play(c: Component, events: &[(u64, u32)], blocks: usize) -> Vec<f32> {
		let ev: Vec<TimedUmp> = events.iter().map(|&(frame, w0)| TimedUmp { frame, w: [w0, 0, 0, 0] }).collect();
		let mut r = Render::new(c, CFG).expect("render");
		let mut out = Vec::new();
		for _ in 0..blocks {
			r.block_events(&ev, 0, &mut out);
		}
		out
	}

	#[test]
	fn every_engine_plays_a_midi_note() {
		for e in LINKED {
			let out = play(e.component(), &[(0, 0x2090_396e)], 9600 / NSC_BLOCK);
			assert!(out.iter().all(|x| x.is_finite()), "{}", e.name);
			assert!(out.iter().any(|x| x.abs() > 2.5e-4), "{}: it sounds", e.name);
		}
	}

	#[test]
	fn no_pedal_is_no_sustain() {
		// a note with no CC64 plays as with the pedal sent up (0)
		assert_eq!(INSTRUMENT_AT_REST.sustain, 0.0);
		let note = [(0, 0x2090_396e), (24000, 0x2080_3940)];
		for e in LINKED {
			let up = [&[(0, 0x20b0_4000)][..], &note].concat();
			assert!(play(e.component(), &note, 4500) == play(e.component(), &up, 4500), "{}", e.name);
		}
	}
}
