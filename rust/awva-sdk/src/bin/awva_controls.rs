// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_controls: the controls a MIDI input gives an engine, block by block: the MIDI side of
//! every PC component alone (awva-component's, what a component's process() takes MIDI with: the
//! decoder, the voices, mono; MIDI in integer frames at the control rate), as a controls file
//! (awva_render --ctl's layout). The reference an embedded host's own mapping is held to (the
//! firmware's MIDI in), and a MIDI input made into controls to shape (awva_render --ctl --transpose).
//!
//! Usage: awva_controls (--ump FILE | --midi FILE) --out FILE.ctl [options]
//!   --ump, --midi     the input, as awva_render takes it
//!   --out FILE        the controls file: per block (its controls as the block's start gave them),
//!                     10 voices x (pitch, pressure, pressure_rate, timbre, starts: the notes
//!                     started on it), then the instrument's 5
//!   --seconds S       length (default: the input's, its last event and 2 s)
//!   --rate HZ         sample rate (default 48000)
//!   --control-hz H    the control rate, Hz (default 0: every block; an embedded host's scan, 500)
//!   --nv N            voices (default 10, at most the file's 10)
//!   --mono FAMILY     mono, as an engine of that family plays it: glide, finger or struck
//! Exit 2: bad arguments or an input that can't be read.
use std::path::PathBuf;
use std::process::ExitCode;

use awva_component::abi::NSC_BLOCK;
use awva_component::dsp::MonoFamily;
use awva_component::midi::mono::MonoStyle;
use awva_sdk::files::identity;
use awva_sdk::input::{CTL_VOICES, CTL_WIDTH, Controls, Input, Source, midi_side};

fn fail(msg: impl AsRef<str>) -> ! {
	eprintln!("awva_controls: {}", msg.as_ref());
	std::process::exit(2)
}

fn main() -> ExitCode {
	let (mut ump, mut midi, mut out, mut seconds): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>, Option<f64>) =
		(None, None, None, None);
	let (mut rate, mut control_hz, mut nv, mut mono) = (48000i32, 0i32, CTL_VOICES as i32, None::<MonoFamily>);
	let mut it = std::env::args().skip(1);
	while let Some(s) = it.next() {
		let mut next = || it.next().unwrap_or_else(|| fail(format!("{s} needs a value")));
		let int = |v: String| v.parse::<i32>().unwrap_or_else(|_| fail(format!("{s}: \"{v}\" is not a whole number")));
		match s.as_str() {
			"--ump" => ump = Some(next().into()),
			"--midi" => midi = Some(next().into()),
			"--out" => out = Some(next().into()),
			"--seconds" => seconds = Some(next().parse().unwrap_or_else(|_| fail("--seconds: a number"))),
			"--rate" => rate = int(next()),
			"--control-hz" => control_hz = int(next()),
			"--nv" => nv = int(next()),
			"--mono" => {
				mono = Some(match next().as_str() {
					"glide" => MonoFamily::Glide,
					"finger" => MonoFamily::Finger,
					"struck" => MonoFamily::Struck,
					f => fail(format!("--mono {f}: glide, finger or struck")),
				})
			}
			_ => fail(format!("unknown argument {s} (see the usage at the top of rust/awva-sdk/src/bin/awva_controls.rs)")),
		}
	}
	let out = out.unwrap_or_else(|| fail("no --out"));
	if nv < 1 || nv > CTL_VOICES as i32 {
		fail(format!("--nv {nv}: 1 to {CTL_VOICES} (a controls file's voices)"));
	}
	if rate <= 0 || control_hz < 0 {
		fail("--rate: a sample rate; --control-hz: 0 (every block) or a rate in Hz");
	}
	let src = match (&ump, &midi) {
		(Some(p), None) => Source::ump(p, rate, mono.is_some()),
		(None, Some(p)) => Source::midi(p, rate, mono.is_some()),
		_ => fail("one input: --ump or --midi"),
	}
	.unwrap_or_else(|e| fail(e));
	let Input::Events(events) = &src.input else { unreachable!("MIDI") };
	let nblocks = (seconds.unwrap_or(src.seconds) * rate as f64 / NSC_BLOCK as f64) as usize;

	// the MIDI side as a component's process() runs it: a block's events queued at their frames,
	// then the control steps due by the block's start, then the block's controls
	let mut m = midi_side(rate, control_hz, nv);
	if let Some(f) = mono {
		m.midi_mut().set_mono_style(MonoStyle::of(f));
		m.midi_mut().set_mono(true);
	}
	let mut blocks: Vec<[f32; CTL_WIDTH]> = Vec::with_capacity(nblocks);
	let mut k = 0;
	for b in 0..nblocks as u64 {
		let start = b * NSC_BLOCK as u64;
		while let Some(e) = events.get(k).filter(|e| e.frame < start + NSC_BLOCK as u64) {
			let _ = m.ump(e.frame, &e.w, -1);
			k += 1;
		}
		m.advance(start);
		blocks.push(Controls::record(m.midi().voices(), &m.midi().globals()));
	}
	Controls::write(&out, &blocks).unwrap_or_else(|_| fail(format!("cannot write {}", out.display())));
	eprintln!(
		"awva_controls: {} ({nblocks} blocks, {rate} Hz, control {}{}) -> {}",
		src.describe,
		if control_hz != 0 { format!("{control_hz} Hz") } else { "every block".into() },
		mono.map_or(String::new(), |f| format!(", mono {f:?}").to_lowercase()),
		identity(&out)
	);
	ExitCode::SUCCESS
}
