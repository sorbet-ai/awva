//! An app's engine catalog, without the app: every engine in a folder of built-in engine libraries
//! and a folder of packages, each played offline for half a second at its default sound, a line
//! each: its key, its name and its peak (or why it was refused, or didn't play).
//!
//!     cargo run -p awva-host --example catalog_render -- <built-in engines folder> [<packages folder>]
use awva_host::{Catalog, Folders, Render, TimedUmp, render_offline, ump};

const RATE: i32 = 48_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let mut args = std::env::args().skip(1);
	let builtin = args.next().ok_or("usage: catalog_render <built-in engines folder> [<packages folder>]")?;
	let folders = match args.next() {
		Some(packages) => Folders::new(builtin, packages),
		None => Folders::builtin(builtin),
	};
	let catalog = Catalog::scan(&folders);

	// a note on at frame 0, off at a quarter second (MIDI 2.0)
	let note = [TimedUmp { frame: 0, w: ump::note_on(0, 60, 0xC000) }, TimedUmp { frame: RATE as u64 / 4, w: ump::note_off(0, 60, 0) }];
	let half_a_second = Render { frames: RATE as u64 / 2, rate: RATE, ..Render::default() };

	for e in catalog.entries() {
		let c = match &e.component {
			Ok(c) => *c,
			Err(why) => {
				println!("{:<22} refused: {why}", e.key);
				continue;
			}
		};
		match render_offline(c, &note, &half_a_second) {
			Ok((l, r)) => {
				let peak = l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()));
				println!("{:<22} {:<24} peak {peak:.3}", e.key, c.name());
			}
			Err(why) => println!("{:<22} {:<24} didn't play: {why}", e.key, c.name()),
		}
	}
	Ok(())
}
