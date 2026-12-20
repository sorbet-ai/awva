//! Plays one note on an engine and writes it to a WAV file: the component (here the va engine,
//! linked in), an instance at 48 kHz, a MIDI 2.0 note on and off, played in 32-frame blocks.
//!
//!     cargo run -p awva-host --example render_note -- note.wav
use awva_host::wav::write_wav;
use awva_host::{Blocks, Component, Instance, ump};

const RATE: i32 = 48_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let path = std::env::args().nth(1).unwrap_or_else(|| "note.wav".into());

	let component = Component::new(&awva_va::awva_va_full).ok_or("not a component of this ABI")?;
	println!("{} {}: {}", component.name(), component.version(), component.summary());

	let mut instance = Instance::new(component, RATE, 8)?;

	// Events go in at absolute frames; the block driver hands each block its own.
	let mut blocks = Blocks::new(component.desc().max_events);
	blocks.push(0, ump::note_on(0, 60, 0xC000), 1).map_err(|_| "the queue is full")?;
	blocks.push(RATE as u64 / 2, ump::note_off(0, 60, 0), 1).map_err(|_| "the queue is full")?;

	let frames = RATE as usize; // one second: half held, half released
	let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
	blocks.play(&mut l, &mut r, |_, _, events, out| instance.process(events, out));

	let peak = l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()));
	write_wav(path.as_ref(), RATE, &l, &r)?;
	println!("wrote {path}: {frames} frames, peak {peak:.3}");
	Ok(())
}
