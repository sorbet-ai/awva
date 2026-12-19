// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The engine package (.awvapkg, awva-package/2: awva's docs/packages.md), a PC host's side of
// awva's component/include/nsc/package.h: the container's checks, its sections, the module header
// of a PC image; and writing one (the tests', as awva's packager writes one). The words of every
// refusal are package.h's, so every host refuses the same things with the same words.
//
// A package, little-endian, every offset from the start of the file:
//   package header (64 B)  'NSCP', format, the ABI, the schema hash, the section table's place
//   section table          n x 48 B: kind, tag, offset, size, crc32; offsets ascending, no overlap
//   sections               kind 1 the manifest (JSON, the first), kind 2 an image (tag: its target),
//                          kind 3 a preset file (tag: its name; awva-preset/1)
// An image section is a module header (256 B), then (Arm only) its relocations, then the image: on a
// PC the DLL / dylib / so as it is.

pub const PACKAGE_MAGIC: u32 = 0x5043_534e; // "NSCP"
pub const MODULE_MAGIC: u32 = 0x4d43_534e; // "NSCM"
pub const FORMAT: u16 = 1;
pub const MAX_SECTIONS: u32 = 32;
pub const KIND_MANIFEST: u32 = 1;
pub const KIND_IMAGE: u32 = 2;
pub const KIND_PRESET: u32 = 3;

pub const PACKAGE_HEADER: usize = 64;
pub const SECTION: usize = 48;
pub const MODULE_HEADER: usize = 256;

/// crc32 (zlib's: reflected 0xEDB88320, ~0 in and out), resumable: crc32(crc32(0, a), b) = crc32(0, a b)
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
	let mut c = !crc;
	for &b in data {
		c ^= b as u32;
		for _ in 0..8 {
			c = (c >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(c & 1));
		}
	}
	!c
}

fn rd32(p: &[u8], at: usize) -> u32 {
	u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}
fn rd16(p: &[u8], at: usize) -> u16 {
	u16::from_le_bytes([p[at], p[at + 1]])
}

/// a fixed string field: its text up to the first NUL
fn field(f: &[u8]) -> &[u8] {
	let n = f.iter().position(|&b| b == 0).unwrap_or(f.len());
	&f[..n]
}

/// strncmp(field, s, N) == 0
pub fn field_is(f: &[u8], s: &str) -> bool {
	let s = s.as_bytes();
	let n = f.len();
	let s_cut = &s[..s.len().min(n)];
	field(f) == s_cut && (s.len() >= n || field(f).len() == s.len())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PackageHeader {
	pub magic: u32,
	pub format: u16,
	pub header_size: u16,
	pub abi: u32,
	pub schema_hash: u32,
	pub n_sections: u32,
	pub table_offset: u32,
	pub file_size: u32,
	pub table_crc: u32,
	pub header_crc: u32,
}

impl PackageHeader {
	pub fn read(p: &[u8]) -> Self {
		Self {
			magic: rd32(p, 0),
			format: rd16(p, 4),
			header_size: rd16(p, 6),
			abi: rd32(p, 8),
			schema_hash: rd32(p, 12),
			n_sections: rd32(p, 16),
			table_offset: rd32(p, 20),
			file_size: rd32(p, 24),
			table_crc: rd32(p, 28),
			header_crc: rd32(p, 60),
		}
	}
	pub fn bytes(&self) -> [u8; PACKAGE_HEADER] {
		let mut b = [0u8; PACKAGE_HEADER];
		b[0..4].copy_from_slice(&self.magic.to_le_bytes());
		b[4..6].copy_from_slice(&self.format.to_le_bytes());
		b[6..8].copy_from_slice(&self.header_size.to_le_bytes());
		b[8..12].copy_from_slice(&self.abi.to_le_bytes());
		b[12..16].copy_from_slice(&self.schema_hash.to_le_bytes());
		b[16..20].copy_from_slice(&self.n_sections.to_le_bytes());
		b[20..24].copy_from_slice(&self.table_offset.to_le_bytes());
		b[24..28].copy_from_slice(&self.file_size.to_le_bytes());
		b[28..32].copy_from_slice(&self.table_crc.to_le_bytes());
		b[60..64].copy_from_slice(&self.header_crc.to_le_bytes());
		b
	}
}

#[derive(Clone, Debug, Default)]
pub struct Section {
	pub kind: u32,
	pub tag: [u8; 32],
	pub offset: u32,
	pub size: u32,
	pub crc: u32,
}

impl Section {
	pub fn read(p: &[u8]) -> Self {
		let mut tag = [0u8; 32];
		tag.copy_from_slice(&p[4..36]);
		Self { kind: rd32(p, 0), tag, offset: rd32(p, 36), size: rd32(p, 40), crc: rd32(p, 44) }
	}
	pub fn bytes(&self) -> [u8; SECTION] {
		let mut b = [0u8; SECTION];
		b[0..4].copy_from_slice(&self.kind.to_le_bytes());
		b[4..36].copy_from_slice(&self.tag);
		b[36..40].copy_from_slice(&self.offset.to_le_bytes());
		b[40..44].copy_from_slice(&self.size.to_le_bytes());
		b[44..48].copy_from_slice(&self.crc.to_le_bytes());
		b
	}
	/// the tag as text
	pub fn tag(&self) -> String {
		String::from_utf8_lossy(field(&self.tag)).into_owned()
	}
	/// the section's bytes in the package
	pub fn of<'a>(&self, p: &'a [u8]) -> &'a [u8] {
		&p[self.offset as usize..self.offset as usize + self.size as usize]
	}
}

