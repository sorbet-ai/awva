// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// MIDI in on ioquay (core/third_party/ioquay): every input the system has, as UMP. A MIDI 1.0
// input's channel messages arrive as MIDI 1.0 in UMP (type 2), which the component up-converts (MPE
// included) exactly as the plugins' MIDI dialect does; a MIDI 2.0 input's (Windows MIDI Services,
// CoreMIDI's protocol 2.0 sources) as its own UMP. Where ioquay lists two views of one port (a MIDI
// 2.0 endpoint and the WinMM port Windows MIDI Services makes for it), the MIDI 2.0 one is listed and
// opened. Every port is opened unless the user turned it off; a port another app holds (WinMM
// without Windows MIDI Services is single-client) is listed as busy, with what to do.
use std::collections::BTreeSet;
use std::ffi::{CString, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use ioquay_sys as ioq;

use crate::info::{MidiPortInfo, PortState};
use awva_host::ump;

/// ioquay's device slots (IOQ_MIDI_MAX)
const IOQ_SLOTS: usize = ioq::IOQ_MIDI_MAX as usize;

/// the app's input slots (each its own ring to the audio thread)
pub const SLOTS: usize = 16;

/// one UMP packet from slot s, at its time (each slot's calls come from one thread at a time)
/// None marks the end of this port's ownership of the slot.
pub type Sink = Box<dyn Fn(usize, Option<(&[u32], u64)>) + Send + Sync>;

struct Shared {
	sink: Sink,
	/// ioquay's slot (0..63) to one of the app's SLOTS, -1 none
	slot: [AtomicI32; IOQ_SLOTS],
}

pub struct MidiIn {
	shared: Option<Box<Shared>>,
	started: bool,
	disabled: BTreeSet<String>,
	legacy_names: BTreeSet<String>,
	listed: Mutex<Vec<MidiPortInfo>>,
}

impl Default for MidiIn {
	fn default() -> Self {
		Self { shared: None, started: false, disabled: BTreeSet::new(), legacy_names: BTreeSet::new(), listed: Mutex::new(Vec::new()) }
	}
}

impl Drop for MidiIn {
	fn drop(&mut self) {
		self.stop();
	}
}

/// the MIDI driver's thread: each UMP packet to the sink, with its input's slot and time
unsafe extern "C" fn ump(user: *mut c_void, words: *const u32, n: i32) -> i32 {
	// SAFETY: user is the Shared the sinks were set with (cleared before it is freed); n words
	let sh = unsafe { &*(user as *const Shared) };
	let (mut from, mut t_us) = (-1i32, 0i64);
	// SAFETY: inside a sink call
	if unsafe { ioq::ioq_midi_current(&mut from, &mut t_us) } == 0 || from < 0 || from as usize >= IOQ_SLOTS {
		return 0;
	}
	let slot = sh.slot[from as usize].load(Ordering::Acquire);
	if slot < 0 {
		return 0;
	}
	let ns = t_us as u64 * 1000;
	// SAFETY: n words
	let w = unsafe { std::slice::from_raw_parts(words, n.max(0) as usize) };
	let mut i = 0;
	while i < w.len() {
		let len = ump::words(w[i]);
		if i + len > w.len() {
			break;
		}
		(sh.sink)(slot as usize, Some((&w[i..i + len], ns)));
		i += len;
	}
	n
}

impl MidiIn {
	pub fn set_disabled(&mut self, ids: BTreeSet<String>, names: BTreeSet<String>) {
		self.disabled = ids;
		self.legacy_names = names;
	}
	pub fn disabled(&self) -> (&BTreeSet<String>, &BTreeSet<String>) {
		(&self.disabled, &self.legacy_names)
	}
	pub fn enable(&mut self, id: &str, on: bool) {
		if on {
			self.disabled.remove(id);
		} else {
			self.disabled.insert(id.into());
		}
		self.refresh();
	}

	pub fn start(&mut self, sink: Sink) {
		let sh = Box::new(Shared { sink, slot: std::array::from_fn(|_| AtomicI32::new(-1)) });
		let name = CString::new("awva").expect("no NUL");
		// SAFETY: ioquay's MIDI set up, the sink given the Shared (kept until stop())
		unsafe {
			self.started = ioq::ioq_midi_init(name.as_ptr()) == ioq::IOQ_OK;
			ioq::ioq_midi_set_sinks(None, Some(ump), (&*sh as *const Shared).cast_mut().cast());
		}
		self.shared = Some(sh);
		self.refresh();
	}

	pub fn stop(&mut self) {
		if self.shared.is_none() {
			return;
		}
		// SAFETY: the sinks cleared (returns when no sink call runs), every input closed
		unsafe {
			ioq::ioq_midi_set_sinks(None, None, std::ptr::null_mut());
			if self.started {
				ioq::ioq_midi_close_all();
			}
		}
		if let Some(sh) = &self.shared {
			for s in &sh.slot {
				s.store(-1, Ordering::Release);
			}
		}
		self.listed.lock().unwrap_or_else(|e| e.into_inner()).clear();
		self.started = false;
		self.shared = None;
	}

	/// the OS's ports again: new ones opened (unless turned off), gone ones closed
	pub fn refresh(&mut self) {
		if !self.started {
			return;
		}
		let mut all = Vec::new();
		// SAFETY: plain queries of ioquay's MIDI list
		unsafe {
			ioq::ioq_midi_refresh();
			for i in 0..ioq::ioq_midi_count() {
				let mut d = ioq::ioq_midi_device::default();
				if ioq::ioq_midi_get(i, &mut d) == ioq::IOQ_OK && d.is_virtual == 0 {
					all.push(d);
				}
			}
		}
		// one view of each port: a MIDI 2.0 endpoint stands for the MIDI 1.0 ports linked to it
		let ump_links: BTreeSet<String> = all.iter().filter(|d| d.protocol == 2 && d.link[0] != 0).map(|d| ioq::text(&d.link)).collect();
		let mut listed = Vec::new();
		let mut migrated = BTreeSet::new();
		for d in &all {
			let id = CString::new(ioq::text(&d.id)).unwrap_or_default();
			let shadow = d.protocol == 1 && d.link[0] != 0 && ump_links.contains(&ioq::text(&d.link));
			if d.open == 0 {
				// A refresh can close an old input and immediately list its
				// replacement under the same ID. End the old slot first.
				self.release(d.slot);
			}
			if d.present == 0 || shadow {
				if d.present == 0 || d.open != 0 {
					// SAFETY: a known id
					unsafe { ioq::ioq_midi_close(id.as_ptr()) };
					self.release(d.slot);
				}
				continue;
			}
			let mut p = MidiPortInfo { id: ioq::text(&d.id), name: ioq::text(&d.name), ..Default::default() };
			if self.legacy_names.contains(&p.name) {
				self.disabled.insert(p.id.clone());
				migrated.insert(p.name.clone());
			}
			p.enabled = !self.disabled.contains(&p.id);
			if !p.enabled {
				if d.open != 0 {
					// SAFETY: a known id
					unsafe { ioq::ioq_midi_close(id.as_ptr()) };
				}
				self.release(d.slot);
				p.state = PortState::Closed;
			} else if d.open != 0 {
				p.state = PortState::Open;
			} else if !self.take(d.slot) {
				p.state = PortState::Failed;
				p.message = "too many MIDI ports open".into();
			} else {
				// SAFETY: a known id
				let r = unsafe { ioq::ioq_midi_open(id.as_ptr()) };
				if r == ioq::IOQ_OK {
					p.state = PortState::Open;
				} else {
					self.release(d.slot);
					if r == ioq::IOQ_ERR_MIDI_IN_USE {
						p.state = PortState::Busy;
						p.message =
							"another app has this port open; close it there (or install Windows MIDI Services, which lets apps share ports)".into();
					} else {
						p.state = PortState::Failed;
						p.message = format!("the port can't be opened ({})", if d.os_error != 0 { d.os_error } else { r });
					}
				}
			}
			listed.push(p);
		}
		self.legacy_names.retain(|n| !migrated.contains(n));
		let mut names = BTreeSet::new();
		let mut duplicates = BTreeSet::new();
		for p in &listed {
			if !names.insert(p.name.clone()) {
				duplicates.insert(p.name.clone());
			}
		}
		for p in &mut listed {
			if duplicates.contains(&p.name) {
				p.name = format!("{} ({})", p.name, p.id);
			}
		}
		*self.listed.lock().unwrap_or_else(|e| e.into_inner()) = listed;
	}

	pub fn ports(&self) -> Vec<MidiPortInfo> {
		self.listed.lock().unwrap_or_else(|e| e.into_inner()).clone()
	}

	/// ioquay's slot (0..63) to one of the app's SLOTS (the UI thread, while the input is closed)
	fn take(&self, ioq_slot: i32) -> bool {
		let Some(sh) = &self.shared else { return false };
		let Ok(i) = usize::try_from(ioq_slot) else { return false };
		if i >= IOQ_SLOTS {
			return false;
		}
		if sh.slot[i].load(Ordering::Acquire) >= 0 {
			return true;
		}
		let mut used = [false; SLOTS];
		for s in &sh.slot {
			if let Ok(k) = usize::try_from(s.load(Ordering::Acquire)) {
				used[k] = true;
			}
		}
		match used.iter().position(|u| !u) {
			Some(s) => {
				sh.slot[i].store(s as i32, Ordering::Release);
				true
			}
			None => false,
		}
	}
	fn release(&self, ioq_slot: i32) {
		if let (Some(sh), Ok(i)) = (&self.shared, usize::try_from(ioq_slot))
			&& i < IOQ_SLOTS
			&& let Ok(slot) = usize::try_from(sh.slot[i].swap(-1, Ordering::AcqRel))
		{
			(sh.sink)(slot, None);
		}
	}
}

/// Keys held by each input (one bit per port, plus the UI injection ring).
/// The decoder merges MIDI groups and has one gate per channel and key.
pub(crate) struct Held {
	keys: [u32; 16 * 128],
	pedals: [u32; SLOTS + 1],
}

impl Default for Held {
	fn default() -> Self {
		Self { keys: [0; 16 * 128], pedals: [0; SLOTS + 1] }
	}
}

impl Held {
	fn pedal(&self) -> u32 {
		self.pedals.iter().copied().max().unwrap_or_default()
	}

	/// Merge releases and the global sustain control. A release from one
	/// keyboard must not silence another keyboard holding the same key.
	pub fn accept(&mut self, slot: usize, w: &mut [u32; 4]) -> bool {
		let mt = w[0] >> 28;
		if mt != 2 && mt != 4 {
			return true;
		}
		let channel = (w[0] >> 16) as usize & 15;
		let key = (w[0] >> 8) as usize & 127;
		let op = w[0] >> 20 & 15;
		let owners = &mut self.keys[channel * 128 + key];
		let bit = 1 << slot;
		if op == 8 || (mt == 2 && op == 9 && w[0] & 127 == 0) {
			*owners &= !bit;
			return *owners == 0;
		}
		if op == 9 {
			*owners |= bit;
		} else if op == 11 && key == 64 {
			let value = if mt == 2 { (((w[0] & 127) as u64 * u32::MAX as u64) / 127) as u32 } else { w[1] };
			self.pedals[slot] = value;
			let merged = self.pedal();
			if merged != value {
				*w = ump::control_change(channel as u8, 64, merged);
			}
		}
		true
	}

	/// Release the closing input's last contributions, in the same ordered
	/// stream as its Note Ons (some can still be waiting in the player).
	pub fn close(&mut self, slot: usize, mut send: impl FnMut([u32; 4])) {
		let bit = 1 << slot;
		for (key, owners) in self.keys.iter_mut().enumerate() {
			if *owners == bit {
				send(ump::note_off((key / 128) as u8, (key % 128) as u8, 0));
			}
			*owners &= !bit;
		}
		let old = self.pedal();
		self.pedals[slot] = 0;
		if self.pedal() != old {
			send(ump::control_change(0, 64, self.pedal()));
		}
	}
}

/// MIDI 1.0 bytes (whole messages) as MIDI 1.0 in UMP (type 2); system messages skipped
pub(crate) fn midi1_to_ump(bytes: &[u8]) -> Vec<u32> {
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn same_name_ports_toggle_and_restore_by_id_after_reordering() {
		// ioquay's fake enumeration works without opening a system MIDI service.
		let mut ports = [ioq::ioq_test_midi_port::default(); 2];
		for (p, id) in ports.iter_mut().zip(["id-A", "id-B"]) {
			ioq::set_text(&mut p.name, "Keys");
			ioq::set_text(&mut p.id, id);
			ioq::set_text(&mut p.key, id);
		}
		let start = |ports: &[ioq::ioq_test_midi_port], ids: BTreeSet<String>, names: BTreeSet<String>| {
			// SAFETY: the test enumerator copies this slice.
			unsafe { ioq::ioq_test_midi_system(ports.as_ptr(), ports.len() as i32) };
			let mut m = MidiIn {
				started: true,
				shared: Some(Box::new(Shared { slot: std::array::from_fn(|_| AtomicI32::new(-1)), sink: Box::new(|_, _| {}) })),
				disabled: ids,
				legacy_names: names,
				listed: Mutex::default(),
			};
			m.refresh();
			m
		};
		let mut a = start(&ports, BTreeSet::new(), BTreeSet::from(["Keys".into()]));
		assert!(a.ports().iter().all(|p| !p.enabled));
		a.enable("id-B", true);
		assert_ne!(a.ports()[0].name, a.ports()[1].name);
		let (ids, names) = a.disabled();
		assert_eq!(*ids, BTreeSet::from(["id-A".into()]));
		assert!(names.is_empty());
		let ids = ids.clone();
		drop(a);
		ports.reverse();
		let b = start(&ports, ids, BTreeSet::new());
		assert_eq!(b.ports().len(), 2);
		for p in b.ports() {
			assert_eq!(p.enabled, p.id == "id-B");
			assert_eq!(p.state == PortState::Open, p.enabled);
		}
		drop(b);
		// SAFETY: n < 0 returns to system enumeration without accessing a slice.
		unsafe { ioq::ioq_test_midi_system(std::ptr::null(), -1) };
	}

	#[test]
	fn closing_a_port_releases_only_its_own_keys_and_pedal() {
		let mut h = Held::default();
		assert!(h.accept(0, &mut ump::midi1(0x91, 60, 100)));
		assert!(h.accept(0, &mut ump::midi1(0x92, 60, 100)));
		assert!(h.accept(1, &mut ump::note_on(1, 60, 50000)));
		assert!(h.accept(1, &mut ump::control_change(0, 64, 12345)));
		assert!(h.accept(0, &mut ump::midi1(0xb0, 64, 127)));
		let mut out = Vec::new();
		h.close(0, |w| out.push(w));
		assert_eq!(out, [ump::note_off(2, 60, 0), ump::control_change(0, 64, 12345)]);
		assert!(!h.accept(0, &mut ump::midi1(0x91, 60, 0)));
		assert!(h.accept(1, &mut ump::note_off(1, 60, 0)));
		out.clear();
		h.close(1, |w| out.push(w));
		assert_eq!(out, [ump::control_change(0, 64, 0)]);
	}

	#[test]
	fn midi1_bytes_to_ump() {
		let b = [0x91, 60, 100, 0xd1, 50, 0xf8, 0xe1, 0x00, 0x40, 0xf0, 1, 2, 3, 0xf7, 0xb1, 74, 64];
		assert_eq!(midi1_to_ump(&b), [0x2091_3c64, 0x20d1_3200, 0x20e1_0040, 0x20b1_4a40]);
	}
}
