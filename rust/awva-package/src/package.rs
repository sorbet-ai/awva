// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A package as values: read from its bytes only through its checks (Package::parse: the
//! container, every section's crc, the manifest), its image for a target only through the
//! target's (Package::image), written only as every reader reads it (Package::write).
use crate::Error;
use crate::format::*;
use crate::json::{self, Value};

/// the manifest's format
pub const PACKAGE_FORMAT: &str = "awva-package/2";

/// a section's kind
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
	/// the manifest (JSON): the first section, and only there
	Manifest,
	/// an image, its tag the target
	Image,
	/// a preset file (awva-preset/1), its tag its name
	Preset,
}

impl Kind {
	fn of(k: u32) -> Kind {
		match k {
			KIND_MANIFEST => Kind::Manifest,
			KIND_IMAGE => Kind::Image,
			_ => Kind::Preset, // (check_package refuses every other)
		}
	}
	fn code(self) -> u32 {
		match self {
			Kind::Manifest => KIND_MANIFEST,
			Kind::Image => KIND_IMAGE,
			Kind::Preset => KIND_PRESET,
		}
	}
}

/// a section of a checked package: its bytes' crc checked
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section<'a> {
	pub kind: Kind,
	pub tag: String,
	pub bytes: &'a [u8],
}

/// What a target is: the image it takes and what it has room for (package.h Target)
#[derive(Clone, Debug, PartialEq, Eq)]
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
	/// a PC's: its tag is its arch, no FPU or float ABI of its own, room for any regions and image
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

/// An image's module header: what the image is, what it is built for and what it needs (its
/// sizes and crcs are the image section's own: Image)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleHeader {
	pub abi: u32,
	/// "armv7em", "x86_64-windows", "arm64-macos", "x86_64-macos", "x86_64-linux" (15 bytes at most)
	pub arch: String,
	/// "fpv5-d16"; "" on a PC (11 bytes at most)
	pub fpu: String,
	/// "softfp"; "" on a PC (7 bytes at most)
	pub float_abi: String,
	/// "gcc 14.2.1" (23 bytes at most)
	pub toolchain: String,
	/// nsc_entry from the image's start (Thumb bit set on Arm; 0 on a PC)
	pub entry_offset: u32,
	/// the deepest stack of the component's functions (0: not measured)
	pub stack_bytes: u32,
	pub hot_bytes: u32,
	pub stream_bytes: u32,
	pub bulk_bytes: u32,
	pub max_voices: i32,
	/// 1 or 2
	pub channels: i32,
	/// 0xrrggbb
	pub colour: u32,
	pub schema_hash: u32,
	/// the engine's id (31 bytes at most, not empty)
	pub id: String,
	/// 63 bytes at most
	pub uid: String,
	/// 31 bytes at most
	pub version: String,
}

/// An image section (an image payload, .nscm, as a file): its module header, its relocation list
/// (an embedded module's; a PC's has none) and the image itself (the module linked at 0, or a PC's
/// library as it is)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image<'a> {
	pub header: ModuleHeader,
	pub relocs: Vec<u32>,
	pub code: &'a [u8],
}

