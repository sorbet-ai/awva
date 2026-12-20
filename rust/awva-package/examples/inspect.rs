//! What an engine package (.awvapkg) holds: its manifest, and each image with the machine it is for
//! and the memory it needs. A package is only ever seen checked: `Package::parse` refuses a file
//! that isn't one, with the reason.
//!
//!     cargo run -p awva-package --example inspect -- <file.awvapkg>
use awva_package::{Image, Kind, Package};

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let path = std::env::args().nth(1).ok_or("usage: inspect <file.awvapkg>")?;
	let bytes = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
	let pkg = Package::parse(&bytes).map_err(|e| format!("{path}: {e}"))?;

	let m = pkg.manifest();
	match &m.awva {
		Some(commit) => println!("{}: engine {}, its images built on awva {commit}", m.label, m.id),
		None => println!("{}: engine {}", m.label, m.id),
	}
	for s in pkg.sections() {
		match s.kind {
			Kind::Image => {
				let img = Image::parse(s.bytes)?;
				let h = &img.header;
				println!(
					"image {}: {}, {} bytes, {} relocations; needs stack {}, hot {}, stream {}, bulk {}",
					s.tag,
					[&h.arch, &h.fpu, &h.float_abi].iter().filter(|f| !f.is_empty()).map(|f| f.as_str()).collect::<Vec<_>>().join(" "),
					img.code.len(),
					img.relocs.len(),
					h.stack_bytes,
					h.hot_bytes,
					h.stream_bytes,
					h.bulk_bytes
				);
			}
			Kind::Preset => println!("preset {}: {} bytes", s.tag, s.bytes.len()),
			Kind::Manifest => {}
		}
	}
	Ok(())
}
