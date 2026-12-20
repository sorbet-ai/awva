// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The container: its layout, its checks and the relocator of a Cortex-M7 module image, as
//! component/include/nsc/package.h has them (an embedded host's loader reads packages with that
//! header, every other host with this crate). Both give the same verdict in the same words on the
//! same bytes: component/tests/packages/ (the golden vectors, written by this crate's writer) are
//! read by both test suites.
//!
//! A package, little-endian, every offset from the start of the file:
//!   package header (64 B)  'NSCP', format, the ABI, the schema hash, the section table's place
//!   section table          n x 48 B: kind, tag, offset, size, crc32; offsets ascending, no overlap,
//!                          no two sections of one kind and tag
//!   sections               kind 1 the manifest (JSON, the first), kind 2 an image (tag: its target),
//!                          kind 3 a preset file (tag: its name; awva-preset/1)
//! An image section is a module header (256 B), then the relocation list (reloc_count words: the
//! places that hold an address, ascending), then the image. On a PC the image is the DLL / dylib /
//! so as it is, with no relocations.

pub use awva_component::abi::NSC_ABI;

pub const PACKAGE_MAGIC: u32 = 0x5043_534e; // "NSCP"
pub const MODULE_MAGIC: u32 = 0x4d43_534e; // "NSCM"
pub const FORMAT: u16 = 1;
pub const MAX_SECTIONS: u32 = 32;
/// an embedded host buffers the relocation list before the image
pub const MAX_RELOCS: u32 = 4096;
pub const KIND_MANIFEST: u32 = 1;
pub const KIND_IMAGE: u32 = 2;
pub const KIND_PRESET: u32 = 3;

pub const PACKAGE_HEADER: usize = 64;
pub const SECTION: usize = 48;
pub const MODULE_HEADER: usize = 256;

/// the board's image tag (its module header's arch is "armv7em")
pub const BOARD_TAG: &str = "armv7em-fpv5-d16-softfp";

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

pub fn rd32(p: &[u8], at: usize) -> u32 {
	u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}
fn rd16(p: &[u8], at: usize) -> u16 {
	u16::from_le_bytes([p[at], p[at + 1]])
}

/// a fixed string field's text: up to its first NUL
pub fn field(f: &[u8]) -> &[u8] {
	let n = f.iter().position(|&b| b == 0).unwrap_or(f.len());
	&f[..n]
}

/// a fixed string field as text (lossy)
pub fn field_text(f: &[u8]) -> String {
	String::from_utf8_lossy(field(f)).into_owned()
}

/// strncmp(field, s, N) == 0 (package.h's field_is)
pub fn field_is(f: &[u8], s: &str) -> bool {
	let s = s.as_bytes();
	let n = f.len();
	let s_cut = &s[..s.len().min(n)];
	field(f) == s_cut && (s.len() >= n || field(f).len() == s.len())
}

/// a fixed string field: s, NUL-padded, its last byte NUL; Err when it doesn't fit
pub fn put_field(f: &mut [u8], s: &str) -> Result<(), String> {
	if s.len() >= f.len() || s.as_bytes().contains(&0) {
		return Err(format!("'{s}' is longer than {} bytes", f.len() - 1));
	}
	f.fill(0);
	f[..s.len()].copy_from_slice(s.as_bytes());
	Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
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
		field_text(&self.tag)
	}
	/// the section's bytes in a checked package
	pub fn of<'a>(&self, p: &'a [u8]) -> &'a [u8] {
		&p[self.offset as usize..self.offset as usize + self.size as usize]
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleHeader {
	pub magic: u32,
	pub format: u16,
	pub header_size: u16,
	pub abi: u32,
	/// "armv7em", "x86_64-windows", "arm64-macos", "x86_64-macos", "x86_64-linux"
	pub arch: [u8; 16],
	/// "fpv5-d16"; "" on a PC
	pub fpu: [u8; 12],
	/// "softfp"; "" on a PC
	pub float_abi: [u8; 8],
	pub toolchain: [u8; 24],
	pub image_size: u32,
	pub reloc_count: u32,
	/// nsc_entry from the image's start (Thumb bit set on Arm; 0 on a PC)
	pub entry_offset: u32,
	/// the deepest stack of the component's functions (0: not measured)
	pub stack_bytes: u32,
	pub hot_bytes: u32,
	pub stream_bytes: u32,
	pub bulk_bytes: u32,
	pub max_voices: i32,
	pub channels: i32,
	/// 0xrrggbb
	pub colour: u32,
	pub schema_hash: u32,
	pub id: [u8; 32],
	pub uid: [u8; 64],
	pub version: [u8; 32],
	/// crc32 of everything after the header: the relocations, then the image
	pub payload_crc: u32,
	pub reserved: u32,
	/// crc32 of bytes 0..251
	pub header_crc: u32,
}

