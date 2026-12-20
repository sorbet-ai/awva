//! Plays one note on an engine and writes it to a WAV file: the component (here the va engine,
//! linked in), an instance at 48 kHz, a MIDI 2.0 note on and off, played in 32-frame blocks.
//!
//!     cargo run -p awva-host --example render_note -- note.wav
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
	write_wav(&path, &l, &r)?;
	println!("wrote {path}: {frames} frames, peak {peak:.3}");
	Ok(())
}

/// 32-bit float stereo WAV
fn write_wav(path: &str, l: &[f32], r: &[f32]) -> std::io::Result<()> {
	let data = (l.len() * 8) as u32;
	let mut b = Vec::with_capacity(44 + data as usize);
	b.extend_from_slice(b"RIFF");
	b.extend_from_slice(&(36 + data).to_le_bytes());
	b.extend_from_slice(b"WAVEfmt ");
	b.extend_from_slice(&16u32.to_le_bytes());
	b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
	b.extend_from_slice(&2u16.to_le_bytes()); // stereo
	b.extend_from_slice(&(RATE as u32).to_le_bytes());
	b.extend_from_slice(&(RATE as u32 * 8).to_le_bytes());
	b.extend_from_slice(&8u16.to_le_bytes());
	b.extend_from_slice(&32u16.to_le_bytes());
	b.extend_from_slice(b"data");
	b.extend_from_slice(&data.to_le_bytes());
	for (x, y) in l.iter().zip(r) {
		b.extend_from_slice(&x.to_le_bytes());
		b.extend_from_slice(&y.to_le_bytes());
	}
	std::fs::write(path, b)
}
