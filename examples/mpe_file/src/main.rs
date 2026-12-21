// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! mpe_file: a Standard MIDI File, MPE or plain, played by an awva engine into a WAV, as a program
//! of your own plays one: the engine by name (awva's, linked in by awva-sdk) or by its component
//! library's path, an instance of it (awva-host), and an audio loop that hands the engine each
//! buffer's MIDI and takes its samples, a buffer at a time, as a sound card's callback would.
//!
//!   mpe_file IN.mid OUT.wav [ENGINE [PRESET]]   render (a float WAV); prints the hash of the samples
//!   mpe_file --demo OUT.mid                     write a short MPE file to play
//!
//! The samples are `awva_render --engine ENGINE --midi IN.mid --ftz`'s, bit for bit: an instance
//! on a PC runs with subnormals flushed (nsc.h), as a plugin's does.
use std::f64::consts::PI;
use std::path::Path;
use std::process::ExitCode;

use awva_host::abi::NSC_BLOCK;
use awva_host::wav::write_wav;
use awva_host::{Blocks, Instance};
use awva_sdk::engines::{engine, find_preset};
use awva_sdk::files::hash_samples;
use awva_sdk::input::midi_events;
use awva_sdk::smf::{self, MidiEvent};

const RATE: i32 = 48000;
const VOICES: i32 = 10;
/// the audio loop's buffer, frames (any size plays the same samples; a multiple of the engines'
/// 32-frame block keeps every event on time, as awva_render does)
const BUFFER: usize = 512;

/// An MPE file: the lower zone (an MCM: RPN 6 = 15 members, on channel 1), a bend range of 48
/// semitones on the members, then a three-note chord, one note a member channel, each with its own
/// pressure swell, vibrato (pitch bend) and CC74 (the timbre), released one by one
fn demo() -> Vec<MidiEvent> {
	let mut ev = Vec::new();
	let mut add = |t: f64, m: &[u8]| ev.push(MidiEvent::new(t, m));
	for m in [[0xb0, 101, 0], [0xb0, 100, 6], [0xb0, 6, 15]] {
		add(0.0, &m); // (the MCM, on the master channel)
	}
	for ch in 1..=3u8 {
		for m in [[0xb0 | ch, 101, 0], [0xb0 | ch, 100, 0], [0xb0 | ch, 6, 48]] {
			add(0.0, &m); // (RPN 0: the bend range)
		}
	}
	for (k, note) in [57u8, 61, 64].into_iter().enumerate() {
		let ch = 1 + k as u8;
		let (on, off) = (0.1 + 0.4 * k as f64, 3.0 + 0.3 * k as f64);
		add(on, &[0x90 | ch, note, 90]);
		let mut t = on;
		while t < off {
			let u = t - on;
			let swell = (PI * (u / 2.0).min(1.0)).sin();
			add(t, &[0xd0 | ch, (20.0 + 100.0 * swell * swell) as u8]);
			let bend = 8192 + (85.0 * (2.0 * PI * 5.0 * u).sin() * u.min(1.0)) as i32; // (+-1/2 semitone)
			add(t, &[0xe0 | ch, (bend & 0x7f) as u8, (bend >> 7) as u8]);
			add(t, &[0xb0 | ch, 74, (64.0 + 40.0 * (PI * u / (off - on)).sin()) as u8]);
			t += 0.02;
		}
		add(off, &[0x80 | ch, note, 64]);
	}
	ev.sort_by(|a, b| a.t.total_cmp(&b.t)); // (stable: a moment's messages in their order)
	ev
}

fn render(input: &Path, output: &Path, engine_name: &str, preset: Option<&str>) -> Result<bool, String> {
	// the engine, and an instance of it at our rate and voices
	let e = engine(engine_name)?;
	let mut inst = Instance::new(e.c, RATE, VOICES).map_err(|why| format!("{}: {why}", e.c.id()))?;
	if let Some(p) = preset {
		inst.set_preset(find_preset(e.c, p).ok_or_else(|| format!("{} has no preset {p}", e.c.id()))?);
	}

	// the file's channel messages, as UMP at their frames
	let file = smf::parse(&std::fs::read(input).map_err(|err| format!("{}: {err}", input.display()))?)?;
	let events = midi_events(&file, RATE);

	// the audio loop: each buffer's events queued at their frames, then the buffer played; the
	// instance's block driver renders a 32-frame block whenever one is due
	let frames = ((file.seconds + 2.0) * RATE as f64 / NSC_BLOCK as f64) as usize * NSC_BLOCK; // (the file and 2 s of tail, whole blocks)
	let mut blocks = Blocks::new(e.c.desc().max_events);
	let (mut l, mut r) = ([0.0f32; BUFFER], [0.0f32; BUFFER]);
	let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
	let mut next = 0;
	while blocks.frame() < frames as u64 {
		let n = BUFFER.min(frames - blocks.frame() as usize);
		let end = blocks.frame() + n as u64;
		while let Some(ev) = events.get(next).filter(|ev| ev.frame < end) {
			if blocks.push(ev.frame, ev.w, -1).is_err() {
				return Err("more events at once than the block driver holds".into());
			}
			next += 1;
		}
		blocks.play(&mut l[..n], &mut r[..n], |_, _, ev, buf| inst.process(ev, buf));
		left.extend_from_slice(&l[..n]);
		right.extend_from_slice(&r[..n]);
	}

	write_wav(output, RATE, &left, &right).map_err(|err| format!("{}: {err}", output.display()))?;
	// (the samples hashed as awva_render hashes them: a mono engine's one channel, else L R interleaved)
	let out = if e.c.desc().channels == 2 { left.iter().zip(&right).flat_map(|(&a, &b)| [a, b]).collect() } else { left };
	let rms = (out.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / out.len() as f64).sqrt();
	println!(
		"{} through {}: {} messages, {:.1} s, rms {rms:.4}\nhash {:016x}",
		input.display(),
		e.c.id(),
		events.len(),
		frames as f64 / RATE as f64,
		hash_samples(&out)
	);
	Ok(out.iter().all(|x| x.is_finite()) && rms > 1e-6)
}

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
		["--demo", out] => {
			let ev = demo();
			std::fs::write(out, smf::write(&ev))
				.map(|()| println!("wrote {out}: {} messages", ev.len()))
				.map(|()| true)
				.map_err(|e| e.to_string())
		}
		[input, output, rest @ ..] if rest.len() <= 2 => {
			render(Path::new(input), Path::new(output), rest.first().copied().unwrap_or("va"), rest.get(1).copied())
		}
		_ => {
			eprintln!("usage: mpe_file IN.mid OUT.wav [ENGINE [PRESET]] | mpe_file --demo OUT.mid");
			return ExitCode::from(2);
		}
	};
	match result {
		Ok(true) => ExitCode::SUCCESS,
		Ok(false) => {
			eprintln!("mpe_file: the render is silent or not finite");
			ExitCode::from(1)
		}
		Err(e) => {
			eprintln!("mpe_file: {e}");
			ExitCode::from(2)
		}
	}
}
