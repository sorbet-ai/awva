//! An engine with the master effects after it, as the board plays it: the va engine's note, then the
//! same note with more reverb, and how long each rings on.
//!
//!     cargo run -p awva-host --example effects
use awva_host::{Blocks, Component, Instance, fx, text, ump};

const RATE: i32 = 48_000;

/// One second of a held then released note through the effects; returns the level of the last
/// quarter second (the tail).
fn play(values: &[f32; fx::COUNT]) -> Result<f32, Box<dyn std::error::Error>> {
	let component = Component::new(&awva_va::awva_va_full).ok_or("not a component of this ABI")?;
	let mut instance = Instance::new(component, RATE, 8)?;
	let mut effects = fx::Fx::new(RATE).ok_or("a rate the effects don't run at")?;
	effects.sync(values);

	let mut blocks = Blocks::new(component.desc().max_events);
	blocks.push(0, ump::note_on(0, 60, 0xC000), 1).map_err(|_| "the queue is full")?;
	blocks.push(RATE as u64 / 4, ump::note_off(0, 60, 0), 1).map_err(|_| "the queue is full")?;
	let (mut l, mut r) = (vec![0.0f32; RATE as usize], vec![0.0f32; RATE as usize]);
	blocks.play(&mut l, &mut r, |_, _, events, out| {
		instance.process(events, out);
		effects.process(out);
	});
	let tail = &l[(RATE as usize * 3 / 4)..];
	Ok((tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let mut values = fx::defaults();
	println!("the effects' parameters: {}", fx::params().iter().map(|p| text(p.label)).collect::<Vec<_>>().join(", "));
	println!("defaults: tail rms {:.5}, rings for {:.1} s", play(&values)?, fx::tail_seconds(&values));

	let mix = fx::named("rvmix").ok_or("the reverb's mix")?;
	values[mix] = fx::stored_value(mix, 0.8).ok_or("a value out of range")?;
	println!("reverb mix 0.8: tail rms {:.5}, rings for {:.1} s", play(&values)?, fx::tail_seconds(&values));
	Ok(())
}
