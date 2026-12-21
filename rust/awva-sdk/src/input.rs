// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! What plays an engine offline: its controls, block by block (a controls file: a scripted
//! performance, a key stream, an embedded host's capture), or MIDI at frames (a UMP file, a
//! Standard MIDI File), which the component's own MIDI side takes. Each says what it is and where it
//! came from (describe()), for a log.
use std::path::Path;

use awva_component::abi::{NSC_BLOCK, NscGlobals, NscVoice};
use awva_component::dsp::{INSTRUMENT_AT_REST, NOTE_AT_REST};
use awva_component::shim::FullMidi;

use crate::files::identity;
use crate::smf;

/// the voices of a controls file
pub const CTL_VOICES: usize = 10;
/// a block of a controls file, floats: CTL_VOICES x (pitch, pressure, pressure_rate, timbre,
/// starts: the voice's notes started, a whole number), then the instrument's (sustain, accel_g,
/// spin x 3)
pub const CTL_WIDTH: usize = CTL_VOICES * 5 + 5;

/// Controls, block by block (the controls file: float32, CTL_WIDTH a block)
pub struct Controls {
	pub blocks: Vec<[f32; CTL_WIDTH]>,
}

impl Controls {
	pub fn read(path: &Path) -> Result<Controls, String> {
		let b = std::fs::read(path).map_err(|_| format!("cannot read the controls file {}", path.display()))?;
		if b.is_empty() || b.len() % (4 * CTL_WIDTH) != 0 {
			return Err(format!("the controls file {} is not whole blocks of {CTL_WIDTH} floats", path.display()));
		}
		let floats = b.as_chunks::<4>().0;
		let blocks = floats.as_chunks::<CTL_WIDTH>().0.iter().map(|c| c.map(f32::from_le_bytes)).collect();
		Ok(Controls { blocks })
	}
	/// block b's controls into the first voices of vc (at most CTL_VOICES) and g; past the end
	/// nothing changes (the controls hold)
	pub fn block(&self, b: usize, vc: &mut [NscVoice], g: &mut NscGlobals) {
		let Some(c) = self.blocks.get(b) else { return };
		for (v, x) in vc.iter_mut().take(CTL_VOICES).enumerate() {
			let c = &c[5 * v..5 * v + 5];
			x.pitch = c[0];
			x.pressure = c[1];
			x.pressure_rate = if c[1] > 0.0 || c[2] < 0.0 { c[2] } else { 0.0 }; // (released: never positive)
			x.timbre = c[3];
			x.gate = (c[1] > 0.0) as u8;
			x.starts = c[4] as u32;
		}
		let gg = &c[5 * CTL_VOICES..];
		*g = NscGlobals { sustain: gg[0], motion: awva_component::dsp::Motion { accel_g: gg[1], spin: [gg[2], gg[3], gg[4]] } };
	}
	/// a block's floats of these controls (the voices past vc at rest)
	pub fn record(vc: &[NscVoice], g: &NscGlobals) -> [f32; CTL_WIDTH] {
		let mut r = [0.0; CTL_WIDTH];
		for v in 0..CTL_VOICES {
			let c = vc.get(v).copied().unwrap_or(NOTE_AT_REST);
			// (starts as a float: whole numbers to 2^24, past any performance's notes)
			r[5 * v..5 * v + 5].copy_from_slice(&[c.pitch, c.pressure, c.pressure_rate, c.timbre, c.starts as f32]);
		}
		r[5 * CTL_VOICES..].copy_from_slice(&[g.sustain, g.motion.accel_g, g.motion.spin[0], g.motion.spin[1], g.motion.spin[2]]);
		r
	}
	pub fn write(path: &Path, blocks: &[[f32; CTL_WIDTH]]) -> std::io::Result<()> {
		std::fs::write(path, blocks.iter().flatten().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())
	}
}

/// A UMP packet at a frame (awva-host's: the hosts' offline renders take the same)
pub use awva_host::TimedUmp;

