//! An app's engine catalog, without the app: every engine in a folder of built-in engine libraries
//! and a folder of packages, each played offline for half a second at its default sound, a line
//! each: its key, its name and its peak (or why it was refused, or didn't play).
//!
//!     cargo run -p awva-host --example catalog_render -- <built-in engines folder> [<packages folder> <images folder>]
use awva_host::{Catalog, Folders, Offline, Render, TimedUmp, ump};

const RATE: i32 = 48_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let mut args = std::env::args().skip(1);
	let usage = "usage: catalog_render <built-in engines folder> [<packages folder> <images folder>]";
	let builtin = args.next().ok_or(usage)?;
	let folders = match args.next() {
		// (the packages' images copied out into a folder of the caller's)
		Some(packages) => Folders::new(builtin, packages, args.next().ok_or(usage)?),
		None => Folders::builtin(builtin),
	};
	let catalog = Catalog::scan(&folders);

	// a note on at frame 0, off at a quarter second (MIDI 2.0)
	let note = [TimedUmp { frame: 0, w: ump::note_on(0, 60, 0xC000) }, TimedUmp { frame: RATE as u64 / 4, w: ump::note_off(0, 60, 0) }];
	let how = Render { rate: RATE, ..Render::default() };

	for e in catalog.entries() {
		let c = match &e.component {
			Ok(c) => *c,
			Err(why) => {
				println!("{:<22} refused: {why}", e.key);
				continue;
			}
		};
		match Offline::new(c, &how, &note).map(|o| o.render(RATE as u64 / 2)) {
			Ok((l, r)) => {
				let peak = l.iter().chain(&r).fold(0.0f32, |m, s| m.max(s.abs()));
				println!("{:<22} {:<24} peak {peak:.3}", e.key, c.name());
			}
			Err(why) => println!("{:<22} {:<24} didn't play: {why}", e.key, c.name()),
		}
	}
	Ok(())
}
