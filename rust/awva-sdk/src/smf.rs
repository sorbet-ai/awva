// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Standard MIDI Files (format 0 and 1): the channel messages of every track, merged into one list
//! in time order, with the tempo map applied (seconds). Meta events other than tempo, and SysEx,
//! are skipped.

/// A channel message at its time
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiEvent {
	/// seconds from the start
	pub t: f64,
	pub bytes: [u8; 3],
	pub len: u8,
}

impl MidiEvent {
	/// a message (1 to 3 bytes: a status and its data) at t seconds
	pub fn new(t: f64, message: &[u8]) -> MidiEvent {
		assert!((1..=3).contains(&message.len()), "a channel message is 1 to 3 bytes");
		let mut bytes = [0; 3];
		bytes[..message.len()].copy_from_slice(message);
		MidiEvent { t, bytes, len: message.len() as u8 }
	}
	/// its bytes (1 to 3)
	pub fn message(&self) -> &[u8] {
		&self.bytes[..self.len as usize]
	}
	/// as a UMP packet, MIDI 1.0 in UMP (type 2), as a host up-converts MIDI 1.0; None for a
	/// system message (nothing to play)
	pub fn ump(&self) -> Option<u32> {
		let [s, d1, d2] = self.bytes;
		if !(0x80..0xf0).contains(&s) {
			return None;
		}
		let d1 = if self.len > 1 { d1 & 0x7f } else { 0 };
		let d2 = if self.len > 2 { d2 & 0x7f } else { 0 };
		Some(0x2000_0000 | (s as u32) << 16 | (d1 as u32) << 8 | d2 as u32)
	}
}

/// A MIDI file read
#[derive(Clone, Debug, Default)]
pub struct MidiFile {
	pub format: u16,
	pub tracks: u16,
	pub division: u16,
	pub events: Vec<MidiEvent>,
	/// the last event's time (end of track meta events included)
	pub seconds: f64,
}

struct Reader<'a> {
	d: &'a [u8],
	p: usize,
	bad: bool,
}

impl Reader<'_> {
	fn has(&self, n: usize) -> bool {
		self.p + n <= self.d.len()
	}
	fn u8(&mut self) -> u8 {
		match self.d.get(self.p) {
			Some(&b) => {
				self.p += 1;
				b
			}
			None => {
				self.bad = true;
				0
			}
		}
	}
	fn be(&mut self, n: usize) -> u32 {
		(0..n).fold(0, |v, _| v << 8 | self.u8() as u32)
	}
	fn vlq(&mut self) -> u32 {
		let mut v = 0u32;
		for _ in 0..4 {
			let b = self.u8();
			v = v << 7 | (b & 0x7f) as u32;
			if b & 0x80 == 0 {
				return v;
			}
		}
		self.bad = true;
		v
	}
}

/// an event of a track, or a tempo change (us per quarter; 0 the end of a track)
struct Timed {
	tick: u64,
	e: Option<MidiEvent>,
	tempo: u32,
}