/// A UMP file: one packet a line, "<frame> <word> [<word> ...]" (a decimal frame, hex words),
/// '#' starts a comment; frames in order
pub fn read_ump(path: &Path) -> Result<Vec<TimedUmp>, String> {
	let text = std::fs::read_to_string(path).map_err(|_| format!("cannot read the UMP file {}", path.display()))?;
	let mut p: Vec<TimedUmp> = Vec::new();
	for (n, line) in text.lines().enumerate() {
		let line = line.split('#').next().unwrap_or("");
		let mut f = line.split_whitespace();
		let Some(frame) = f.next() else { continue }; // (an empty line, a comment)
		let bad = || format!("{}:{}: not \"<frame> <word> ...\" in frame order", path.display(), n + 1);
		let frame: u64 = frame.parse().map_err(|_| bad())?;
		let words: Vec<u32> = f.take(4).map(|w| u32::from_str_radix(w, 16)).collect::<Result<_, _>>().map_err(|_| bad())?;
		if words.is_empty() || p.last().is_some_and(|l| frame < l.frame) {
			return Err(bad());
		}
		let mut w = [0; 4];
		w[..words.len()].copy_from_slice(&words);
		p.push(TimedUmp { frame, w });
	}
	if p.is_empty() {
		return Err(format!("no packets in {}", path.display()));
	}
	Ok(p)
}

/// a MIDI file's channel messages as UMP (MIDI 1.0 in UMP) at their frames (the nearest), at a rate
pub fn midi_events(f: &smf::MidiFile, rate: i32) -> Vec<TimedUmp> {
	f.events
		.iter()
		.filter_map(|e| {
			let frame = if e.t <= 0.0 { 0 } else { (e.t * rate as f64).round() as u64 };
			e.ump().map(|w0| TimedUmp { frame, w: [w0, 0, 0, 0] })
		})
		.collect()
}

/// An input of a render
pub enum Input {
	Controls(Controls),
	/// MIDI at frames, for the component's MIDI side
	Events(Vec<TimedUmp>),
}

/// An input read, with what it is (for a log) and its own length
pub struct Source {
	pub input: Input,
	pub describe: String,
	/// its own length, seconds (a MIDI or UMP file's last event and 2 s; a controls file's blocks)
	pub seconds: f64,
	/// "ctl", "ump" or "midi"
	pub kind: &'static str,
}

impl Source {
	pub fn controls(path: &Path, rate: i32) -> Result<Source, String> {
		let c = Controls::read(path)?;
		let n = c.blocks.len();
		Ok(Source {
			describe: format!("controls file {}: {n} blocks", identity(path)),
			seconds: n as f64 * NSC_BLOCK as f64 / rate as f64,
			input: Input::Controls(c),
			kind: "ctl",
		})
	}
	pub fn ump(path: &Path, rate: i32, mono: bool) -> Result<Source, String> {
		let p = read_ump(path)?;
		let last = p.last().map_or(0, |e| e.frame) as f64 / rate as f64;
		Ok(Source {
			describe: format!("UMP file {}: {} packets, {last:.1} s{}", identity(path), p.len(), if mono { ", mono" } else { "" }),
			seconds: last + 2.0,
			input: Input::Events(p),
			kind: "ump",
		})
	}
	pub fn midi(path: &Path, rate: i32, mono: bool) -> Result<Source, String> {
		let bytes = std::fs::read(path).map_err(|_| format!("cannot open {}", path.display()))?;
		let f = smf::parse(&bytes).map_err(|e| format!("{e} ({})", path.display()))?;
		if f.events.is_empty() {
			return Err(format!("no channel messages in {}", path.display()));
		}
		Ok(Source {
			describe: format!(
				"MIDI file {}: format {}, {} tracks, {} channel messages, {:.1} s{}",
				identity(path),
				f.format,
				f.tracks,
				f.events.len(),
				f.seconds,
				if mono { ", mono" } else { "" }
			),
			seconds: f.seconds + 2.0,
			input: Input::Events(midi_events(&f, rate)),
			kind: "midi",
		})
	}
}

/// awva's MIDI side alone (every PC component's: awva-component's TimedMidi) at a rate, a control
/// rate and voices: what a host that gives a component its voices plays MIDI with
pub fn midi_side(rate: i32, control_hz: i32, voices: i32) -> Box<FullMidi> {
	// SAFETY: plain data, valid zero-filled (as a component's state region holds it, shim.rs)
	let mut m: Box<FullMidi> = unsafe { Box::new_zeroed().assume_init() };
	m.init(rate, control_hz, voices);
	m
}

