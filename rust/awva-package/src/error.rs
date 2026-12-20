// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Why something is refused: one enum for the crate. A reader's refusals each have their variant,
//! in package.h's words (its Reason) when shown; the packager's say what it refused and why.
use std::fmt;
use std::path::PathBuf;

use crate::format::{FORMAT, MAX_RELOCS, MAX_SECTIONS};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
	// --- the container (package.h check_package) ---
	/// shorter than its header or its section table
	Short,
	NotAPackage,
	HeaderCrc,
	/// a format this crate doesn't read
	Format(u16),
	BadTable,
	/// the file's size, and the header's
	Size {
		file: u32,
		header: u32,
	},
	TableCrc,
	/// the section table's entry i: its kind, its place, its tag, or another of its kind and tag
	BadSection(u32),
	/// a section's bytes (its tag)
	SectionCrc(String),
	/// a package over 4 GB
	TooLarge,

	// --- JSON ---
	/// where text stops being JSON: what, and the byte
	Json {
		what: &'static str,
		at: usize,
	},

	// --- the manifest ---
	/// not one, or not one of awva-package/2 (what is wrong)
	Manifest(String),

	// --- an image (package.h check_module, check_relocs) ---
	/// none for the target's tag
	NoImage(String),
	NotAModule,
	ModuleHeaderCrc,
	ModuleFormat(u16),
	/// a field unterminated, or no id
	BadModuleHeader,
	Relocations(u32),
	/// the section's size isn't the header's, the relocation list's and the image's
	ImageSize,
	Entry,
	Channels(i32),
	Abi {
		module: u32,
		host: u32,
	},
	Arch {
		module: String,
		target: String,
	},
	Fpu {
		module: String,
		target: String,
	},
	FloatAbi {
		module: String,
		target: String,
	},
	/// a region ("hot", "stream", "bulk") larger than the target's
	Region {
		region: &'static str,
		need: u32,
		max: u32,
	},
	/// an image larger than the target's slot
	ImageTooLarge {
		size: u32,
		max: u32,
	},
	StackNotMeasured,
	Stack {
		need: u32,
		max: u32,
	},
	Voices {
		module: i32,
		host: i32,
	},
	ImageCrc,
	RelocOffset,
	RelocAddress,

	// --- writing ---
	/// a text longer than its fixed field
	Field {
		text: String,
		max: usize,
	},
	/// a package of this many sections
	Sections(usize),
	/// two things that must agree don't (what)
	Mismatch(String),

	// --- the packager ---
	Io {
		path: PathBuf,
		error: String,
	},
	/// an ELF it can't read (what)
	Elf(String),
	/// a module it can't make an image of (why)
	Module(String),
	/// a preset file any host would refuse
	Preset {
		file: PathBuf,
		why: String,
	},
	/// the host's limits header or its stack check (what)
	Host(String),
}

/// bytes in whole KB, rounded up (package.h Reason::kb)
struct Kb(u32);

impl fmt::Display for Kb {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} KB", self.0.div_ceil(1024))
	}
}

fn or_none(s: &str) -> &str {
	if s.is_empty() { "none" } else { s }
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Error::Short => write!(f, "not a package (short)"),
			Error::NotAPackage => write!(f, "not a package"),
			Error::HeaderCrc => write!(f, "package header crc"),
			Error::Format(v) => write!(f, "package format {v}, the host reads {FORMAT}"),
			Error::BadTable => write!(f, "bad section table"),
			Error::Size { file, header } => write!(f, "package size {file}, header says {header}"),
			Error::TableCrc => write!(f, "section table crc"),
			Error::BadSection(i) => write!(f, "bad section {i}"),
			Error::SectionCrc(tag) => write!(f, "section {tag}: crc"),
			Error::TooLarge => write!(f, "a package over 4 GB"),
			Error::Json { what, at } => write!(f, "{what} at byte {at}"),
			Error::Manifest(why) => write!(f, "manifest: {why}"),
			Error::NoImage(tag) => write!(f, "no image for this target ({tag})"),
			Error::NotAModule => write!(f, "not a module"),
			Error::ModuleHeaderCrc => write!(f, "module header crc"),
			Error::ModuleFormat(v) => write!(f, "module format {v}, the host reads {FORMAT}"),
			Error::BadModuleHeader => write!(f, "bad module header"),
			Error::Relocations(n) => write!(f, "relocations {n} > {MAX_RELOCS}"),
			Error::ImageSize => write!(f, "image size"),
			Error::Entry => write!(f, "entry out of range"),
			Error::Channels(n) => write!(f, "channels {}", *n as u32),
			Error::Abi { module, host } => write!(f, "abi {module}, the host has {host}"),
			Error::Arch { module, target } => write!(f, "arch {module}, this is {target}"),
			Error::Fpu { module, target } => write!(f, "fpu {}, this has {}", or_none(module), or_none(target)),
			Error::FloatAbi { module, target } => write!(f, "float abi {}, this is {}", or_none(module), or_none(target)),
			Error::Region { region, need, max } => write!(f, "{region} {} > {}", Kb(*need), Kb(*max)),
			Error::ImageTooLarge { size, max } => write!(f, "image {size} > {max}"),
			Error::StackNotMeasured => write!(f, "stack not measured"),
			Error::Stack { need, max } => write!(f, "stack {need} > {max}"),
			Error::Voices { module, host } => write!(f, "voices {} < {}", *module as u32, *host as u32),
			Error::ImageCrc => write!(f, "image crc"),
			Error::RelocOffset => write!(f, "relocation offset out of range"),
			Error::RelocAddress => write!(f, "relocation address out of range"),
			Error::Field { text, max } => write!(f, "'{text}' is longer than {max} bytes"),
			Error::Sections(n) => write!(f, "{n} sections: a package has 1 to {MAX_SECTIONS}"),
			Error::Mismatch(what) => write!(f, "{what}"),
			Error::Io { path, error } => write!(f, "{}: {error}", path.display()),
			Error::Elf(what) => write!(f, "not a module's ELF: {what}"),
			Error::Module(why) => write!(f, "{why}"),
			Error::Preset { file, why } => write!(f, "{}: {why}", file.display()),
			Error::Host(what) => write!(f, "{what}"),
		}
	}
}

impl std::error::Error for Error {}
