// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The wire format: the container's layout, its checks and the relocator of a Cortex-M7 module
//! image, function for function as component/include/nsc/package.h has them (an embedded host's
//! loader reads packages with that header, every other host with this crate). Both give the same
//! verdict in the same words on the same bytes: the golden vectors (component/tests/packages/,
//! written and checked by src/vectors.rs) are read by both test suites. The crate's API (package.rs)
//! is built on these; nothing here is public but the checksum and the board's tag.
//!
//! A package, little-endian, every offset from the start of the file:
//!   package header (64 B)  'NSCP', format, the ABI, the schema hash, the section table's place
//!   section table          n x 48 B: kind, tag, offset, size, crc32; offsets ascending, no overlap,
//!                          no two sections of one kind and tag
//!   sections               kind 1 the manifest (JSON, the first and only there), kind 2 an image
//!                          (tag: its target), kind 3 a preset file (tag: its name; awva-preset/1)
//! An image section is a module header (256 B), then the relocation list (reloc_count words: the
//! places that hold an address, ascending), then the image. On a PC the image is the DLL / dylib /
//! so as it is, with no relocations.
use crate::Error;
use crate::package::{ModuleHeader, Target};

pub(crate) use awva_component::abi::NSC_ABI;

pub(crate) const PACKAGE_MAGIC: u32 = 0x5043_534e; // "NSCP"
pub(crate) const MODULE_MAGIC: u32 = 0x4d43_534e; // "NSCM"
pub(crate) const FORMAT: u16 = 1;
pub(crate) const MAX_SECTIONS: u32 = 32;
/// an embedded host buffers the relocation list before the image
pub(crate) const MAX_RELOCS: u32 = 4096;
pub(crate) const KIND_MANIFEST: u32 = 1;
pub(crate) const KIND_IMAGE: u32 = 2;
pub(crate) const KIND_PRESET: u32 = 3;

pub(crate) const PACKAGE_HEADER: usize = 64;
pub(crate) const SECTION: usize = 48;
pub(crate) const MODULE_HEADER: usize = 256;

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

pub(crate) fn rd32(p: &[u8], at: usize) -> u32 {
	u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}
fn rd16(p: &[u8], at: usize) -> u16 {
	u16::from_le_bytes([p[at], p[at + 1]])
}

/// a fixed string field's bytes: up to its first NUL
fn field(f: &[u8]) -> &[u8] {
	&f[..f.iter().position(|&b| b == 0).unwrap_or(f.len())]
}

/// a fixed string field's text (lossy)
pub(crate) fn field_text(f: &[u8]) -> String {
	String::from_utf8_lossy(field(f)).into_owned()
}

/// a fixed string field: s, NUL-padded, its last byte NUL
pub(crate) fn put_field(f: &mut [u8], s: &str) -> Result<(), Error> {
	if s.len() >= f.len() || s.as_bytes().contains(&0) {
		return Err(Error::Field { text: s.into(), max: f.len() - 1 });
	}
	f.fill(0);
	f[..s.len()].copy_from_slice(s.as_bytes());
	Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PackageHeader {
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

/// a section table's entry (package.h Section)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Entry {
	pub kind: u32,
	pub tag: [u8; 32],
	pub offset: u32,
	pub size: u32,
	pub crc: u32,
}

impl Entry {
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
	/// its bytes in a checked package
	pub fn of<'a>(&self, p: &'a [u8]) -> &'a [u8] {
		&p[self.offset as usize..self.offset as usize + self.size as usize]
	}
}

/// the module header as it is stored (package.h ModuleHeader)
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawModule {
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
	/// crc32 of everything after the header: the relocations, then the image
	pub payload_crc: u32,
	pub reserved: u32,
	/// crc32 of bytes 0..251
	pub header_crc: u32,
}

