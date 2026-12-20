// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The golden vectors (component/tests/packages/): packages written by the wire format's writer,
//! good and damaged, and what its checks (package.h's, function for function) say of each
//! (vectors.txt). This test holds both to the crate: the files are the writer's bytes, the verdicts
//! its checks'. component/tests/test_package.cpp reads the same files and lines with package.h, so
//! the C++ reader (an embedded host's) and this crate agree on the same packages, word for word.
//! After an intended change of the format or a refusal's words: AWVA_WRITE_VECTORS=1 cargo test -p
//! awva-package vectors (and say so).
//!
//! vectors.txt, a line a check, tab-separated:
//!   package    <file>  <verdict>                            check_package (total: the file's size)
//!   module     <file>  <target>  <verdict>                  the target's image section: check_module
//!   relocs     <file>  <target>  <verdict>                  its relocation list: check_relocs
//!   relocated  <file>  <target>  <base>  <crc32>            the image relocated to base in 32-byte
//!                                                           chunks: its crc32 (hex)
//! <verdict> is "ok", "no section" or the reason. The targets: "board" (an embedded host: its arenas
//! 24/100/160 KB, stack 4096, 10 voices, images up to 128 bytes) and "pc" (x86_64-linux).
use std::path::{Path, PathBuf};

use crate::Error;
use crate::format::*;
use crate::package::Target;

fn dir() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../../component/tests/packages")
}

fn target(name: &str) -> Target {
	match name {
		"board" => Target {
			tag: BOARD_TAG.into(),
			arch: "armv7em".into(),
			fpu: "fpv5-d16".into(),
			float_abi: "softfp".into(),
			hot_max: 24 * 1024,
			stream_max: 100 * 1024,
			bulk_max: 160 * 1024,
			stack_max: 4096,
			voices: 10,
			image_max: 128,
		},
		_ => Target::pc("x86_64-linux"),
	}
}

/// a module header's usual fields: an engine "vec" of ABI NSC_ABI
fn header(arch: &str, fpu: &str, float_abi: &str, image: &[u8], relocs: &[u32]) -> RawModule {
	let mut h = RawModule {
		abi: NSC_ABI,
		image_size: image.len() as u32,
		reloc_count: relocs.len() as u32,
		entry_offset: 1,
		stack_bytes: 1200,
		hot_bytes: 1000,
		stream_bytes: 2000,
		bulk_bytes: 3000,
		max_voices: 16,
		channels: 1,
		colour: 0x40a0ff,
		schema_hash: 0x1234_5678,
		..RawModule::read(&[0u8; MODULE_HEADER])
	};
	for (f, s) in [(&mut h.arch[..], arch), (&mut h.fpu[..], fpu), (&mut h.float_abi[..], float_abi)] {
		put_field(f, s).expect("fits");
	}
	put_field(&mut h.toolchain, "rustc 1.100.1").expect("fits");
	put_field(&mut h.id, "vec").expect("fits");
	put_field(&mut h.uid, "com.sorbet-ai.awva.vec").expect("fits");
	put_field(&mut h.version, "0123abc").expect("fits");
	h
}

/// a board image of 96 bytes: words that hold addresses, and Thumb-2 MOVW/MOVT pairs (one straddles
/// the relocator's 32-byte chunks), with its relocation list
fn board_image() -> (Vec<u8>, Vec<u32>) {
	let mut img: Vec<u8> = (0..96u32).map(|i| (i * 7 + 3) as u8).collect();
	let put32 = |img: &mut Vec<u8>, at: usize, v: u32| img[at..at + 4].copy_from_slice(&v.to_le_bytes());
	let put16 = |img: &mut Vec<u8>, at: usize, v: u16| img[at..at + 2].copy_from_slice(&v.to_le_bytes());
	put32(&mut img, 4, 0x40); // an address in the image
	put32(&mut img, 64, 0x11); // a Thumb function's address
	// MOVW r3, #0 at 30 (its halfwords at 30 and 32: two chunks), MOVT r3, #0 at 36; then a pair at 72, 76
	for (at, movt) in [(30, false), (36, true), (72, false), (76, true)] {
		put16(&mut img, at, if movt { 0xf2c0 } else { 0xf240 });
		put16(&mut img, at + 2, 0x0300);
	}
	let relocs = vec![
		4, // ABS32
		RELOC_MOVW << 30 | 30,
		0x58,
		RELOC_MOVT << 30 | 36,
		0x58,
		64,
		RELOC_MOVW << 30 | 72,
		0x5c,
		RELOC_MOVT << 30 | 76,
		0x5c,
	];
	(img, relocs)
}

