// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The audio thread's side of the sound: the engine instance, the MIDI setup it was given (so a new
// engine, or one reset or initialised again, hears the controller's MPE Configuration Message and
// bend range again), the master effects
// after it (awva-host's, the board's: they outlive an engine swap) and the safety chain. The live audio callback and the offline renderer both play through this one type.
use awva_host::InitError;
use awva_host::fx::{self, Fx};

use crate::instance::Instance;
use crate::safety::{Safety, SafetyResult};

#[derive(Clone, Copy)]
struct Chan {
	msb: u8,
	lsb: u8,
	/// data entry MSB, LSB, set
	range: [u8; 3],
	mcm: [u8; 3],
	range2: [u32; 2],
	mcm2: [u32; 2],
}

impl Default for Chan {
	fn default() -> Self {
		Self { msb: 127, lsb: 127, range: [0; 3], mcm: [0; 3], range2: [0; 2], mcm2: [0; 2] }
	}
}

/// the controller's MIDI setup, as it came: per channel the MPE Configuration Message and the pitch
/// bend range (MIDI 1.0 RPN 6 and 0 in UMP type 2, or MIDI 2.0 Registered Controllers)
#[derive(Clone, Default)]
pub struct MidiSetup {
	ch: [Chan; 16],
}

impl MidiSetup {
	pub fn see(&mut self, w: &[u32; 4]) {
		let mt = w[0] >> 28;
		let ch = ((w[0] >> 16) & 0x0f) as usize;
		let status = (w[0] >> 20) & 0x0f;
		if mt == 2 && status == 0xb {
			let cc = (w[0] >> 8) & 0x7f;
			let v = (w[0] & 0x7f) as u8;
			let c = &mut self.ch[ch];
			if cc == 101 {
				c.msb = v;
			} else if cc == 100 {
				c.lsb = v;
			} else if cc == 99 || cc == 98 {
				// an NRPN chosen: the data entry after it is no RPN's (the engine's decoder too)
				(c.msb, c.lsb) = (127, 127);
			} else if (cc == 6 || cc == 38) && c.msb == 0 && (c.lsb == 0 || c.lsb == 6) {
				let d = if c.lsb == 0 { &mut c.range } else { &mut c.mcm };
				d[if cc == 6 { 0 } else { 1 }] = v;
				d[2] = 1;
			}
		} else if mt == 4 && status == 0x2 {
			// a Registered Controller
			let bank = (w[0] >> 8) & 0x7f;
			let index = w[0] & 0x7f;
			if bank == 0 && (index == 0 || index == 6) {
				let c = &mut self.ch[ch];
				let d = if index == 0 { &mut c.range2 } else { &mut c.mcm2 };
				d[0] = w[0];
				d[1] = w[1];
			}
		}
	}

	/// the bend range recorded for a channel (data entry MSB, LSB; None: none)
	#[cfg(test)]
	fn range(&self, ch: usize) -> Option<[u8; 2]> {
		let r = self.ch[ch].range;
		(r[2] != 0).then_some([r[0], r[1]])
	}

	/// the setup again, into a new instance at its frame f
	pub fn replay(&self, inst: &mut Instance, f: u64) {
		for (ch, c) in self.ch.iter().enumerate() {
			for (d, lsb) in [(&c.mcm, 6u32), (&c.range, 0u32)] {
				if d[2] == 0 {
					continue;
				}
				let base = 0x20b0_0000u32 | (ch as u32) << 16;
				let seq = [
					base | 101 << 8,
					base | 100 << 8 | lsb,
					base | 6 << 8 | d[0] as u32,
					base | 38 << 8 | d[1] as u32,
					base | 101 << 8 | 127,
					base | 100 << 8 | 127,
				];
				for s in seq {
					inst.push(f, &[s, 0, 0, 0]);
				}
			}
			for p in [&c.mcm2, &c.range2] {
				if p[0] != 0 {
					inst.push(f, &[p[0], p[1], 0, 0]);
				}
			}
		}
	}
}

/// the awva contract's bound on an engine's output (2, at its scale: nominal +-1): beyond it the
/// engine is broken
pub const ENGINE_BOUND: f32 = 2.0;