impl RawModule {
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
	/// a header's fields as stored (Err: a text that doesn't fit its field); its sizes and crcs 0
	pub fn of(h: &ModuleHeader) -> Result<RawModule, Error> {
		let mut m = RawModule::read(&[0u8; MODULE_HEADER]);
		(m.abi, m.entry_offset, m.stack_bytes) = (h.abi, h.entry_offset, h.stack_bytes);
		(m.hot_bytes, m.stream_bytes, m.bulk_bytes) = (h.hot_bytes, h.stream_bytes, h.bulk_bytes);
		(m.max_voices, m.channels, m.colour, m.schema_hash) = (h.max_voices, h.channels, h.colour, h.schema_hash);
		put_field(&mut m.arch, &h.arch)?;
		put_field(&mut m.fpu, &h.fpu)?;
		put_field(&mut m.float_abi, &h.float_abi)?;
		put_field(&mut m.toolchain, &h.toolchain)?;
		put_field(&mut m.id, &h.id)?;
		put_field(&mut m.uid, &h.uid)?;
		put_field(&mut m.version, &h.version)?;
		Ok(m)
	}
	/// its fields as text
	pub fn header(&self) -> ModuleHeader {
		ModuleHeader {
			abi: self.abi,
			arch: field_text(&self.arch),
			fpu: field_text(&self.fpu),
			float_abi: field_text(&self.float_abi),
			toolchain: field_text(&self.toolchain),
			entry_offset: self.entry_offset,
			stack_bytes: self.stack_bytes,
			hot_bytes: self.hot_bytes,
			stream_bytes: self.stream_bytes,
			bulk_bytes: self.bulk_bytes,
			max_voices: self.max_voices,
			channels: self.channels,
			colour: self.colour,
			schema_hash: self.schema_hash,
			id: field_text(&self.id),
			uid: field_text(&self.uid),
			version: field_text(&self.version),
		}
	}
	/// an image section: this header (magic, format, sizes and crcs filled in), then the payload
	/// (the relocation words, then the image)
	pub fn seal(mut self, relocs: &[u32], image: &[u8]) -> Vec<u8> {
		let mut payload: Vec<u8> = relocs.iter().flat_map(|w| w.to_le_bytes()).collect();
		payload.extend_from_slice(image);
		self.magic = MODULE_MAGIC;
		self.format = FORMAT;
		self.header_size = MODULE_HEADER as u16;
		self.image_size = image.len() as u32;
		self.reloc_count = relocs.len() as u32;
		self.payload_crc = crc32(0, &payload);
		self.header_crc = crc32(0, &self.bytes()[..252]);
		let mut out = self.bytes().to_vec();
		out.extend_from_slice(&payload);
		out
	}
}

/// the package header and its section table: the first 64 + n * 48 bytes of a package (package.h
/// check_package). total: the package's size when known (0: streaming, the size is checked later).
pub(crate) fn check_package(p: &[u8], total: u32) -> Result<(), Error> {
	if p.len() < PACKAGE_HEADER {
		return Err(Error::Short);
	}
	let h = PackageHeader::read(p);
	if h.magic != PACKAGE_MAGIC {
		return Err(Error::NotAPackage);
	}
	if crc32(0, &p[..60]) != h.header_crc {
		return Err(Error::HeaderCrc);
	}
	if h.format != FORMAT || h.header_size as usize != PACKAGE_HEADER {
		return Err(Error::Format(h.format));
	}
	if h.n_sections == 0 || h.n_sections > MAX_SECTIONS || h.table_offset as usize != PACKAGE_HEADER {
		return Err(Error::BadTable);
	}
	if total != 0 && h.file_size != total {
		return Err(Error::Size { file: total, header: h.file_size });
	}
	let table_end = PACKAGE_HEADER + h.n_sections as usize * SECTION;
	if p.len() < table_end {
		return Err(Error::Short);
	}
	if crc32(0, &p[PACKAGE_HEADER..table_end]) != h.table_crc {
		return Err(Error::TableCrc);
	}
	// each section: a known kind, the manifest first and only there, no two of one kind and tag,
	// its tag terminated, its bytes 4-byte aligned, after the one before and inside the file
	let entry = |i: u32| Entry::read(&p[PACKAGE_HEADER + i as usize * SECTION..]);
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
			return Err(Error::BadSection(i));
		}
		at = s.offset + s.size;
	}
	Ok(())
}

/// the section table's entries of a checked package, in table order
pub(crate) fn entries(p: &[u8]) -> Vec<Entry> {
	let n = rd32(p, 16) as usize;
	(0..n).map(|i| Entry::read(&p[PACKAGE_HEADER + i * SECTION..])).collect()
}

