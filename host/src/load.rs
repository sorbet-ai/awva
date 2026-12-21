// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A component loaded from outside the program: from its shared library (nsc/load.h's nsc_load:
//! the library opened, nsc_entry called, the magic and ABI checked), or from an engine package
//! (.awvapkg, awva-package/2: docs/packages.md), whose image for this computer is checked, copied
//! out to a file named by its content (the package can be written again while its engine plays)
//! and loaded from there.
//!
//! A library stays loaded for the process: an instance may play from it as long as the process
//! runs, so a component is `'static`; a refused one is closed. The same file loaded again is the same component (the OS
//! keeps one copy of a library a process), so an image's copy, named by its content, is loaded once.
use std::fmt;
use std::path::{Path, PathBuf};

use awva_component::abi::NSC_ABI;
use awva_package::{Package, Target};

use crate::component::Component;
use crate::files;
use crate::library::Library;

/// the awva commit awva-host is built from, all 40 digits ("unknown" without git): a package's
/// images must be built on it
pub const AWVA_COMMIT: &str = env!("AWVA_COMMIT");

/// ".dll", ".dylib", ".so": a component library's file name ends with it
pub const LIBRARY_SUFFIX: &str = std::env::consts::DLL_SUFFIX;

/// Why a component didn't load
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
	/// the library doesn't load (missing, or built for another system): nsc_load's -1
	NoLibrary,
	/// no nsc_entry: nsc_load's -2
	NoEntry,
	/// its component isn't of this ABI (or NULL): nsc_load's -3
	WrongAbi,
	/// its sample rates (min_rate ..= max_rate) aren't within 11025 ..= 192000, where the hosts'
	/// master effects run (nsc.h)
	Rates { min: i32, max: i32 },
	/// a package built for another ABI (its header's)
	PackageAbi(u32),
	/// a package's images built on another awva (the manifest's "awva" commit, "" none)
	Awva(String),
	/// no image for this computer (its tag), or one that doesn't check
	Image { tag: String, why: awva_package::Error },
	/// this computer's image has relocations: an embedded host's
	Relocations { tag: String },
	/// the image couldn't be copied out
	Copy,
	/// the image is another engine than the manifest names
	Id { image: String, manifest: String },
}

impl fmt::Display for LoadError {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			LoadError::NoLibrary => f.write_str("the library doesn't load (missing, or built for another system)"),
			LoadError::NoEntry => f.write_str("not an awva component (no nsc_entry)"),
			LoadError::WrongAbi => write!(f, "an awva component of another ABI (this host takes ABI {NSC_ABI})"),
			LoadError::Rates { min, max } => {
				let (lo, hi) = (crate::fx::RATES.start(), crate::fx::RATES.end());
				write!(f, "it runs at {min} to {max} Hz, not within {lo} to {hi} Hz (nsc.h)")
			}
			LoadError::PackageAbi(abi) => write!(f, "an awva component of ABI {abi} (this host takes ABI {NSC_ABI})"),
			LoadError::Awva(base) => {
				let what = if base.is_empty() { "no \"awva\" commit" } else { base };
				write!(f, "built for a different awva ({what}; this host needs {})", &AWVA_COMMIT[..AWVA_COMMIT.len().min(7)])
			}
			LoadError::Image { tag, why } => write!(f, "image for {tag}: {why}"),
			LoadError::Relocations { tag } => write!(f, "image for {tag}: relocations (an embedded host's image)"),
			LoadError::Copy => f.write_str("the image can't be copied out"),
			LoadError::Id { image, manifest } => write!(f, "the image is {image}, the manifest says {manifest}"),
		}
	}
}

impl std::error::Error for LoadError {}

/// a component library opened and checked (nsc_load): it stays loaded for the process; a refused one
/// is closed
pub fn library(path: &Path) -> Result<Component, LoadError> {
	open(path, |_| Ok(()))
}