/// a package (the wire's writer: what it is given, as it is), its manifest naming its images
fn package(images: &[(&str, Vec<u8>)], presets: &[(&str, &[u8])]) -> Vec<u8> {
	let tags: Vec<String> = images.iter().map(|(t, _)| format!("\"{t}\"")).collect();
	let manifest = format!("{{\"format\": \"awva-package/2\", \"label\": \"vec\", \"id\": \"vec\", \"images\": [{}]}}\n", tags.join(", "));
	let mut secs: Vec<(u32, &str, &[u8])> = vec![(KIND_MANIFEST, "manifest", manifest.as_bytes())];
	secs.extend(images.iter().map(|(t, b)| (KIND_IMAGE, *t, b.as_slice())));
	secs.extend(presets.iter().map(|(t, b)| (KIND_PRESET, *t, *b)));
	write_package(NSC_ABI, 0x1234_5678, &secs).expect("written")
}

/// the header's crcs written again after a change (a damaged package that is still well-formed)
fn reseal_header(p: &mut [u8]) {
	let crc = crc32(0, &p[..60]);
	p[60..64].copy_from_slice(&crc.to_le_bytes());
}

fn reseal_table(p: &mut [u8]) {
	let n = rd32(p, 16) as usize;
	let crc = crc32(0, &p[PACKAGE_HEADER..PACKAGE_HEADER + n * SECTION]);
	p[28..32].copy_from_slice(&crc.to_le_bytes());
	reseal_header(p);
}