/// a module header against the target (package.h check_module): its own integrity
/// (check_module_header), then whether the target takes it (check_fit)
pub(crate) fn check_module(m: &RawModule, size: u32, t: &Target) -> Result<(), Error> {
	check_module_header(m, size)?;
	check_fit(&m.header(), m.image_size, t)
}

/// a module header's integrity, whatever the target: its magic and crc, its format, its fields
/// terminated and an id, its relocations, its sizes (size: the image section's; 0: not known yet),
/// its entry, its channels
pub(crate) fn check_module_header(m: &RawModule, size: u32) -> Result<(), Error> {
	if m.magic != MODULE_MAGIC {
		return Err(Error::NotAModule);
	}
	if crc32(0, &m.bytes()[..252]) != m.header_crc {
		return Err(Error::ModuleHeaderCrc);
	}
	if m.format != FORMAT || m.header_size as usize != MODULE_HEADER {
		return Err(Error::ModuleFormat(m.format));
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
		return Err(Error::BadModuleHeader);
	}
	if m.reloc_count > MAX_RELOCS {
		return Err(Error::Relocations(m.reloc_count));
	}
	if size != 0 && size as u64 != MODULE_HEADER as u64 + 4 * m.reloc_count as u64 + m.image_size as u64 {
		return Err(Error::ImageSize);
	}
	if m.image_size == 0 || (m.entry_offset & !1) >= m.image_size {
		return Err(Error::Entry);
	}
	if m.channels != 1 && m.channels != 2 {
		return Err(Error::Channels(m.channels));
	}
	Ok(())
}

/// whether the target takes a module: its ABI (the host's), architecture, FPU and float ABI, then
/// its regions, image, stack and voices
pub(crate) fn check_fit(m: &ModuleHeader, image_size: u32, t: &Target) -> Result<(), Error> {
	if m.abi != NSC_ABI {
		return Err(Error::Abi { module: m.abi, host: NSC_ABI });
	}
	if m.arch != t.arch {
		return Err(Error::Arch { module: m.arch.clone(), target: t.arch.clone() });
	}
	if m.fpu != t.fpu {
		return Err(Error::Fpu { module: m.fpu.clone(), target: t.fpu.clone() });
	}
	if m.float_abi != t.float_abi {
		return Err(Error::FloatAbi { module: m.float_abi.clone(), target: t.float_abi.clone() });
	}
	for (region, need, max) in
		[("hot", m.hot_bytes, t.hot_max), ("stream", m.stream_bytes, t.stream_max), ("bulk", m.bulk_bytes, t.bulk_max)]
	{
		if need > max {
			return Err(Error::Region { region, need, max });
		}
	}
	if image_size > t.image_max {
		return Err(Error::ImageTooLarge { size: image_size, max: t.image_max });
	}
	if t.stack_max != 0 && m.stack_bytes == 0 {
		return Err(Error::StackNotMeasured);
	}
	if t.stack_max != 0 && m.stack_bytes > t.stack_max {
		return Err(Error::Stack { need: m.stack_bytes, max: t.stack_max });
	}
	if m.max_voices < t.voices {
		return Err(Error::Voices { module: m.max_voices, host: t.voices });
	}
	Ok(())
}

// The relocation list: entries in ascending order of their place in the image, each a word whose
// bits 0..29 are the place's offset and bits 30..31 its kind:
//   RELOC_ABS32  the 32-bit word there holds an address: the base is added to it. Word-aligned.
//   RELOC_MOVW   a Thumb-2 MOVW (T3) that loads the low half of an address, and
//   RELOC_MOVT   a Thumb-2 MOVT (T1) that loads the high half: the entry's next word is the address
//                as linked (at 0), and the instruction's 16-bit immediate becomes that half of
//                address + base. Halfword-aligned; may straddle two of the relocator's chunks.
pub(crate) const RELOC_ABS32: u32 = 0;
pub(crate) const RELOC_MOVW: u32 = 1;
pub(crate) const RELOC_MOVT: u32 = 2;
const RELOC_OFFSET: u32 = 0x3fff_ffff;
const fn reloc_kind(w: u32) -> u32 {
	w >> 30
}
/// the words an entry takes
const fn reloc_words(w: u32) -> u32 {
	if reloc_kind(w) == RELOC_ABS32 { 1 } else { 2 }
}