impl Default for ModuleHeader {
	fn default() -> Self {
		Self::read(&[0u8; MODULE_HEADER])
	}
}

impl ModuleHeader {
	pub fn read(p: &[u8]) -> Self {
		fn arr<const N: usize>(p: &[u8], at: usize) -> [u8; N] {
			p[at..at + N].try_into().expect("a fixed field")
		}
		Self {
			magic: rd32(p, 0),
			format: rd16(p, 4),
			header_size: rd16(p, 6),
			abi: rd32(p, 8),
			arch: arr(p, 12),
			fpu: arr(p, 28),
			float_abi: arr(p, 40),
			toolchain: arr(p, 48),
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
			id: arr(p, 116),
			uid: arr(p, 148),
			version: arr(p, 212),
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
	/// an image section: this header (magic, format and crcs filled in), then the payload (the
	/// relocation words, then the image)
	pub fn seal(mut self, payload: &[u8]) -> Vec<u8> {
		self.magic = MODULE_MAGIC;
		self.format = FORMAT;
		self.header_size = MODULE_HEADER as u16;
		self.payload_crc = crc32(0, payload);
		self.header_crc = crc32(0, &self.bytes()[..252]);
		let mut out = self.bytes().to_vec();
		out.extend_from_slice(payload);
		out
	}
}

/// the package header and its section table: the first 64 + n * 48 bytes of a package (package.h
/// check_package). total: the package's size when known (0: streaming, the size is checked later).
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
	// each section: a known kind, the manifest first and only there, no two of one kind and tag,
	// its tag terminated, its bytes 4-byte aligned, after the one before and inside the file
	let entry = |i: u32| Section::read(&p[PACKAGE_HEADER + i as usize * SECTION..]);
	let mut at = table_end as u32;
	for i in 0..h.n_sections {
		let s = entry(i);
		let known = (KIND_MANIFEST..=KIND_PRESET).contains(&s.kind) && (s.kind == KIND_MANIFEST) == (i == 0);
		let twice = (0..i).map(entry).any(|o| o.kind == s.kind && field(&o.tag) == field(&s.tag));
		if !known
			|| twice
			|| !s.tag.contains(&0)
			|| s.offset < at
			|| !s.offset.is_multiple_of(4)
			|| s.size > h.file_size
			|| s.offset > h.file_size - s.size
		{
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

/// the section of kind with tag (None: any tag), of a checked package (package.h find_section)
pub fn find_section(p: &[u8], kind: u32, tag: Option<&str>) -> Option<Section> {
	sections(p).into_iter().find(|s| s.kind == kind && tag.is_none_or(|t| field_is(&s.tag, t)))
}

/// a whole package checked: the container, then every section's crc (a host that has the whole
/// file; an embedded host streams it and checks each section as it passes)
pub fn check_file(p: &[u8]) -> Result<(), String> {
	check_package(p, u32::try_from(p.len()).unwrap_or(u32::MAX))?;
	for s in sections(p) {
		if crc32(0, s.of(p)) != s.crc {
			return Err(format!("section {}: crc", s.tag()));
		}
	}
	Ok(())
}

/// What a target is: the image it takes and what it has room for (package.h Target)
#[derive(Clone, Debug)]
pub struct Target {
	/// the image section it takes: "armv7em-fpv5-d16-softfp", "x86_64-windows", ...
	pub tag: String,
	/// the module header's arch
	pub arch: String,
	/// "" on a PC
	pub fpu: String,
	/// "" on a PC
	pub float_abi: String,
	pub hot_max: u32,
	pub stream_max: u32,
	pub bulk_max: u32,
	/// 0: not checked (a PC's images aren't measured)
	pub stack_max: u32,
	/// the host's voices: a module must take at least this many
	pub voices: i32,
	/// the largest image it takes (an embedded host's slot)
	pub image_max: u32,
}

impl Target {
	/// a PC's: its tag is its arch, no FPU or float ABI of its own, room for any regions
	pub fn pc(tag: &str) -> Target {
		Target {
			tag: tag.into(),
			arch: tag.into(),
			fpu: String::new(),
			float_abi: String::new(),
			hot_max: u32::MAX,
			stream_max: u32::MAX,
			bulk_max: u32::MAX,
			stack_max: 0,
			voices: 1,
			image_max: u32::MAX,
		}
	}
}

/// "1 KB": bytes in whole KB, rounded up (package.h Reason::kb)
fn kb(bytes: u32) -> String {
	format!("{} KB", bytes.div_ceil(1024))
}

fn or_none(f: &[u8]) -> String {
	if field(f).is_empty() { "none".into() } else { field_text(f) }
}

fn str_or_none(s: &str) -> &str {
	if s.is_empty() { "none" } else { s }
}

/// a module header against the target: its own integrity, then ABI, architecture, float ABI,
/// regions, image, stack and voices (package.h check_module). size: the image section's size (0: not
/// known yet).
pub fn check_module(m: &ModuleHeader, size: u32, t: &Target) -> Result<(), String> {
	if m.magic != MODULE_MAGIC {
		return Err("not a module".into());
	}
	if crc32(0, &m.bytes()[..252]) != m.header_crc {
		return Err("module header crc".into());
	}
	if m.format != FORMAT || m.header_size as usize != MODULE_HEADER {
		return Err(format!("module format {}, the host reads {FORMAT}", m.format));
	}
	let terminated = |f: &[u8]| f.contains(&0);
	if !terminated(&m.arch)
		|| !terminated(&m.fpu)
		|| !terminated(&m.float_abi)
		|| !terminated(&m.toolchain)
		|| !terminated(&m.id)
		|| !terminated(&m.uid)
		|| !terminated(&m.version)
		|| m.id[0] == 0
	{
		return Err("bad module header".into());
	}
	if m.abi != NSC_ABI {
		return Err(format!("abi {}, the host has {NSC_ABI}", m.abi));
	}
	if !field_is(&m.arch, &t.arch) {
		return Err(format!("arch {}, this is {}", field_text(&m.arch), t.arch));
	}
	if !field_is(&m.fpu, &t.fpu) {
		return Err(format!("fpu {}, this has {}", or_none(&m.fpu), str_or_none(&t.fpu)));
	}
	if !field_is(&m.float_abi, &t.float_abi) {
		return Err(format!("float abi {}, this is {}", or_none(&m.float_abi), str_or_none(&t.float_abi)));
	}
	if m.reloc_count > MAX_RELOCS {
		return Err(format!("relocations {} > {MAX_RELOCS}", m.reloc_count));
	}
	if size != 0 && size as u64 != MODULE_HEADER as u64 + 4 * m.reloc_count as u64 + m.image_size as u64 {
		return Err("image size".into());
	}
	if m.image_size == 0 || (m.entry_offset & !1) >= m.image_size {
		return Err("entry out of range".into());
	}
	if m.hot_bytes > t.hot_max {
		return Err(format!("hot {} > {}", kb(m.hot_bytes), kb(t.hot_max)));
	}
	if m.stream_bytes > t.stream_max {
		return Err(format!("stream {} > {}", kb(m.stream_bytes), kb(t.stream_max)));
	}
	if m.bulk_bytes > t.bulk_max {
		return Err(format!("bulk {} > {}", kb(m.bulk_bytes), kb(t.bulk_max)));
	}
	if m.image_size > t.image_max {
		return Err(format!("image {} > {}", m.image_size, t.image_max));
	}
	if t.stack_max != 0 && m.stack_bytes == 0 {
		return Err("stack not measured".into());
	}
	if t.stack_max != 0 && m.stack_bytes > t.stack_max {
		return Err(format!("stack {} > {}", m.stack_bytes, t.stack_max));
	}
	if m.max_voices < t.voices {
		return Err(format!("voices {} < {}", m.max_voices as u32, t.voices as u32));
	}
	if m.channels != 1 && m.channels != 2 {
		return Err(format!("channels {}", m.channels as u32));
	}
	Ok(())
}

/// A checked package's image for the target: its section found, its module header checked
/// (check_module), its payload's crc and its relocation list (check_relocs). The header and the
/// section's bytes.
pub fn image_for<'a>(p: &'a [u8], t: &Target) -> Result<(ModuleHeader, &'a [u8]), String> {
	let s = find_section(p, KIND_IMAGE, Some(&t.tag)).ok_or_else(|| format!("no image for this target ({})", t.tag))?;
	let img = s.of(p);
	if img.len() < MODULE_HEADER {
		return Err("not a module".into());
	}
	let m = ModuleHeader::read(img);
	check_module(&m, s.size, t)?;
	if crc32(0, &img[MODULE_HEADER..]) != m.payload_crc {
		return Err("image crc".into());
	}
	let relocs = &img[MODULE_HEADER..MODULE_HEADER + 4 * m.reloc_count as usize];
	check_relocs(relocs, m.reloc_count, m.image_size)?;
	Ok((m, img))
}

// The relocation list: entries in ascending order of their place in the image, each a word whose
// bits 0..29 are the place's offset and bits 30..31 its kind:
//   RELOC_ABS32  the 32-bit word there holds an address: the base is added to it. Word-aligned.
//   RELOC_MOVW   a Thumb-2 MOVW (T3) that loads the low half of an address, and
//   RELOC_MOVT   a Thumb-2 MOVT (T1) that loads the high half: the entry's next word is the address
//                as linked (at 0), and the instruction's 16-bit immediate becomes that half of
//                address + base. Halfword-aligned; may straddle two of the relocator's chunks.
pub const RELOC_ABS32: u32 = 0;
pub const RELOC_MOVW: u32 = 1;
pub const RELOC_MOVT: u32 = 2;
pub const RELOC_OFFSET: u32 = 0x3fff_ffff;
pub const fn reloc_kind(w: u32) -> u32 {
	w >> 30
}
/// the words an entry takes
pub const fn reloc_words(w: u32) -> u32 {
	if reloc_kind(w) == RELOC_ABS32 { 1 } else { 2 }
}

/// the relocation list (count words): whole entries, ascending, each place (4 bytes, whatever its
/// kind) inside the image and clear of the one before, each MOVW/MOVT's address inside the image
/// too (package.h check_relocs)
pub fn check_relocs(relocs: &[u8], count: u32, image_size: u32) -> Result<(), String> {
	let mut last = 0u32;
	let mut i = 0u32;
	while i < count {
		let w = rd32(relocs, 4 * i as usize);
		let (o, kind) = (w & RELOC_OFFSET, reloc_kind(w));
		let align = if kind == RELOC_ABS32 { 4 } else { 2 };
		if kind > RELOC_MOVT || !o.is_multiple_of(align) || image_size < 4 || o > image_size - 4 || (i != 0 && o < last + 4) {
			return Err("relocation offset out of range".into());
		}
		if kind != RELOC_ABS32 && (i + 1 >= count || rd32(relocs, 4 * (i + 1) as usize) > image_size) {
			return Err("relocation address out of range".into());
		}
		last = o;
		i += reloc_words(w);
	}
	Ok(())
}

/// a Thumb-2 MOVW/MOVT's halfword at its place: its bits of the 16-bit immediate v (imm4:i:imm3:imm8)
/// in place of the ones there; h 0 is the first halfword (i, imm4), 1 the second (imm3, imm8)
pub const fn movw_movt_half(x: u16, h: u32, v: u32) -> u16 {
	if h == 0 {
		((x as u32 & !0x040f) | ((v >> 1) & 0x0400) | ((v >> 12) & 0xf)) as u16
	} else {
		((x as u32 & !0x70ff) | ((v << 4) & 0x7000) | (v & 0xff)) as u16
	}
}

/// The relocator, streaming: the image's bytes [at, at + src.len()) copied to dst with base added
/// to every address among them (package.h relocate). Chunks start on a word boundary (a word is
/// never split; a MOVW/MOVT may be: each of its halfwords is written in its own chunk); next is the
/// first entry not yet passed (0 at the start).
pub fn relocate(dst: &mut [u8], src: &[u8], at: u32, relocs: &[u8], count: u32, next: &mut u32, base: u32) {
	let n = src.len() as u32;
	dst[..src.len()].copy_from_slice(src);
	while *next < count {
		let w = rd32(relocs, 4 * *next as usize);
		let (o, kind) = (w & RELOC_OFFSET, reloc_kind(w));
		if o >= at + n {
			break;
		}
		if kind == RELOC_ABS32 {
			let p = (o - at) as usize;
			let x = rd32(dst, p).wrapping_add(base);
			dst[p..p + 4].copy_from_slice(&x.to_le_bytes());
		} else {
			let a = rd32(relocs, 4 * (*next + 1) as usize).wrapping_add(base);
			let v = if kind == RELOC_MOVW { a & 0xffff } else { a >> 16 };
			for h in 0..2u32 {
				let p = o + 2 * h;
				if p < at || p >= at + n {
					continue; // (that halfword is in another chunk)
				}
				let q = (p - at) as usize;
				let x = movw_movt_half(u16::from_le_bytes([dst[q], dst[q + 1]]), h, v);
				dst[q..q + 2].copy_from_slice(&x.to_le_bytes());
			}
			if o + 4 > at + n {
				break; // (its second halfword is in the next chunk: the entry stays)
			}
		}
		*next += reloc_words(w);
	}
}

/// A package written: the header, the section table, the sections in this order (kind, tag,
/// bytes), each at a 4-byte boundary. Err for a tag that doesn't fit or more than 32 sections.
pub fn write_package(abi: u32, schema_hash: u32, secs: &[(u32, &str, &[u8])]) -> Result<Vec<u8>, String> {
	let n = secs.len();
	if n == 0 || n > MAX_SECTIONS as usize {
		return Err(format!("{n} sections: a package has 1 to {MAX_SECTIONS}"));
	}
	let mut table = Vec::with_capacity(n * SECTION);
	let mut body: Vec<u8> = Vec::new();
	let at = PACKAGE_HEADER + n * SECTION;
	for &(kind, tag, bytes) in secs {
		while !(at + body.len()).is_multiple_of(4) {
			body.push(0);
		}
		let mut s =
			Section { kind, offset: (at + body.len()) as u32, size: bytes.len() as u32, crc: crc32(0, bytes), ..Default::default() };
		put_field(&mut s.tag, tag)?;
		table.extend_from_slice(&s.bytes());
		body.extend_from_slice(bytes);
	}
	let size = u32::try_from(at + body.len()).map_err(|_| "a package over 4 GB".to_string())?;
	let mut h = PackageHeader {
		magic: PACKAGE_MAGIC,
		format: FORMAT,
		header_size: PACKAGE_HEADER as u16,
		abi,
		schema_hash,
		n_sections: n as u32,
		table_offset: PACKAGE_HEADER as u32,
		file_size: size,
		table_crc: crc32(0, &table),
		header_crc: 0,
	};
	h.header_crc = crc32(0, &h.bytes()[..60]);
	let mut out = h.bytes().to_vec();
	out.extend_from_slice(&table);
	out.extend_from_slice(&body);
	Ok(out)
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
		let p = write_package(8, 0, &[(KIND_MANIFEST, "manifest", b"{}"), (KIND_PRESET, "01-a", b"xyz")]).expect("written");
		assert_eq!(check_file(&p), Ok(()));
		let s = find_section(&p, KIND_PRESET, Some("01-a")).expect("the preset");
		assert_eq!(s.of(&p), b"xyz");
		assert_eq!(s.offset % 4, 0);
		assert!(find_section(&p, KIND_PRESET, Some("01")).is_none());
		let mut bad = p.clone();
		bad[61] ^= 1;
		assert_eq!(check_package(&bad, bad.len() as u32), Err("package header crc".into()));
	}

	#[test]
	fn a_table_has_the_manifest_first_and_once_known_kinds_and_no_two_sections_alike() {
		let ok = |secs: &[(u32, &str, &[u8])]| {
			let p = write_package(8, 0, secs).expect("written");
			check_package(&p, p.len() as u32)
		};
		assert_eq!(
			ok(&[(KIND_MANIFEST, "manifest", b"{}"), (KIND_PRESET, "a", b"1"), (KIND_PRESET, "b", b"2"), (KIND_IMAGE, "a", b"3")]),
			Ok(())
		);
		assert_eq!(
			ok(&[(KIND_MANIFEST, "manifest", b"{}"), (KIND_PRESET, "a", b"1"), (KIND_PRESET, "a", b"2")]),
			Err("bad section 2".into())
		);
		assert_eq!(ok(&[(KIND_PRESET, "a", b"1"), (KIND_MANIFEST, "manifest", b"{}")]), Err("bad section 0".into()));
		assert_eq!(ok(&[(KIND_MANIFEST, "manifest", b"{}"), (KIND_MANIFEST, "more", b"{}")]), Err("bad section 1".into()));
		assert_eq!(ok(&[(KIND_MANIFEST, "manifest", b"{}"), (4, "x", b"1")]), Err("bad section 1".into()));
	}

	#[test]
	fn fields_are_strncmp() {
		let mut f = [0u8; 16];
		put_field(&mut f, "x86_64-windows").expect("fits");
		assert!(field_is(&f, "x86_64-windows"));
		assert!(!field_is(&f, "x86_64-window"));
		assert!(!field_is(&f, "x86_64-windowsx"));
		assert!(put_field(&mut f, "0123456789abcdef").is_err());
	}
}