/// the vectors: (file, its bytes)
fn vectors() -> Vec<(&'static str, Vec<u8>)> {
	let (img, relocs) = board_image();
	let board = header("armv7em", "fpv5-d16", "softfp", &img, &relocs).seal(&relocs, &img);
	let lib = b"a PC's library, as it is".to_vec();
	let pc = header("x86_64-linux", "", "", &lib, &[]).seal(&[], &lib);
	let preset: &[u8] = b"{\"format\": \"awva-preset/1\", \"engine\": {\"id\": \"vec\"}}";
	let good = package(&[(BOARD_TAG, board.clone()), ("x86_64-linux", pc.clone())], &[("01-first", preset)]);
	let with = |f: &dyn Fn(&mut RawModule), relocs: &[u32]| {
		let mut h = header("armv7em", "fpv5-d16", "softfp", &img, relocs);
		f(&mut h);
		package(&[(BOARD_TAG, h.seal(relocs, &img))], &[])
	};
	let mut v = vec![("good.awvapkg", good.clone()), ("presets_only.awvapkg", package(&[], &[("01-first", preset)]))];
	v.push(("short.awvapkg", good[..40].to_vec()));
	let mut b = good.clone();
	b[0] = b'X';
	v.push(("not_a_package.awvapkg", b));
	let mut b = good.clone();
	b[61] ^= 1;
	v.push(("header_crc.awvapkg", b));
	let mut b = good.clone();
	b[4] = 2;
	reseal_header(&mut b);
	v.push(("format_2.awvapkg", b));
	let mut b = good.clone();
	b[16..20].copy_from_slice(&33u32.to_le_bytes());
	reseal_header(&mut b);
	v.push(("33_sections.awvapkg", b));
	let mut b = good.clone();
	b[24..28].copy_from_slice(&(good.len() as u32 + 4).to_le_bytes());
	reseal_header(&mut b);
	v.push(("size.awvapkg", b));
	let mut b = good.clone();
	b[PACKAGE_HEADER + 4] ^= 1;
	v.push(("table_crc.awvapkg", b));
	// the second section starts inside the first: well-formed crcs, a bad table
	let mut b = good.clone();
	let first_end = rd32(&b, PACKAGE_HEADER + 36);
	b[PACKAGE_HEADER + SECTION + 36..PACKAGE_HEADER + SECTION + 40].copy_from_slice(&first_end.to_le_bytes());
	reseal_table(&mut b);
	v.push(("overlap.awvapkg", b));
	// the table's other rules: two sections of one kind and tag (the PC's image under the board's
	// tag), the manifest not first, a kind no host knows
	let entry = |i: usize| PACKAGE_HEADER + i * SECTION;
	let mut b = good.clone();
	b.copy_within(entry(1) + 4..entry(1) + 36, entry(2) + 4);
	reseal_table(&mut b);
	v.push(("duplicate.awvapkg", b));
	let mut b = good.clone();
	b[entry(0)..entry(0) + 4].copy_from_slice(&KIND_PRESET.to_le_bytes());
	b[entry(3)..entry(3) + 4].copy_from_slice(&KIND_MANIFEST.to_le_bytes());
	reseal_table(&mut b);
	v.push(("manifest_second.awvapkg", b));
	let mut b = good.clone();
	b[entry(3)..entry(3) + 4].copy_from_slice(&4u32.to_le_bytes());
	reseal_table(&mut b);
	v.push(("kind.awvapkg", b));
	// the module headers a board refuses
	v.push(("hot.awvapkg", with(&|h| h.hot_bytes = 25 * 1024, &relocs)));
	v.push(("stack_unmeasured.awvapkg", with(&|h| h.stack_bytes = 0, &relocs)));
	v.push(("stack.awvapkg", with(&|h| h.stack_bytes = 5000, &relocs)));
	v.push(("voices.awvapkg", with(&|h| h.max_voices = 8, &relocs)));
	v.push(("float_abi.awvapkg", with(&|h| put_field(&mut h.float_abi, "hard").expect("fits"), &relocs)));
	v.push(("abi.awvapkg", with(&|h| h.abi = NSC_ABI + 1, &relocs)));
	v.push(("entry.awvapkg", with(&|h| h.entry_offset = 96, &relocs)));
	v.push(("channels.awvapkg", with(&|h| h.channels = 3, &relocs)));
	// two defects: the header's own (channels) is found before the target's (abi)
	v.push((
		"order.awvapkg",
		with(
			&|h| {
				h.channels = 3;
				h.abi = NSC_ABI + 1;
			},
			&relocs,
		),
	));
	let big = vec![0u8; 132]; // (larger than the board's slot)
	v.push(("image.awvapkg", package(&[(BOARD_TAG, header("armv7em", "fpv5-d16", "softfp", &big, &[]).seal(&[], &big))], &[])));
	let mut b = with(&|_| {}, &relocs);
	let at = image_entry(&b, BOARD_TAG).expect("the image").offset as usize;
	b[at + 252] ^= 1; // (its crc, then the section's crc again: only the module header is damaged)
	let s = Entry::read(&b[PACKAGE_HEADER + SECTION..]);
	let crc = crc32(0, s.of(&b));
	b[PACKAGE_HEADER + SECTION + 44..PACKAGE_HEADER + SECTION + 48].copy_from_slice(&crc.to_le_bytes());
	reseal_table(&mut b);
	v.push(("module_crc.awvapkg", b));
	// relocation lists a board refuses: two places that overlap (a MOVW at 30 and a word at 32: the
	// relocator would patch one over the other), one place inside the last 3 bytes, an address
	// outside the image, a pair cut off, misaligned words
	let overlap = [RELOC_MOVW << 30 | 30, 0x58, 32];
	v.push(("relocs_overlap.awvapkg", with(&|_| {}, &overlap)));
	v.push(("relocs_end.awvapkg", with(&|_| {}, &[RELOC_MOVW << 30 | 94, 0x58])));
	v.push(("relocs_address.awvapkg", with(&|_| {}, &[RELOC_MOVW << 30 | 30, 97])));
	v.push(("relocs_cut.awvapkg", with(&|_| {}, &[4, RELOC_MOVT << 30 | 36])));
	v.push(("relocs_misaligned.awvapkg", with(&|_| {}, &[6])));
	v.push(("relocs_kind.awvapkg", with(&|_| {}, &[3 << 30 | 8, 0])));
	v.push(("relocs_adjacent.awvapkg", with(&|_| {}, &[RELOC_MOVW << 30 | 30, 0x58, 36])));
	v
}

fn verdict(r: Result<(), Error>) -> String {
	r.map_or_else(|e| e.to_string(), |_| "ok".into())
}

/// the image section for a target's tag, of a checked package (package.h find_section)
fn image_entry(p: &[u8], tag: &str) -> Option<Entry> {
	entries(p).into_iter().find(|s| s.kind == KIND_IMAGE && field_text(&s.tag) == tag)
}

