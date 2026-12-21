// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! MIDI into an instance as a host plays it: UMP events at absolute frames through Blocks, at any
//! buffer size, into the component's own MIDI side.
use awva_host::{Blocks, Component, Instance};

/// an event: its absolute frame, its UMP words, the host's note id (-1: none)
type Event = (u64, [u32; 4], i32);

/// A va instance and its blocks
struct Host {
	inst: Instance,
	blocks: Blocks,
}

impl Host {
	/// at a rate with 10 voices, MIDI taken at control_hz (0: every block)
	fn new(rate: i32, control_hz: i32) -> Host {
		let c = Component::new(&awva_va::awva_va_full).expect("va");
		let inst = Instance::new_at(c, rate, 10, control_hz).expect("va takes the rate");
		Host { inst, blocks: Blocks::new(c.desc().max_events) }
	}
	/// the next n frames (left), the events given before them
	fn play(&mut self, events: &[Event], n: usize) -> Vec<f32> {
		for &(frame, w, id) in events {
			self.blocks.push(frame, w, id).expect("room");
		}
		let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
		let inst = &mut self.inst;
		self.blocks.play(&mut l, &mut r, |_, _, ev, out| inst.process(ev, out));
		assert_eq!(l, r, "va is mono: both channels the same");
		l
	}
}

fn peak(x: &[f32]) -> f32 {
	x.iter().fold(0.0, |p, v| p.max(v.abs()))
}

const ON: [u32; 4] = [0x2090_3c64, 0, 0, 0]; // (MIDI 1.0 in UMP: note 60, velocity 100)
const OFF: [u32; 4] = [0x2080_3c40, 0, 0, 0];

/// frames of a note on at 0 and off at `off`, in buffers of the given sizes (cycled), each buffer's
/// events given before it, as a plugin host gives them
fn note_in_buffers(rate: i32, control_hz: i32, sizes: &[usize], off: u64, frames: usize) -> Vec<f32> {
	let mut h = Host::new(rate, control_hz);
	let mut events: Vec<Event> = vec![(0, ON, -1), (off, OFF, -1)];
	let mut out = Vec::with_capacity(frames);
	for &n in sizes.iter().cycle() {
		let n = n.min(frames - out.len());
		let end = (out.len() + n) as u64;
		let due: Vec<Event> = events.iter().copied().filter(|e| e.0 < end).collect();
		events.retain(|e| e.0 >= end);
		out.extend(h.play(&due, n));
		if out.len() == frames {
			return out;
		}
	}
	unreachable!()
}

#[test]
fn a_note_sounds_and_ends_and_the_buffer_size_makes_no_difference() {
	// The Note Off at 24250, in block 757 (frames 24224 .. 24255): in buffers of 40 that block is
	// rendered in the buffer before the Note Off's, so it comes late, to block 758. At 44.1 kHz and
	// 500 Hz a control step is at 24255: the Note Off's own, run before block 758 either way (taken
	// at block 758's start it would wait for the step at 24344).
	let off = 24250;
	for (rate, hz) in [(48000, 0), (44100, 500)] {
		let frames = rate as usize * 3;
		let a = note_in_buffers(rate, hz, &[32], off, frames);
		assert!(peak(&a) > 0.0025, "{rate} Hz: it sounds");
		assert!(peak(&a[rate as usize * 5 / 2..]) < 2.5e-4, "{rate} Hz: it ends");
		for sizes in [&[1, 7, 64, 333, 13][..], &[40], &[4096], &[frames]] {
			assert!(note_in_buffers(rate, hz, sizes, off, frames) == a, "{rate} Hz, {hz} Hz control, buffers of {sizes:?}");
		}
	}
}

#[test]
fn midi_goes_in_at_the_first_control_step_at_or_after_its_frame() {
	// a note at frame 100 is the note given at the next step: frame 128 at every block, 192 at
	// 500 Hz (every 96 frames)
	for (hz, step) in [(0, 128), (500, 192)] {
		let (mut a, mut b) = (Host::new(48000, hz), Host::new(48000, hz));
		let mut la = a.play(&[(100, ON, -1)], 1000);
		la.extend(a.play(&[], 1000));
		let mut lb = b.play(&[], step);
		lb.extend(b.play(&[(step as u64, ON, -1)], 2000 - step));
		assert!(la == lb, "{hz} Hz");
		assert!(peak(&la) > 2.5e-4, "{hz} Hz: it sounds");
	}
}

#[test]
fn midi_2_plays_as_its_midi_1_counterpart_and_a_notes_id_comes_back_when_it_has_ended() {
	let (mut a, mut b) = (Host::new(48000, 0), Host::new(48000, 0));
	let la = a.play(&[(0, [0x2090_3c7f, 0, 0, 0], 7)], 4800);
	let lb = b.play(&[(0, [0x4090_3c00, 0xffff_0000, 0, 0], 7)], 4800); // (velocity 1.0: MIDI 1.0's 127)
	assert!(la == lb);
	let mut ids = [0i32; 4];
	assert_eq!(a.inst.ended(&mut ids), 0, "held");
	a.blocks.push(4800, OFF, -1).expect("room");
	let ended = (0..320).find_map(|_| {
		// (buffers of 0.1 s, up to 32 s: past va's 30 s tail)
		a.play(&[], 4800);
		let n = a.inst.ended(&mut ids);
		(n > 0).then(|| ids[..n].to_vec())
	});
	assert_eq!(ended, Some(vec![7]));
}

/// (final awva-rest 11) a component whose ended() fills the list forever, or answers more than it
/// was given room for: the host takes no more than the list, and no more ids than a process() can
/// end, so the audio thread neither panics nor hangs
#[test]
fn a_component_that_answers_ended_wrongly_neither_panics_nor_hangs_the_host() {
	use awva_component::abi::NscComponent;
	unsafe extern "C" fn always_full(_: *mut std::ffi::c_void, ids: *mut i32, max: i32) -> i32 {
		// SAFETY: max places (nsc.h)
		unsafe { std::slice::from_raw_parts_mut(ids, max as usize).fill(7) };
		max
	}
	unsafe extern "C" fn too_many(_: *mut std::ffi::c_void, _: *mut i32, max: i32) -> i32 {
		max + 100
	}
	for bad in [always_full as unsafe extern "C" fn(_, _, _) -> _, too_many] {
		let table: &'static NscComponent = Box::leak(Box::new(NscComponent { ended: bad, ..awva_va::awva_va_full }));
		let c = Component::new(table).expect("va's descriptor");
		let mut inst = Instance::new(c, 48000, 10).expect("va");
		let mut ids = [0i32; 4];
		assert!(inst.ended(&mut ids) <= ids.len());
		let mut n = 0usize;
		inst.ended_all(|_| n += 1);
		let d = c.desc();
		assert!(n <= 2 * d.max_events as usize + d.max_note_ids as usize + 32, "{n} ids");
	}
}