/// the library at path, its component checked, then by `accept`: kept for the process, or closed
/// when refused (nsc_load: what a refused library is never used again)
fn open(path: &Path, accept: impl FnOnce(Component) -> Result<(), LoadError>) -> Result<Component, LoadError> {
	// SAFETY: an engine library: loading runs its initialisers, as any host's nsc_load does
	let lib = unsafe { Library::open(path) }.ok_or(LoadError::NoLibrary)?;
	let c = lib.component().and_then(|c| accept(c).map(|()| c));
	if c.is_err() {
		// SAFETY: refused: nothing of it is used (its component is dropped with the Err)
		unsafe { lib.close() };
	}
	c
}

/// the image tag of this computer in a package ("x86_64-windows", "arm64-macos", ...): its
/// processor and system, as the packager names them
pub fn host_tag() -> String {
	let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { std::env::consts::ARCH };
	format!("{arch}-{}", std::env::consts::OS)
}

/// A package's own engine, loaded: its image for this computer (its module header checked as
/// every host checks it; a PC's image has no relocations, the OS's loader relocates), built on
/// this awva (AWVA_COMMIT), copied out into the folder `images` (a file named by its content,
/// written only if it isn't there already) and loaded from there, the engine the manifest names;
/// with the copy's path. Ok(None): a package of presets only, for an engine it has no image of.
pub fn package(pkg: &Package, images: &Path) -> Result<Option<(Component, PathBuf)>, LoadError> {
	if pkg.abi() != NSC_ABI {
		return Err(LoadError::PackageAbi(pkg.abi()));
	}
	if pkg.images().next().is_none() {
		return Ok(None);
	}
	let m = pkg.manifest();
	let base = m.awva.clone().unwrap_or_default();
	if base.len() < 7 || base.len() > AWVA_COMMIT.len() || !AWVA_COMMIT.starts_with(&base) {
		return Err(LoadError::Awva(base));
	}
	let tag = host_tag();
	let img = pkg.image(&Target::pc(&tag)).map_err(|why| LoadError::Image { tag: tag.clone(), why })?;
	if !img.relocs.is_empty() {
		return Err(LoadError::Relocations { tag });
	}
	let copy = images.join(copy_name(img.crc(), img.code.len()));
	if files::read(&copy, img.code.len()).ok().as_deref() != Some(img.code) {
		files::write(&copy, img.code).map_err(|_| LoadError::Copy)?;
	}
	let c = open(&copy, |c| if c.id() == m.id { Ok(()) } else { Err(LoadError::Id { image: c.id().into(), manifest: m.id.clone() }) })?;
	Ok(Some((c, copy)))
}

/// an image's copy's file name: "<its crc, 8 hex digits>-<its length><LIBRARY_SUFFIX>"
fn copy_name(crc: u32, len: usize) -> String {
	format!("{crc:08x}-{len}{LIBRARY_SUFFIX}")
}

/// the name is an image's copy's (copy_name's): the only files of the images folder a scan removes
pub(crate) fn is_copy(name: &str) -> bool {
	let Some((crc, len)) = name.strip_suffix(LIBRARY_SUFFIX).and_then(|n| n.split_once('-')) else { return false };
	crc.len() == 8
		&& crc.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
		&& !len.is_empty()
		&& len.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_an_images_copy_is_named_as_one() {
		assert!(is_copy(&copy_name(0x0123_abcd, 4096)));
		for name in ["notes.txt", "0123abcd-4096.tmp", "0123ABCD-4096", "123abcd-4096", "0123abcd-", "0123abcd-40x6", "va"] {
			assert!(!is_copy(&format!("{name}{LIBRARY_SUFFIX}")), "{name}");
		}
		assert!(!is_copy(&format!("{}.123-0.tmp", copy_name(1, 2))), "a copy being written");
	}

	#[test]
	fn a_missing_library_and_one_without_the_entry_are_refused() {
		assert_eq!(library(Path::new("no such library")).err(), Some(LoadError::NoLibrary));
		assert_eq!(library(Path::new(crate::library::tests::LIBC)).err(), Some(LoadError::NoEntry));
	}
}
