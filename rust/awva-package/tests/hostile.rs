// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Hostile packages, from the outside (the public API only): a host reads whatever file is in its
//! folder. Every mutation of the golden vectors (component/tests/packages/) -- cut short, a byte
//! changed, a word made huge, each with its crcs written again so it reaches the checks behind
//! them -- is read with Package::parse, then each image for a board and a PC, Image::parse on every
//! image section, the presets: never a panic, every refusal an Error.
use std::path::Path;

use awva_package::{BOARD_TAG, Image, Package, Target, crc32};

fn vector(name: &str) -> Vec<u8> {
	std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../component/tests/packages").join(name)).expect("a golden vector")
}

fn rd32(b: &[u8], at: usize) -> Option<u32> {
	b.get(at..at + 4).map(|w| u32::from_le_bytes(w.try_into().expect("4 bytes")))
}

fn put32(b: &mut [u8], at: usize, v: u32) {
	if let Some(w) = b.get_mut(at..at + 4) {
		w.copy_from_slice(&v.to_le_bytes());
	}
}

/// every crc the bytes carry written again where it can be (the module headers' and payloads' of
/// the sections, the sections', the table's, the header's): a mutation reaches the checks behind them
fn reseal(b: &mut [u8]) {
	let n = rd32(b, 16).unwrap_or(0).min(32) as usize;
	for i in 0..n {
		let e = 64 + 48 * i;
		let (Some(off), Some(size)) = (rd32(b, e + 36), rd32(b, e + 40)) else { return };
		let (off, size) = (off as usize, size as usize);
		let Some(end) = off.checked_add(size).filter(|&end| end <= b.len()) else { continue };
		if size >= 256 && b[off..off + 4] == *b"NSCM" {
			let payload = crc32(0, &b[off + 256..end]);
			put32(b, off + 244, payload);
			let header = crc32(0, &b[off..off + 252]);
			put32(b, off + 252, header);
		}
		let crc = crc32(0, &b[off..end]);
		put32(b, e + 44, crc);
	}
	if b.len() >= 64 + 48 * n {
		let crc = crc32(0, &b[64..64 + 48 * n]);
		put32(b, 28, crc);
	}
	if b.len() >= 64 {
		let crc = crc32(0, &b[..60]);
		put32(b, 60, crc);
	}
}

fn board() -> Target {
	Target {
		tag: BOARD_TAG.into(),
		arch: "armv7em".into(),
		fpu: "fpv5-d16".into(),
		float_abi: "softfp".into(),
		hot_max: 24 * 1024,
		stream_max: 100 * 1024,
		bulk_max: 160 * 1024,
		stack_max: 4096,
		voices: 10,
		image_max: 43360,
	}
}

/// everything a host does with a package's bytes; how many of the steps took them
fn read_all(b: &[u8]) -> usize {
	let Ok(p) = Package::parse(b) else { return 0 };
	let mut took = 1;
	for t in [board(), Target::pc("x86_64-linux")] {
		if let Ok(img) = p.image(&t) {
			took += 1;
			let _ = img.relocated(0x0810_0000);
			let _ = img.crc();
		}
	}
	for s in p.sections() {
		took += Image::parse(s.bytes).is_ok() as usize;
	}
	took + p.presets().count() + p.manifest().engine.len()
}

#[test]
fn a_hostile_package_is_refused_never_a_panic() {
	let good = vector("good.awvapkg");
	assert!(read_all(&good) >= 4, "the good one is read whole");
	let (mut tried, mut deep) = (0usize, 0usize);
	let mut each = |b: &mut Vec<u8>| {
		for sealed in [false, true] {
			if sealed {
				reseal(b);
			}
			deep += (read_all(b) > 1) as usize;
			tried += 1;
		}
	};
	for n in (0..good.len()).step_by(3) {
		each(&mut good[..n].to_vec());
	}
	for at in 0..good.len() {
		for v in [0x00u8, 0xff, 0x80, good[at] ^ 1] {
			let mut b = good.clone();
			b[at] = v;
			each(&mut b);
		}
	}
	for at in (0..good.len() - 3).step_by(2) {
		for v in [u32::MAX, 0x7fff_ffff, 0x8000_0000, good.len() as u32, 0x3fff_fffc, 1 << 30 | 30] {
			let mut b = good.clone();
			put32(&mut b, at, v);
			each(&mut b);
		}
	}
	assert!(tried > 10_000);
	assert!(deep > 1000, "mutations reach past the container ({deep})");
}

#[test]
fn every_golden_vector_is_read_or_refused() {
	let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../component/tests/packages");
	for f in std::fs::read_dir(dir).expect("the vectors").flatten() {
		if f.path().extension().is_some_and(|e| e == "awvapkg") {
			read_all(&std::fs::read(f.path()).expect("read"));
		}
	}
}