/// the file's events; Err: why it isn't one this reads
pub fn parse(data: &[u8]) -> Result<MidiFile, String> {
	let mut r = Reader { d: data, p: 0, bad: false };
	if !r.has(14) || r.be(4) != 0x4d54_6864 {
		return Err("not a MIDI file (no MThd)".into());
	}
	let hlen = r.be(4) as usize;
	let mut f = MidiFile { format: r.be(2) as u16, tracks: r.be(2) as u16, division: r.be(2) as u16, ..Default::default() };
	r.p += hlen.saturating_sub(6);
	if f.format > 1 {
		return Err(format!("MIDI file format {} (only 0 and 1)", f.format));
	}
	// (SMPTE time, bit 15: frames a second in the high byte, ticks a frame in the low one; 0 of
	// those would make every time infinite or NaN)
	if f.division == 0 || (f.division & 0x8000 != 0 && f.division & 0xff == 0) {
		return Err("MIDI file division 0".into());
	}
	let mut ev: Vec<Timed> = Vec::new();
	for t in 1..=f.tracks as usize {
		if !r.has(8) {
			return Err(format!("MIDI file ends before track {t}"));
		}
		let (id, len) = (r.be(4), r.be(4) as usize);
		let end = r.p + len;
		if end > data.len() {
			return Err(format!("MIDI track {t} runs past the end of the file"));
		}
		if id != 0x4d54_726b {
			r.p = end; // (not "MTrk": skipped)
			continue;
		}
		let (mut tick, mut running) = (0u64, 0u8);
		while r.p < end && !r.bad {
			tick += r.vlq() as u64;
			let mut b = r.u8();
			if b == 0xff {
				let (kind, n) = (r.u8(), r.vlq());
				if kind == 0x51 && n == 3 {
					let us = r.be(3);
					ev.push(Timed { tick, e: None, tempo: us });
				} else {
					r.p += n as usize;
				}
				if kind == 0x2f {
					ev.push(Timed { tick, e: None, tempo: 0 }); // (the end of the track)
				}
				continue;
			}
			if b == 0xf0 || b == 0xf7 {
				let n = r.vlq() as usize;
				r.p += n; // (SysEx)
				continue;
			}
			let d1;
			if b & 0x80 != 0 {
				running = b;
				d1 = r.u8();
			} else {
				if running == 0 {
					return Err(format!("MIDI track {t}: data byte without a status"));
				}
				d1 = b;
				b = running;
			}
			let mut e = MidiEvent { t: 0.0, bytes: [b, d1, 0], len: 2 };
			if b & 0xf0 != 0xc0 && b & 0xf0 != 0xd0 {
				e.bytes[2] = r.u8();
				e.len = 3;
			}
			ev.push(Timed { tick, e: Some(e), tempo: 0 });
		}
		if r.bad {
			return Err(format!("MIDI track {t} is cut short"));
		}
		r.p = end;
	}
	ev.sort_by_key(|x| x.tick); // (stable: the tracks' order at a tick kept)
	// ticks to seconds: the tempo map (120 bpm until the first tempo), or SMPTE time
	let smpte = f.division & 0x8000 != 0;
	let smpte_tick = if smpte { 1.0 / ((-((f.division >> 8) as u8 as i8) as f64) * (f.division & 0xff) as f64) } else { 0.0 };
	let (mut us_per_q, mut t0, mut tick0) = (500_000.0f64, 0.0f64, 0u64);
	for x in &ev {
		let t = if smpte { x.tick as f64 * smpte_tick } else { t0 + (x.tick - tick0) as f64 * us_per_q * 1e-6 / f.division as f64 };
		f.seconds = f.seconds.max(t);
		match x.e {
			Some(e) => f.events.push(MidiEvent { t, ..e }),
			None if x.tempo != 0 => {
				t0 = t;
				tick0 = x.tick;
				us_per_q = x.tempo as f64;
			}
			None => {}
		}
	}
	Ok(f)
}