/// the relocation list (count words): whole entries, ascending, each place (4 bytes, whatever its
/// kind) inside the image and clear of the one before, each MOVW/MOVT's address inside the image
/// too (package.h check_relocs)
pub(crate) fn check_relocs(relocs: &[u8], count: u32, image_size: u32) -> Result<(), Error> {
	let mut last = 0u32;
	let mut i = 0u32;
	while i < count {
		let w = rd32(relocs, 4 * i as usize);
		let (o, kind) = (w & RELOC_OFFSET, reloc_kind(w));
		let align = if kind == RELOC_ABS32 { 4 } else { 2 };
		if kind > RELOC_MOVT || !o.is_multiple_of(align) || image_size < 4 || o > image_size - 4 || (i != 0 && o < last + 4) {
			return Err(Error::RelocOffset);
		}
		if kind != RELOC_ABS32 && (i + 1 >= count || rd32(relocs, 4 * (i + 1) as usize) > image_size) {
			return Err(Error::RelocAddress);
		}
		last = o;
		i += reloc_words(w);
	}
	Ok(())
}

/// a Thumb-2 MOVW/MOVT's halfword at its place: its bits of the 16-bit immediate v (imm4:i:imm3:imm8)
/// in place of the ones there; h 0 is the first halfword (i, imm4), 1 the second (imm3, imm8)
const fn movw_movt_half(x: u16, h: u32, v: u32) -> u16 {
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
pub(crate) fn relocate(dst: &mut [u8], src: &[u8], at: u32, relocs: &[u8], count: u32, next: &mut u32, base: u32) {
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

/// A package's bytes: the header, the section table, the sections in this order (kind, tag,
/// bytes), each at a 4-byte boundary. Err for a tag that doesn't fit or more than 32 sections;
/// nothing else is checked (the golden vectors write damaged packages with it).
pub(crate) fn write_package(abi: u32, schema_hash: u32, secs: &[(u32, &str, &[u8])]) -> Result<Vec<u8>, Error> {
	let n = secs.len();
	if n == 0 || n > MAX_SECTIONS as usize {
		return Err(Error::Sections(n));
	}
	let mut table = Vec::with_capacity(n * SECTION);
	let mut body: Vec<u8> = Vec::new();
	let at = PACKAGE_HEADER + n * SECTION;
	for &(kind, tag, bytes) in secs {
		while !(at + body.len()).is_multiple_of(4) {
			body.push(0);
		}
		let size = u32::try_from(bytes.len()).map_err(|_| Error::TooLarge)?;
		let mut s = Entry { kind, offset: (at + body.len()) as u32, size, crc: crc32(0, bytes), ..Default::default() };
		put_field(&mut s.tag, tag)?;
		table.extend_from_slice(&s.bytes());
		body.extend_from_slice(bytes);
	}
	let size = u32::try_from(at + body.len()).map_err(|_| Error::TooLarge)?;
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
			Err(Error::BadSection(2))
		);
		assert_eq!(ok(&[(KIND_PRESET, "a", b"1"), (KIND_MANIFEST, "manifest", b"{}")]), Err(Error::BadSection(0)));
		assert_eq!(ok(&[(KIND_MANIFEST, "manifest", b"{}"), (KIND_MANIFEST, "more", b"{}")]), Err(Error::BadSection(1)));
		assert_eq!(ok(&[(KIND_MANIFEST, "manifest", b"{}"), (4, "x", b"1")]), Err(Error::BadSection(1)));
	}

	#[test]
	fn a_field_is_its_text_nul_padded() {
		let mut f = [0u8; 16];
		put_field(&mut f, "x86_64-windows").expect("fits");
		assert_eq!(field_text(&f), "x86_64-windows");
		assert_eq!(put_field(&mut f, "0123456789abcdef"), Err(Error::Field { text: "0123456789abcdef".into(), max: 15 }));
		assert!(put_field(&mut f, "a\0b").is_err());
	}
}