impl<'a> Image<'a> {
	/// an image section's bytes, checked whole: its module header's integrity (whatever the
	/// target), its payload's crc and its relocation list
	pub fn parse(b: &'a [u8]) -> Result<Image<'a>, Error> {
		let m = module_of(b)?;
		check_module_header(&m, section_size(b)?)?;
		Image::checked(&m, b)
	}

	/// the payload's crc and the relocation list of a module header checked against b's size
	fn checked(m: &RawModule, b: &'a [u8]) -> Result<Image<'a>, Error> {
		if crc32(0, &b[MODULE_HEADER..]) != m.payload_crc {
			return Err(Error::ImageCrc);
		}
		let (relocs, code) = b[MODULE_HEADER..].split_at(4 * m.reloc_count as usize);
		check_relocs(relocs, m.reloc_count, m.image_size)?;
		Ok(Image { header: m.header(), relocs: relocs.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect(), code })
	}

	/// whether the target takes it: its ABI, architecture, FPU, float ABI, regions, image, stack and
	/// voices (package.h check_module's part after the header's own integrity)
	pub fn check(&self, t: &Target) -> Result<(), Error> {
		check_fit(&self.header, self.code.len().try_into().map_err(|_| Error::TooLarge)?, t)
	}

	/// the image section's bytes: its module header (sizes and crcs filled in), its relocation
	/// list, the image; checked as every reader checks them (Image::parse)
	pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
		u32::try_from(self.code.len()).map_err(|_| Error::TooLarge)?;
		let b = RawModule::of(&self.header)?.seal(&self.relocs, self.code);
		Image::parse(&b)?;
		Ok(b)
	}

	/// the image as an embedded host places it at base: every address in it moved by base
	/// (package.h relocate)
	pub fn relocated(&self, base: u32) -> Vec<u8> {
		let words: Vec<u8> = self.relocs.iter().flat_map(|w| w.to_le_bytes()).collect();
		let mut out = vec![0u8; self.code.len()];
		relocate(&mut out, self.code, 0, &words, self.relocs.len() as u32, &mut 0, base);
		out
	}

	/// crc32 of the relocation list and the image (the module header's payload crc)
	pub fn crc(&self) -> u32 {
		let words: Vec<u8> = self.relocs.iter().flat_map(|w| w.to_le_bytes()).collect();
		crc32(crc32(0, &words), self.code)
	}
}

/// the module header at the start of an image section (Err: shorter than one)
fn module_of(b: &[u8]) -> Result<RawModule, Error> {
	if b.len() < MODULE_HEADER {
		return Err(Error::NotAModule);
	}
	Ok(RawModule::read(b))
}

fn section_size(b: &[u8]) -> Result<u32, Error> {
	u32::try_from(b.len()).map_err(|_| Error::TooLarge)
}

/// The manifest (JSON, docs/packages.md): the package's label, the engine's id, the awva commit
/// its images are built on, and the engine's other fields (nsc_manifest's: uid, abi, version,
/// schema_hash, name, params, presets, ...). Written with "format" first and the images' tags last
/// (Package::write); read only when its "images" are the package's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
	/// what a host lists the package by
	pub label: String,
	/// the engine's id (the built-in one a presets-only package's presets are for)
	pub id: String,
	/// the awva commit the images are built on (7 to 40 lowercase hex digits)
	pub awva: Option<String>,
	/// the engine's other fields, in their order
	pub engine: Vec<(String, Value)>,
}

/// the manifest's keys of its own (the rest are the engine's)
const OWN_KEYS: [&str; 5] = ["format", "label", "awva", "id", "images"];

/// 7 to 40 lowercase hex digits
fn is_commit(c: &str) -> bool {
	(7..=40).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Manifest {
	/// one of the engine's fields
	pub fn get(&self, key: &str) -> Option<&Value> {
		self.engine.iter().find(|(k, _)| k == key).map(|(_, v)| v)
	}

	/// a manifest's text, and the images it says the package has
	fn parse(text: &[u8]) -> Result<(Manifest, Vec<String>), Error> {
		let bad = |why: &str| Error::Manifest(why.into());
		let text = std::str::from_utf8(text).map_err(|_| bad("not UTF-8"))?;
		let Value::Obj(fields) = json::parse(text).map_err(|e| Error::Manifest(format!("not JSON ({e})")))? else {
			return Err(bad("not an object"));
		};
		let field = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v);
		let text_of = |k: &str| field(k).and_then(Value::as_str).map(str::to_string);
		let format = text_of("format").unwrap_or_default();
		if format != PACKAGE_FORMAT {
			return Err(Error::Manifest(format!("format \"{format}\" (this host reads {PACKAGE_FORMAT})")));
		}
		let images = match field("images") {
			Some(Value::Arr(a)) => a.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<Vec<_>>>(),
			_ => None,
		};
		let m = Manifest {
			label: text_of("label").ok_or_else(|| bad("no label"))?,
			id: text_of("id").filter(|id| !id.is_empty()).ok_or_else(|| bad("no id"))?,
			awva: match field("awva") {
				None => None,
				Some(v) => Some(v.as_str().filter(|c| is_commit(c)).ok_or_else(|| bad("awva isn't a commit"))?.to_string()),
			},
			engine: fields.iter().filter(|(k, _)| !OWN_KEYS.contains(&k.as_str())).cloned().collect(),
		};
		Ok((m, images.ok_or_else(|| bad("no images"))?))
	}

	/// its text: format, label, awva, id, the engine's fields, the images' tags
	fn text(&self, images: &[&str]) -> Result<String, Error> {
		if self.id.is_empty() {
			return Err(Error::Manifest("no id".into()));
		}
		if let Some(c) = self.awva.as_ref().filter(|c| !is_commit(c)) {
			return Err(Error::Manifest(format!("awva {c} isn't a commit (7 to 40 lowercase hex digits)")));
		}
		if let Some((k, _)) = self.engine.iter().find(|(k, _)| OWN_KEYS.contains(&k.as_str())) {
			return Err(Error::Manifest(format!("{k} isn't an engine's field")));
		}
		let mut m = vec![("format".to_string(), Value::str(PACKAGE_FORMAT)), ("label".into(), Value::str(&self.label))];
		if let Some(c) = &self.awva {
			m.push(("awva".into(), Value::str(c)));
		}
		m.push(("id".into(), Value::str(&self.id)));
		m.extend(self.engine.iter().cloned());
		m.push(("images".into(), Value::Arr(images.iter().map(|t| Value::str(t)).collect())));
		Ok(Value::Obj(m).pretty() + "\n")
	}
}