/// a fixed string field written as snprintf's "%s": cut to fit, NUL-terminated, NUL-padded
pub fn put_field(f: &mut [u8], s: &str) {
	f.fill(0);
	let n = s.len().min(f.len() - 1);
	f[..n].copy_from_slice(&s.as_bytes()[..n]);
}

#[derive(Clone, Debug)]
pub struct ModuleHeader {
	pub magic: u32,
	pub format: u16,
	pub header_size: u16,
	pub abi: u32,
	pub arch: [u8; 16],
	pub fpu: [u8; 12],
	pub float_abi: [u8; 8],
	pub toolchain: [u8; 24],
	pub image_size: u32,
	pub reloc_count: u32,
	pub entry_offset: u32,
	pub stack_bytes: u32,
	pub hot_bytes: u32,
	pub stream_bytes: u32,
	pub bulk_bytes: u32,
	pub max_voices: i32,
	pub channels: i32,
	pub colour: u32,
	pub schema_hash: u32,
	pub id: [u8; 32],
	pub uid: [u8; 64],
	pub version: [u8; 32],
	pub payload_crc: u32,
	pub reserved: u32,
	pub header_crc: u32,
}

impl Default for ModuleHeader {
	fn default() -> Self {
		Self::read(&[0u8; MODULE_HEADER])
	}
}

impl ModuleHeader {
	pub fn read(p: &[u8]) -> Self {
		let arr = |at: usize, n: usize| p[at..at + n].to_vec();
		Self {
			magic: rd32(p, 0),
			format: rd16(p, 4),
			header_size: rd16(p, 6),
			abi: rd32(p, 8),
			arch: arr(12, 16).try_into().expect("16"),
			fpu: arr(28, 12).try_into().expect("12"),
			float_abi: arr(40, 8).try_into().expect("8"),
			toolchain: arr(48, 24).try_into().expect("24"),
			image_size: rd32(p, 72),
			reloc_count: rd32(p, 76),
			entry_offset: rd32(p, 80),
			stack_bytes: rd32(p, 84),
			hot_bytes: rd32(p, 88),
			stream_bytes: rd32(p, 92),
			bulk_bytes: rd32(p, 96),
			max_voices: rd32(p, 100) as i32,
			channels: rd32(p, 104) as i32,
			colour: rd32(p, 108),
			schema_hash: rd32(p, 112),
			id: arr(116, 32).try_into().expect("32"),
			uid: arr(148, 64).try_into().expect("64"),
			version: arr(212, 32).try_into().expect("32"),
			payload_crc: rd32(p, 244),
			reserved: rd32(p, 248),
			header_crc: rd32(p, 252),
		}
	}
	pub fn bytes(&self) -> [u8; MODULE_HEADER] {
		let mut b = [0u8; MODULE_HEADER];
		let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
		put(0, &self.magic.to_le_bytes());
		put(4, &self.format.to_le_bytes());
		put(6, &self.header_size.to_le_bytes());
		put(8, &self.abi.to_le_bytes());
		put(12, &self.arch);
		put(28, &self.fpu);
		put(40, &self.float_abi);
		put(48, &self.toolchain);
		put(72, &self.image_size.to_le_bytes());
		put(76, &self.reloc_count.to_le_bytes());
		put(80, &self.entry_offset.to_le_bytes());
		put(84, &self.stack_bytes.to_le_bytes());
		put(88, &self.hot_bytes.to_le_bytes());
		put(92, &self.stream_bytes.to_le_bytes());
		put(96, &self.bulk_bytes.to_le_bytes());
		put(100, &self.max_voices.to_le_bytes());
		put(104, &self.channels.to_le_bytes());
		put(108, &self.colour.to_le_bytes());
		put(112, &self.schema_hash.to_le_bytes());
		put(116, &self.id);
		put(148, &self.uid);
		put(212, &self.version);
		put(244, &self.payload_crc.to_le_bytes());
		put(248, &self.reserved.to_le_bytes());
		put(252, &self.header_crc.to_le_bytes());
		b
	}
	/// the header's crc: of its bytes 0..251
	pub fn crc(&self) -> u32 {
		crc32(0, &self.bytes()[..252])
	}
}