/// a format 0 file of the events, 480 ticks per quarter at 120 bpm (960 ticks a second)
pub fn write(events: &[MidiEvent]) -> Vec<u8> {
	let mut trk = Vec::new();
	let vlq = |trk: &mut Vec<u8>, mut v: u32| {
		let mut b = vec![(v & 0x7f) as u8];
		while {
			v >>= 7;
			v != 0
		} {
			b.push(0x80 | (v & 0x7f) as u8);
		}
		trk.extend(b.iter().rev());
	};
	let mut last = 0u64;
	for e in events {
		let tick = (e.t.max(0.0) * 960.0).round() as u64;
		vlq(&mut trk, tick.saturating_sub(last) as u32);
		last = last.max(tick);
		trk.extend_from_slice(e.message());
	}
	vlq(&mut trk, 0);
	trk.extend_from_slice(&[0xff, 0x2f, 0x00]);
	let mut out = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk".to_vec();
	out.extend_from_slice(&(trk.len() as u32).to_be_bytes());
	out.extend(trk);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_file_written_reads_back_in_time_order() {
		let e = [
			MidiEvent::new(0.0, &[0x90, 60, 100]),
			MidiEvent::new(0.25, &[0xd0, 90]),
			MidiEvent::new(0.5, &[0x80, 60, 0]),
			MidiEvent::new(1.0, &[0xb0, 64, 127]),
		];
		let f = parse(&write(&e)).expect("read");
		assert_eq!((f.format, f.tracks, f.division), (0, 1, 480));
		assert_eq!(f.events, e);
		assert_eq!(f.seconds, 1.0);
	}

	#[test]
	fn running_status_tempo_and_two_tracks() {
		// format 1: track 1 a tempo of 1 s a quarter at tick 0; track 2 two notes by running status
		let mut d = b"MThd\0\0\0\x06\0\x01\0\x02\0\x60".to_vec();
		let t1 = [0x00, 0xff, 0x51, 0x03, 0x0f, 0x42, 0x40, 0x00, 0xff, 0x2f, 0x00];
		d.extend_from_slice(b"MTrk");
		d.extend_from_slice(&(t1.len() as u32).to_be_bytes());
		d.extend_from_slice(&t1);
		let t2 = [0x60, 0x90, 60, 100, 0x60, 62, 90, 0x00, 0xff, 0x2f, 0x00];
		d.extend_from_slice(b"MTrk");
		d.extend_from_slice(&(t2.len() as u32).to_be_bytes());
		d.extend_from_slice(&t2);
		let f = parse(&d).expect("read");
		assert_eq!(f.events, [MidiEvent::new(1.0, &[0x90, 60, 100]), MidiEvent::new(2.0, &[0x90, 62, 90])]);
		assert_eq!(f.seconds, 2.0);
	}

	/// a format 0 file of one track (the end of track after it) at a division
	fn file(division: [u8; 2], track: &[u8]) -> Vec<u8> {
		let mut d = b"MThd\0\0\0\x06\0\0\0\x01".to_vec();
		d.extend_from_slice(&division);
		d.extend_from_slice(b"MTrk");
		d.extend_from_slice(&(track.len() as u32 + 4).to_be_bytes());
		d.extend_from_slice(track);
		d.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
		d
	}

	#[test]
	fn a_tempo_change_inside_a_track() {
		// 480 ticks a quarter at 120 bpm (0.5 s); at 480 ticks 60 bpm: the next 480 ticks take 1 s,
		// and a Note On of velocity 0 by running status
		let f = parse(&file([0x01, 0xe0], &[0x00, 0x90, 60, 100, 0x83, 0x60, 0xff, 0x51, 0x03, 0x0f, 0x42, 0x40, 0x83, 0x60, 60, 0]))
			.expect("read");
		assert_eq!(f.events, [MidiEvent::new(0.0, &[0x90, 60, 100]), MidiEvent::new(1.5, &[0x90, 60, 0])]);
	}

	#[test]
	fn smpte_time_and_0_ticks_a_frame_refused() {
		// 25 fps x 40 ticks: 200 ticks are 0.2 s; 0 ticks a frame would make every time NaN or infinite
		let track = [0x00, 0x90, 60, 100, 0x81, 0x48, 0x80, 60, 0];
		let f = parse(&file([0xe7, 40], &track)).expect("read"); // (-25: 25 fps)
		assert_eq!(f.events.iter().map(|e| e.t).collect::<Vec<_>>(), [0.0, 0.2]);
		assert_eq!(parse(&file([0xe7, 0], &track)).unwrap_err(), "MIDI file division 0");
	}

	#[test]
	fn what_it_refuses() {
		assert_eq!(parse(b"RIFF").unwrap_err(), "not a MIDI file (no MThd)");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\x02\0\x01\x01\xe0").unwrap_err(), "MIDI file format 2 (only 0 and 1)");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\0\0\x01\0\0").unwrap_err(), "MIDI file division 0");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0").unwrap_err(), "MIDI file ends before track 1");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x09\0").unwrap_err(), "MIDI track 1 runs past the end of the file");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x02\0\x3c").unwrap_err(), "MIDI track 1: data byte without a status");
		assert_eq!(parse(b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x02\0\x90").unwrap_err(), "MIDI track 1 is cut short");
	}

	#[test]
	fn as_ump() {
		assert_eq!(MidiEvent::new(0.0, &[0x93, 60, 0x80 | 100]).ump(), Some(0x2093_3c64));
		assert_eq!(MidiEvent::new(0.0, &[0xd2, 90]).ump(), Some(0x20d2_5a00));
		assert_eq!(MidiEvent::new(0.0, &[0xf8]).ump(), None);
	}
}