/// every voice at rest and the instrument at rest: where controls start
pub fn at_rest(voices: usize) -> (Vec<NscVoice>, NscGlobals) {
	(vec![NOTE_AT_REST; voices], INSTRUMENT_AT_REST)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("awva-sdk-input-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("temp");
		let p = dir.join(name);
		std::fs::write(&p, bytes).expect("write");
		p
	}

	#[test]
	fn controls_round_trip_and_hold_past_their_end() {
		let (mut vc, mut g) = at_rest(10);
		vc[3] = NscVoice { pitch: 62.5, pressure: 0.25, pressure_rate: 3.0, timbre: -0.5, starts: 7, ..NOTE_AT_REST };
		g.sustain = 1.0;
		g.motion.spin = [0.1, 0.2, 0.3];
		let rec = Controls::record(&vc, &g);
		let p = temp("c.ctl", &[]);
		Controls::write(&p, &[rec, rec]).expect("write");
		let c = Controls::read(&p).expect("read");
		assert_eq!(c.blocks.len(), 2);
		let (mut wa, mut ga) = at_rest(10);
		c.block(1, &mut wa, &mut ga);
		assert_eq!(
			(wa[3].pitch, wa[3].pressure, wa[3].pressure_rate, wa[3].timbre, wa[3].gate, wa[3].starts),
			(62.5, 0.25, 3.0, -0.5, 1, 7)
		);
		assert_eq!(ga, g);
		wa[3].pitch = 0.0;
		c.block(2, &mut wa, &mut ga); // (past the end: held)
		assert_eq!(wa[3].pitch, 0.0);
		assert!(Controls::read(&temp("short.ctl", &[0; 8])).is_err());
	}

	#[test]
	fn a_released_voice_never_presses() {
		let mut rec = Controls::record(&at_rest(10).0, &INSTRUMENT_AT_REST);
		rec[2] = 5.0; // (pressure 0, a positive rate)
		rec[7] = -2.0; // (voice 1: pressure 0, lifting)
		let p = temp("r.ctl", &[]);
		Controls::write(&p, &[rec]).expect("write");
		let (mut vc, mut g) = at_rest(10);
		Controls::read(&p).expect("read").block(0, &mut vc, &mut g);
		assert_eq!((vc[0].pressure_rate, vc[1].pressure_rate), (0.0, -2.0));
	}

	#[test]
	fn a_ump_file_in_frame_order() {
		let p = temp("a.ump", b"# a comment\n0 40903c00 c0000000\n\n32 20803c00 # off\n");
		let u = read_ump(&p).expect("read");
		assert_eq!(u, [TimedUmp { frame: 0, w: [0x4090_3c00, 0xc000_0000, 0, 0] }, TimedUmp { frame: 32, w: [0x2080_3c00, 0, 0, 0] }]);
		assert!(
			read_ump(&temp("b.ump", b"32 20803c00\n0 20803c00\n")).unwrap_err().ends_with(":2: not \"<frame> <word> ...\" in frame order")
		);
		assert!(read_ump(&temp("c.ump", b"# nothing\n")).unwrap_err().starts_with("no packets in"));
	}

	#[test]
	fn a_midi_file_plays_an_engine_and_says_what_it_is() {
		let ev = |t: f64, b: [u8; 3]| smf::MidiEvent { t, bytes: b, len: 3 };
		let file = smf::write(&[
			ev(0.0, [0x90, 60, 100]),
			ev(0.0, [0x91, 64, 90]),
			ev(0.3, [0xe1, 0x00, 0x48]),
			ev(0.6, [0x80, 60, 0]),
			ev(0.6, [0x81, 64, 0]),
		]);
		let src = Source::midi(&temp("players.mid", &file), 48000, false).expect("read");
		assert!(src.describe.contains("players.mid") && src.describe.contains("fnv"), "{}", src.describe);
		assert_eq!(src.seconds, 2.6, "its last event and 2 s");
		let Input::Events(events) = &src.input else { panic!("MIDI is events") };
		let cfg = crate::render::Config { rate: 48000, voices: 10, control_hz: 0, mono: false, ftz: false, fx: false };
		let mut r = crate::render::Render::new(crate::engines::engine("ep").expect("ep").c, cfg).expect("render");
		let mut out = Vec::new();
		for _ in 0..(src.seconds * 48000.0) as usize / NSC_BLOCK {
			r.block_events(events, 0, &mut out);
		}
		assert!(out.iter().any(|x| x.abs() > 0.0025), "it sounds");
		assert_eq!(r.inst.active_voices(), 0, "and has ended");
		assert!(Source::midi(Path::new("no/such/file.mid"), 48000, false).is_err());
	}
}