pub struct Player {
	/// the audio thread's
	pub inst: Option<Box<Instance>>,
	/// the master effects, and their values (the core's, sent to the audio thread)
	pub fx: Fx,
	pub fx_values: [f32; fx::COUNT],
	pub safety: Safety,
	pub setup: MidiSetup,
	pub faults: u32,
	pub overloads: u32,
	/// a package's engine: stopped for good at its first overload
	pub strict: bool,
	/// a package engine that broke the bound: silent until the next swap
	pub stopped: bool,
}

impl Default for Player {
	fn default() -> Self {
		Player {
			inst: None,
			fx: Fx::default(),
			fx_values: fx::defaults(),
			safety: Safety::default(),
			setup: MidiSetup::default(),
			faults: 0,
			overloads: 0,
			strict: false,
			stopped: false,
		}
	}
}

impl Player {
	/// at a rate: the effects from silence (their values kept); false: a rate the effects don't
	/// run at (a component's range: no engine runs at it either), the effects as they were
	#[must_use]
	pub fn prepare(&mut self, rate: i32) -> bool {
		self.safety.prepare(rate);
		self.fx.init(rate)
	}
	// Every way the instance forgets the MIDI it was sent (a new one, a reset, an init at another rate)
	// goes through here: the controller's setup replayed into it at once.

	/// a new instance: the controller's setup replayed into it, faded in; the old one returned
	pub fn swap(&mut self, next: Option<Box<Instance>>) -> Option<Box<Instance>> {
		let old = std::mem::replace(&mut self.inst, next);
		self.stopped = false;
		self.replay();
		self.safety.fade_in(0.030);
		old
	}
	/// every note ended: the engine reset, its queue dropped, the controller's setup replayed
	pub fn panic(&mut self) {
		if let Some(i) = self.inst.as_mut() {
			i.reset();
			i.drop_events();
		}
		self.replay();
	}
	/// the engine at another rate (its sound kept), the controller's setup replayed; refused:
	/// nothing changed
	pub fn reinit(&mut self, rate: i32) -> Result<(), InitError> {
		if let Some(i) = self.inst.as_mut() {
			i.reinit(rate)?;
		}
		self.replay();
		Ok(())
	}
	fn replay(&mut self) {
		if let Some(i) = self.inst.as_mut() {
			let f = i.frame();
			self.setup.replay(i, f);
		}
	}
	/// an event at an absolute frame of the instance (in time order)
	pub fn event(&mut self, f: u64, w: &[u32; 4]) {
		self.setup.see(w);
		if let Some(i) = self.inst.as_mut() {
			i.push(f, w);
		}
	}

	// (!(x <= bound): a NaN breaks it too)
	#[allow(clippy::neg_cmp_op_on_partial_ord)]
	pub fn render(&mut self, l: &mut [f32], r: &mut [f32]) -> SafetyResult {
		match self.inst.as_mut() {
			Some(inst) if !self.stopped => {
				inst.render(l, r, &mut self.fx, &self.fx_values);
				for i in 0..l.len() {
					if !(l[i].abs() <= ENGINE_BOUND) || !(r[i].abs() <= ENGINE_BOUND) {
						l[i] = f32::NAN; // (a fault below: the block muted, the engine reset)
						self.overloads += 1;
						if self.strict {
							self.stopped = true;
						}
						break;
					}
				}
			}
			_ => {
				l.fill(0.0);
				r.fill(0.0);
			}
		}
		let res = self.safety.process(l, r);
		if res.fault {
			self.faults += 1;
			self.panic();
			self.fx.reset();
		}
		res
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// a MIDI 1.0 control change on channel 1, in UMP
	fn cc(s: &mut MidiSetup, c: u32, v: u32) {
		s.see(&[0x20b0_0000 | c << 8 | v, 0, 0, 0]);
	}

	#[test]
	fn an_nrpns_data_entry_is_no_bend_range() {
		let mut s = MidiSetup::default();
		cc(&mut s, 101, 0);
		cc(&mut s, 100, 0);
		cc(&mut s, 6, 12); // (RPN 0, the bend range: 12)
		cc(&mut s, 99, 1);
		cc(&mut s, 98, 2);
		cc(&mut s, 6, 40); // (an NRPN's data entry)
		assert_eq!(s.range(0), Some([12, 0]), "the bend range as RPN 0 set it");
	}
}