/// what the crate says of a vector: its lines of vectors.txt
fn lines(file: &str, p: &[u8]) -> Vec<String> {
	let pkg = check_package(p, p.len() as u32);
	let mut out = vec![format!("package\t{file}\t{}", verdict(pkg.clone()))];
	if pkg.is_err() {
		return out;
	}
	for t in ["board", "pc"] {
		let tg = target(t);
		let Some(s) = image_entry(p, &tg.tag) else {
			out.push(format!("module\t{file}\t{t}\tno section"));
			continue;
		};
		let img = s.of(p);
		let m = RawModule::read(img);
		let mv = check_module(&m, s.size, &tg);
		out.push(format!("module\t{file}\t{t}\t{}", verdict(mv.clone())));
		if mv.is_err() {
			continue;
		}
		let relocs = &img[MODULE_HEADER..MODULE_HEADER + 4 * m.reloc_count as usize];
		let rv = check_relocs(relocs, m.reloc_count, m.image_size);
		out.push(format!("relocs\t{file}\t{t}\t{}", verdict(rv.clone())));
		if rv.is_err() {
			continue;
		}
		let base = 0x0810_0000u32;
		let src = &img[MODULE_HEADER + relocs.len()..];
		let mut dst = vec![0u8; src.len()];
		let mut next = 0;
		for at in (0..src.len()).step_by(32) {
			let n = (src.len() - at).min(32);
			relocate(&mut dst[at..at + n], &src[at..at + n], at as u32, relocs, m.reloc_count, &mut next, base);
		}
		out.push(format!("relocated\t{file}\t{t}\t{base:08x}\t{:08x}", crc32(0, &dst)));
	}
	out
}

const HEAD: &str = "# The golden vectors' verdicts (rust/awva-package/src/vectors.rs writes them; component/tests/test_package.cpp\n\
# reads them with package.h): <check> <file> [<target>] <verdict>, tab-separated\n";

#[test]
fn the_vectors_are_the_writers_bytes_and_the_checks_verdicts() {
	let write = std::env::var_os("AWVA_WRITE_VECTORS").is_some();
	let mut text = HEAD.to_string();
	for (file, bytes) in vectors() {
		let path = dir().join(file);
		if write {
			std::fs::create_dir_all(dir()).expect("the folder");
			std::fs::write(&path, &bytes).expect("written");
		}
		assert_eq!(
			std::fs::read(&path).ok().as_deref(),
			Some(bytes.as_slice()),
			"{file}: the writer's bytes (AWVA_WRITE_VECTORS=1 after an intended change)"
		);
		for l in lines(file, &bytes) {
			text += &l;
			text.push('\n');
		}
	}
	let path = dir().join("vectors.txt");
	if write {
		std::fs::write(&path, &text).expect("written");
	}
	assert_eq!(std::fs::read_to_string(&path).ok().as_deref(), Some(text.as_str()), "vectors.txt: the checks' verdicts");
}

#[test]
fn the_relocator_moves_every_address_and_nothing_else() {
	let (img, relocs) = board_image();
	let words: Vec<u8> = relocs.iter().flat_map(|w| w.to_le_bytes()).collect();
	let base = 0x0810_0000u32;
	let mut dst = vec![0u8; img.len()];
	let mut next = 0;
	for at in (0..img.len()).step_by(32) {
		relocate(&mut dst[at..at + 32], &img[at..at + 32], at as u32, &words, relocs.len() as u32, &mut next, base);
	}
	assert_eq!(rd32(&dst, 4), 0x40 + base);
	assert_eq!(rd32(&dst, 64), 0x11 + base);
	// MOVW r3, #0x0058 + low half; MOVT r3, #high half (0x0810): imm4:i:imm3:imm8
	let imm = |at: usize| {
		let (h1, h2) = (u16::from_le_bytes([dst[at], dst[at + 1]]) as u32, u16::from_le_bytes([dst[at + 2], dst[at + 3]]) as u32);
		(h1 & 0xf) << 12 | (h1 >> 10 & 1) << 11 | (h2 >> 12 & 7) << 8 | h2 & 0xff
	};
	assert_eq!(imm(30), 0x58);
	assert_eq!(imm(36), 0x0810);
	assert_eq!(imm(72), 0x5c);
	assert_eq!(imm(76), 0x0810);
	// (Image::relocated: the same, in one piece)
	let header = header("armv7em", "fpv5-d16", "softfp", &img, &relocs).header();
	assert_eq!(crate::Image { header, relocs: relocs.clone(), code: &img }.relocated(base), dst);
	let moved = [4, 5, 6, 7, 30, 31, 32, 33, 36, 37, 38, 39, 64, 65, 66, 67, 72, 73, 74, 75, 76, 77, 78, 79];
	for i in (0..img.len()).filter(|i| !moved.contains(i)) {
		assert_eq!(dst[i], img[i], "byte {i}");
	}
}