/// the package header and its section table checked (package.h's check_package); the reason when not.
/// total: the package's size
pub fn check_package(p: &[u8], total: u32) -> Result<(), String> {
	if p.len() < PACKAGE_HEADER {
		return Err("not a package (short)".into());
	}
	let h = PackageHeader::read(p);
	if h.magic != PACKAGE_MAGIC {
		return Err("not a package".into());
	}
	if crc32(0, &p[..60]) != h.header_crc {
		return Err("package header crc".into());
	}
	if h.format != FORMAT || h.header_size as usize != PACKAGE_HEADER {
		return Err(format!("package format {}, the host reads {FORMAT}", h.format));
	}
	if h.n_sections == 0 || h.n_sections > MAX_SECTIONS || h.table_offset as usize != PACKAGE_HEADER {
		return Err("bad section table".into());
	}
	if total != 0 && h.file_size != total {
		return Err(format!("package size {total}, header says {}", h.file_size));
	}
	let table_end = PACKAGE_HEADER + h.n_sections as usize * SECTION;
	if p.len() < table_end {
		return Err("not a package (short)".into());
	}
	if crc32(0, &p[PACKAGE_HEADER..table_end]) != h.table_crc {
		return Err("section table crc".into());
	}
	let mut at = table_end as u32;
	for i in 0..h.n_sections {
		let s = Section::read(&p[PACKAGE_HEADER + i as usize * SECTION..]);
		if !s.tag.contains(&0) || s.offset < at || !s.offset.is_multiple_of(4) || s.size > h.file_size || s.offset > h.file_size - s.size {
			return Err(format!("bad section {i}"));
		}
		at = s.offset + s.size;
	}
	Ok(())
}

/// every section of a checked package, in table order
pub fn sections(p: &[u8]) -> Vec<Section> {
	let n = rd32(p, 16) as usize;
	(0..n).map(|i| Section::read(&p[PACKAGE_HEADER + i * SECTION..])).collect()
}

/// the section of kind with tag (None: any tag), of a checked package (package.h's find_section)
pub fn find_section(p: &[u8], kind: u32, tag: Option<&str>) -> Option<Section> {
	sections(p).into_iter().find(|s| s.kind == kind && tag.is_none_or(|t| field_is(&s.tag, t)))
}

/// a package written as awva's packager writes one (the tests'): its sections in this order, each
/// at a 4-byte boundary
pub fn write_package(abi: u32, secs: &[(u32, String, Vec<u8>)]) -> Vec<u8> {
	let n = secs.len();
	let mut table = Vec::with_capacity(n * SECTION);
	let mut body: Vec<u8> = Vec::new();
	let at = (PACKAGE_HEADER + n * SECTION) as u32;
	for (kind, tag, bytes) in secs {
		while !(at as usize + body.len()).is_multiple_of(4) {
			body.push(0);
		}
		let mut s =
			Section { kind: *kind, offset: at + body.len() as u32, size: bytes.len() as u32, crc: crc32(0, bytes), ..Default::default() };
		put_field(&mut s.tag, tag);
		table.extend_from_slice(&s.bytes());
		body.extend_from_slice(bytes);
	}
	let mut h = PackageHeader {
		magic: PACKAGE_MAGIC,
		format: FORMAT,
		header_size: PACKAGE_HEADER as u16,
		abi,
		n_sections: n as u32,
		table_offset: PACKAGE_HEADER as u32,
		file_size: at + body.len() as u32,
		table_crc: crc32(0, &table),
		..Default::default()
	};
	h.header_crc = crc32(0, &h.bytes()[..60]);
	let mut out = h.bytes().to_vec();
	out.extend_from_slice(&table);
	out.extend_from_slice(&body);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crc32_is_zlibs() {
		assert_eq!(crc32(0, b"123456789"), 0xCBF4_3926);
		assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xCBF4_3926);
	}

	#[test]
	fn a_package_round_trips() {
		let p = write_package(8, &[(KIND_MANIFEST, "manifest".into(), b"{}".to_vec()), (KIND_PRESET, "01-a".into(), b"xyz".to_vec())]);
		assert_eq!(check_package(&p, p.len() as u32), Ok(()));
		let s = find_section(&p, KIND_PRESET, Some("01-a")).expect("the preset");
		assert_eq!(s.of(&p), b"xyz");
		assert_eq!(s.offset % 4, 0);
		assert!(find_section(&p, KIND_PRESET, Some("01")).is_none());
		let mut bad = p.clone();
		bad[61] ^= 1;
		assert_eq!(check_package(&bad, bad.len() as u32), Err("package header crc".into()));
	}

	#[test]
	fn module_header_round_trips() {
		let mut m = ModuleHeader { magic: MODULE_MAGIC, image_size: 1234, max_voices: -3, ..Default::default() };
		put_field(&mut m.arch, "x86_64-windows");
		let b = m.bytes();
		let r = ModuleHeader::read(&b);
		assert_eq!(r.image_size, 1234);
		assert_eq!(r.max_voices, -3);
		assert!(field_is(&r.arch, "x86_64-windows"));
		assert!(!field_is(&r.arch, "x86_64-window"));
		assert!(!field_is(&r.arch, "x86_64-windowsx"));
	}
}