/// A package read and checked: its header's ABI and schema, its manifest, its sections
#[derive(Clone, Debug)]
pub struct Package<'a> {
	abi: u32,
	schema_hash: u32,
	manifest: Manifest,
	sections: Vec<Section<'a>>,
}

impl<'a> Package<'a> {
	/// A whole package's bytes, checked: the container (package.h check_package), every section's
	/// crc, the manifest (awva-package/2; its images the package's image sections, in order)
	pub fn parse(p: &'a [u8]) -> Result<Package<'a>, Error> {
		check_package(p, u32::try_from(p.len()).map_err(|_| Error::TooLarge)?)?;
		let mut sections = Vec::new();
		for e in entries(p) {
			let s = Section { kind: Kind::of(e.kind), tag: field_text(&e.tag), bytes: e.of(p) };
			if crc32(0, s.bytes) != e.crc {
				return Err(Error::SectionCrc(s.tag));
			}
			sections.push(s);
		}
		let (manifest, images) = Manifest::parse(sections[0].bytes)?;
		if !images.iter().eq(sections.iter().filter(|s| s.kind == Kind::Image).map(|s| &s.tag)) {
			return Err(Error::Manifest(format!("images {images:?}, not the package's")));
		}
		let h = PackageHeader::read(p);
		Ok(Package { abi: h.abi, schema_hash: h.schema_hash, manifest, sections })
	}

	/// the ABI its images are built for (a presets-only package: the packager's)
	pub fn abi(&self) -> u32 {
		self.abi
	}
	/// its engine's parameter schema (0 for a presets-only package)
	pub fn schema_hash(&self) -> u32 {
		self.schema_hash
	}
	pub fn manifest(&self) -> &Manifest {
		&self.manifest
	}
	/// every section, in table order (the manifest first)
	pub fn sections(&self) -> &[Section<'a>] {
		&self.sections
	}
	/// the targets it has images for (none: presets only)
	pub fn images(&self) -> impl Iterator<Item = &str> {
		self.sections.iter().filter(|s| s.kind == Kind::Image).map(|s| s.tag.as_str())
	}
	/// its preset files, in table order (the packager writes them in name order)
	pub fn presets(&self) -> impl Iterator<Item = &Section<'a>> {
		self.sections.iter().filter(|s| s.kind == Kind::Preset)
	}

	/// The image for the target: its module header checked against it (package.h check_module),
	/// then its payload's crc and its relocation list (check_relocs), as an embedded host checks
	/// them streaming
	pub fn image(&self, t: &Target) -> Result<Image<'a>, Error> {
		let s = self.sections.iter().find(|s| s.kind == Kind::Image && s.tag == t.tag).ok_or_else(|| Error::NoImage(t.tag.clone()))?;
		let m = module_of(s.bytes)?;
		check_module(&m, section_size(s.bytes)?, t)?;
		Image::checked(&m, s.bytes)
	}

	/// A package's bytes: the manifest (its images' tags filled in), an image a target (tag, image),
	/// the preset files (tag, text). The images are one engine's, the manifest's (its id, ABI,
	/// schema and version: the header's ABI and schema; a presets-only package's, NSC_ABI and 0).
	/// What is written reads back (Package::parse): a tag twice, or one longer than 31 bytes, is
	/// refused.
	pub fn write(manifest: &Manifest, images: &[(&str, &Image)], presets: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
		let mut payloads = Vec::new();
		for (tag, img) in images {
			let (h, f) = (&img.header, &images[0].1.header);
			if h.id != manifest.id || (h.abi, h.schema_hash, &h.version) != (f.abi, f.schema_hash, &f.version) {
				return Err(Error::Mismatch(format!(
					"the {tag} image is {} (ABI {}, schema {:08x}, version {}), the package {} (ABI {}, schema {:08x}, version {})",
					h.id, h.abi, h.schema_hash, h.version, manifest.id, f.abi, f.schema_hash, f.version
				)));
			}
			payloads.push(img.to_bytes()?);
		}
		let (abi, schema) = images.first().map_or((NSC_ABI, 0), |(_, i)| (i.header.abi, i.header.schema_hash));
		let tags: Vec<&str> = images.iter().map(|(t, _)| *t).collect();
		let manifest = manifest.text(&tags)?;
		let mut secs: Vec<(u32, &str, &[u8])> = vec![(Kind::Manifest.code(), "manifest", manifest.as_bytes())];
		secs.extend(tags.iter().zip(&payloads).map(|(t, b)| (Kind::Image.code(), *t, b.as_slice())));
		secs.extend(presets.iter().map(|(t, b)| (Kind::Preset.code(), *t, *b)));
		let p = write_package(abi, schema, &secs)?;
		Package::parse(&p)?;
		Ok(p)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn image<'a>(arch: &str, code: &'a [u8]) -> Image<'a> {
		let header = ModuleHeader {
			abi: NSC_ABI,
			arch: arch.into(),
			toolchain: "rustc 1.100.1".into(),
			max_voices: 16,
			channels: 2,
			id: "x".into(),
			uid: "com.x".into(),
			version: "1.0.0".into(),
			schema_hash: 0x1234_abcd,
			..Default::default()
		};
		Image { header, relocs: Vec::new(), code }
	}

	fn manifest() -> Manifest {
		Manifest { label: "x test".into(), id: "x".into(), awva: Some("0123abc".into()), engine: vec![("name".into(), Value::str("X"))] }
	}

	#[test]
	fn a_package_written_reads_back_as_it_was_written() {
		let (lib, mac) = (b"a library".to_vec(), b"another".to_vec());
		let (a, b) = (image("x86_64-linux", &lib), image("arm64-macos", &mac));
		let p = Package::write(&manifest(), &[("x86_64-linux", &a), ("arm64-macos", &b)], &[("01-a", b"{}"), ("02-b", b"[]")])
			.expect("written");
		let pkg = Package::parse(&p).expect("read");
		assert_eq!((pkg.abi(), pkg.schema_hash()), (NSC_ABI, 0x1234_abcd));
		assert_eq!(pkg.manifest(), &manifest());
		assert_eq!(pkg.images().collect::<Vec<_>>(), ["x86_64-linux", "arm64-macos"]);
		assert_eq!(pkg.presets().map(|s| (s.tag.as_str(), s.bytes)).collect::<Vec<_>>(), [("01-a", &b"{}"[..]), ("02-b", &b"[]"[..])]);
		assert_eq!(pkg.image(&Target::pc("arm64-macos")), Ok(b.clone()));
		assert_eq!(pkg.image(&Target::pc("x86_64-windows")), Err(Error::NoImage("x86_64-windows".into())));
		assert_eq!(pkg.image(&Target::pc("x86_64-linux")).map(|i| i.crc()), Ok(crc32(0, &lib)));
		// presets only: the packager's ABI, no schema
		let p = Package::write(&Manifest { awva: None, ..manifest() }, &[], &[("01-a", b"{}")]).expect("written");
		let pkg = Package::parse(&p).expect("read");
		assert_eq!((pkg.abi(), pkg.schema_hash(), pkg.images().count()), (NSC_ABI, 0, 0));
	}

	#[test]
	fn what_no_reader_takes_is_never_written() {
		let lib = b"a library".to_vec();
		let a = image("x86_64-linux", &lib);
		let w = |m: &Manifest, images: &[(&str, &Image)], presets: &[(&str, &[u8])]| Package::write(m, images, presets).err();
		assert_eq!(w(&manifest(), &[("x86_64-linux", &a)], &[("01-a", b"1"), ("01-a", b"2")]), Some(Error::BadSection(3)));
		assert_eq!(w(&manifest(), &[("x86_64-linux", &a), ("x86_64-linux", &a)], &[]), Some(Error::BadSection(2)));
		assert!(matches!(w(&manifest(), &[("x86_64-linux-and-more-than-31-bytes", &a)], &[]), Some(Error::Field { .. })));
		assert!(matches!(w(&Manifest { awva: Some("0123ABC".into()), ..manifest() }, &[], &[]), Some(Error::Manifest(_))));
		assert!(matches!(w(&Manifest { id: String::new(), ..manifest() }, &[], &[]), Some(Error::Manifest(_))));
		assert!(matches!(
			w(&Manifest { engine: vec![("images".into(), Value::Arr(vec![]))], ..manifest() }, &[], &[]),
			Some(Error::Manifest(_))
		));
		assert!(matches!(w(&Manifest { id: "y".into(), ..manifest() }, &[("x86_64-linux", &a)], &[]), Some(Error::Mismatch(_))));
		let mut b = a.clone();
		b.header.version = "1.0.1".into();
		assert!(matches!(w(&manifest(), &[("x86_64-linux", &a), ("arm64-macos", &b)], &[]), Some(Error::Mismatch(_))));
		let mut b = a.clone();
		b.header.channels = 3;
		assert_eq!(w(&manifest(), &[("x86_64-linux", &b)], &[]), Some(Error::Channels(3)));
		b.header.channels = 1;
		b.header.id = "x".repeat(32);
		assert!(matches!(b.to_bytes(), Err(Error::Field { max: 31, .. })));
	}

	#[test]
	fn a_manifest_says_the_package_it_is_in() {
		let lib = b"a library".to_vec();
		let a = image("x86_64-linux", &lib);
		let good = Package::write(&manifest(), &[("x86_64-linux", &a)], &[]).expect("written");
		// the manifest's text replaced, the crcs written again: a well-formed container
		let with = |text: &str| {
			let pkg = Package::parse(&good).expect("read");
			let payload = pkg.sections()[1].bytes;
			let p = write_package(NSC_ABI, 0, &[(KIND_MANIFEST, "manifest", text.as_bytes()), (KIND_IMAGE, "x86_64-linux", payload)])
				.expect("written");
			Package::parse(&p).map(|_| ()).map_err(|e| e.to_string())
		};
		let ok = r#"{"format": "awva-package/2", "label": "l", "id": "x", "images": ["x86_64-linux"]}"#;
		assert_eq!(with(ok), Ok(()));
		for (bad, why) in [
			(ok.replace("/2", "/1"), "manifest: format \"awva-package/1\" (this host reads awva-package/2)"),
			(ok.replace("\"x86_64-linux\"]", "]"), "manifest: images [], not the package's"),
			(ok.replace("\"label\": \"l\", ", ""), "manifest: no label"),
			(ok.replace("\"id\": \"x\"", "\"id\": \"\""), "manifest: no id"),
			(ok.replace("\"images\"", "\"imagez\""), "manifest: no images"),
			(ok.replace("\"label\"", "\"awva\": \"xyz\", \"label\""), "manifest: awva isn't a commit"),
			("[]".into(), "manifest: not an object"),
			("{".into(), "manifest: not JSON (no key at byte 1)"),
		] {
			assert_eq!(with(&bad), Err(why.to_string()), "{bad}");
		}
	}
}
