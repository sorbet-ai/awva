// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The engines a host can play from two folders: the built-in engines (every component library in
//! one folder) and the user's packages (.awvapkg files, awva-package/2, docs/packages.md), each with
//! its presets. A package with an image for this computer plays its own engine (load::package: its
//! image copied out, named by its content, into the images folder); a package of presets only
//! plays the built-in engine its manifest names. A scan lists every file, the ones refused with
//! why; the images' copies no package has any more are removed (the images folder is the host's
//! to give: the app's is awva's cache, a test's or CI's its own).
use std::fmt;
use std::path::{Path, PathBuf};

use awva_component::preset;
use awva_package::Package;

use crate::component::{Component, text};
use crate::files;
use crate::instance::{Instance, PresetError};
use crate::load::{self, LIBRARY_SUFFIX, LoadError};
use crate::player::MAX_VOICES;

/// the folders a catalog is scanned from
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folders {
	/// the built-in engines: every component library in it
	pub builtin: PathBuf,
	/// the user's packages (None: built-ins only)
	pub packages: Option<Packages>,
}

/// a folder of packages, and the folder their images are copied out to
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packages {
	/// every <name>.awvapkg in it
	pub folder: PathBuf,
	/// the images' copies (load::package), each named by its content; the catalog's own: a scan
	/// removes the copies no package has any more, nothing else (another's file, a copy being written)
	pub images: PathBuf,
}

impl Folders {
	/// the built-ins and the packages, their images copied out into images
	pub fn new(builtin: impl Into<PathBuf>, packages: impl Into<PathBuf>, images: impl Into<PathBuf>) -> Folders {
		Folders { builtin: builtin.into(), packages: Some(Packages { folder: packages.into(), images: images.into() }) }
	}
	/// the built-ins only
	pub fn builtin(builtin: impl Into<PathBuf>) -> Folders {
		Folders { builtin: builtin.into(), packages: None }
	}
}

/// A preset of an engine
#[derive(Clone, Debug, PartialEq)]
pub enum Preset {
	/// one of the component's own (its index)
	Factory { name: String, index: i32 },
	/// a preset file (awva-preset/1 text) and its own heroes (none: the engine's)
	File { tag: String, name: String, text: String, heroes: Vec<String> },
}

impl Preset {
	pub fn name(&self) -> &str {
		match self {
			Preset::Factory { name, .. } | Preset::File { name, .. } => name,
		}
	}
	/// the factory preset's index (None: a file)
	pub fn factory(&self) -> Option<i32> {
		match *self {
			Preset::Factory { index, .. } => Some(index),
			Preset::File { .. } => None,
		}
	}
	/// into an instance: the component's own preset, or the file loaded; Err: the component refused
	/// the file
	pub fn apply(&self, inst: &mut Instance) -> Result<(), PresetError> {
		match self {
			Preset::Factory { index, .. } => {
				inst.set_preset(*index);
				Ok(())
			}
			Preset::File { text, .. } => inst.load_preset(text.as_bytes()).map(|_| ()),
		}
	}
	/// every factory preset of a component
	pub fn factory_presets(c: Component) -> Vec<Preset> {
		c.presets().iter().enumerate().map(|(i, p)| Preset::Factory { name: text(p.name).into(), index: i as i32 }).collect()
	}
}

/// Why an entry of the catalog can't be played
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
	/// its library or its package's image didn't load
	Load(LoadError),
	/// the package file can't be read
	Unreadable,
	/// not a package, or a damaged one (its container, a section's crc, its manifest)
	Package(awva_package::Error),
	/// a package of presets for an engine that isn't built in (its id)
	NoEngine(String),
	/// a package of presets only, none of which loads
	NoPreset,
}

impl fmt::Display for Refused {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Refused::Load(e) => e.fmt(f),
			Refused::Unreadable => f.write_str("can't be read"),
			Refused::Package(e) => e.fmt(f),
			Refused::NoEngine(id) => write!(f, "presets for \"{id}\", which isn't a built-in engine"),
			Refused::NoPreset => f.write_str("a presets-only package without a preset that loads"),
		}
	}
}

impl std::error::Error for Refused {}

/// An engine of the catalog: a built-in, or a package
#[derive(Clone, Debug)]
pub struct Entry {
	/// "builtin:<library file name without its suffix>" or "package:<file name without .awvapkg>"
	pub key: String,
	/// "built in", or the package's label
	pub label: String,
	/// the file it came from (a package's without .awvapkg)
	pub source: String,
	/// its component, or why it can't be played
	pub component: Result<Component, Refused>,
	pub presets: Vec<Preset>,
	/// the package's preset files its component refused: each one's tag, and why
	pub refused: Vec<(String, PresetError)>,
}

impl Entry {
	pub fn is_builtin(&self) -> bool {
		self.key.starts_with("builtin:")
	}
}

/// The engines of two folders (Folders), as a scan found them
#[derive(Clone, Debug, Default)]
pub struct Catalog {
	entries: Vec<Entry>,
	/// the packages folder, as the scan began (its stamp)
	packages: Option<(PathBuf, String)>,
}

impl Catalog {
	/// the built-ins, then the packages, each listed (the ones refused with why); the images' copies
	/// no package has any more removed (one a library still holds stays: Windows keeps a loaded
	/// library's file), and nothing else of the images folder
	pub fn scan(f: &Folders) -> Catalog {
		let packages = f.packages.as_ref().map(|p| (p.folder.clone(), stamp(&p.folder)));
		let mut entries: Vec<Entry> = Vec::new();
		for file in files::names(&f.builtin) {
			let Some(stem) = file.strip_suffix(LIBRARY_SUFFIX) else { continue };
			let component = load::library(&f.builtin.join(&file)).map_err(Refused::Load);
			let presets = component.as_ref().map_or_else(|_| Vec::new(), |&c| Preset::factory_presets(c));
			let key = format!("builtin:{stem}");
			entries.push(Entry { key, label: "built in".into(), source: file, component, presets, refused: Vec::new() });
		}
		if let Some(p) = &f.packages {
			let mut copies = Vec::new();
			for file in files::names(&p.folder) {
				let Some(name) = package_name(&file) else { continue };
				let e = package(name, &p.folder.join(&file), &p.images, &entries, &mut copies);
				entries.push(e);
			}
			for file in files::names(&p.images) {
				let path = p.images.join(&file);
				if load::is_copy(&file) && !copies.contains(&path) {
					let _ = std::fs::remove_file(path);
				}
			}
		}
		Catalog { entries, packages }
	}
	pub fn entries(&self) -> &[Entry] {
		&self.entries
	}
	pub fn find(&self, key: &str) -> Option<&Entry> {
		self.entries.iter().find(|e| e.key == key)
	}
	/// the packages folder changed since the scan began (a package came, went or changed: its
	/// files' names, sizes and times)
	pub fn stale(&self) -> bool {
		self.packages.as_ref().is_some_and(|(p, s)| stamp(p) != *s)
	}
}

/// a package's name from its file's ("<name>.awvapkg"; a hidden one, or a ".tmp" being written, is
/// not a package)
fn package_name(file: &str) -> Option<&str> {
	file.strip_suffix(".awvapkg").filter(|n| !n.is_empty() && !n.starts_with('.'))
}

/// the packages of a folder (its own files a scan reads, nothing below it): each one's name, size
/// and time (a new value: one came, went or changed)
fn stamp(dir: &Path) -> String {
	let mut s = String::new();
	for file in files::names(dir) {
		if package_name(&file).is_none() {
			continue;
		}
		let m = std::fs::metadata(dir.join(&file)).ok();
		let size = m.as_ref().map_or(0, |m| m.len());
		let time = m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
		s.push_str(&format!("{file}:{size}:{time};"));
	}
	s
}

/// one .awvapkg (docs/packages.md): its container checked, its manifest, its own engine loaded
/// (load::package) or the built-in it names, its presets; the copy of its image into copies
fn package(name: &str, path: &Path, images: &Path, builtins: &[Entry], copies: &mut Vec<PathBuf>) -> Entry {
	let mut e = Entry {
		key: format!("package:{name}"),
		label: name.into(),
		source: name.into(),
		component: Err(Refused::Unreadable),
		presets: Vec::new(),
		refused: Vec::new(),
	};
	let Ok(bytes) = files::read(path, 256 << 20) else { return e };
	let pkg = match Package::parse(&bytes) {
		Ok(pkg) => pkg,
		Err(why) => {
			e.component = Err(Refused::Package(why));
			return e;
		}
	};
	let m = pkg.manifest();
	e.label = m.label.clone();
	let (c, own) = match load::package(&pkg, images) {
		Ok(Some((c, copy))) => {
			copies.push(copy);
			e.presets = Preset::factory_presets(c);
			(c, true)
		}
		// presets for the built-in engine of its id, never another package's
		Ok(None) => match builtins.iter().find_map(|b| b.component.as_ref().ok().filter(|c| b.is_builtin() && c.id() == m.id)) {
			Some(&c) => (c, false),
			None => {
				e.component = Err(Refused::NoEngine(m.id.clone()));
				return e;
			}
		},
		Err(why) => {
			e.component = Err(Refused::Load(why));
			return e;
		}
	};
	let mut files: Vec<(&str, &[u8])> = pkg.presets().map(|s| (s.tag.as_str(), s.bytes)).collect();
	files.sort();
	add_presets(&mut e, c, &files);
	e.component = if e.presets.is_empty() && !own { Err(Refused::NoPreset) } else { Ok(c) };
	e
}

/// a package's presets (its kind-3 sections, in tag order), each checked by the component's own
/// load_preset(); another engine's preset is listed as refused. A file that is one of the engine's
/// factory presets (its title and every value: a package's image carries its presets/<id> files,
/// which its factory presets are compiled from) is listed once, as the factory preset.
fn add_presets(e: &mut Entry, c: Component, files: &[(&str, &[u8])]) {
	let new = || Instance::new(c, 48000, MAX_VOICES.min(c.desc().max_voices)).ok();
	let mut scratch: Option<Instance> = None;
	let mut factory: Option<Instance> = None;
	for &(tag, text) in files {
		if scratch.is_none() {
			scratch = new();
		}
		let Some(s) = scratch.as_mut() else { return };
		if let Err(why) = s.load_preset(text) {
			e.refused.push((tag.into(), why));
			continue;
		}
		// (its title and heroes, read by the components' own reader: the file just loaded)
		let mut read = Box::new(preset::Preset::EMPTY);
		let _ = preset::read(text, &mut read);
		let utf8 = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
		let title = utf8(read.title.as_bytes());
		let name = if title.is_empty() { tag.to_string() } else { title };
		let heroes: Vec<String> = read.heroes[..read.num_heroes].iter().map(|h| utf8(h.as_bytes())).collect();
		let text = utf8(text);
		let mut listed = false;
		for q in &e.presets {
			let Preset::Factory { name: factory_name, index } = q else { continue };
			if *factory_name != name {
				continue;
			}
			if factory.is_none() {
				factory = new();
			}
			let Some(f) = factory.as_mut() else { break };
			f.set_preset(*index);
			listed = f.values() == s.values();
			if listed {
				break;
			}
		}
		if !listed {
			e.presets.push(Preset::File { tag: tag.into(), name, text, heroes });
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// a scratch folder of this test's
	fn scratch(name: &str) -> PathBuf {
		let d = std::env::temp_dir().join(format!("awva-host-catalog-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&d);
		std::fs::create_dir_all(&d).expect("a folder");
		d
	}

	#[test]
	fn only_a_change_of_its_packages_makes_a_catalog_stale() {
		let d = scratch("stale");
		let packages = d.join("engines");
		std::fs::create_dir_all(packages.join("unzipped/.git")).expect("folders");
		std::fs::write(packages.join("a.awvapkg"), b"not a package").expect("written");
		let cat = Catalog::scan(&Folders::new(d.join("builtin"), &packages, d.join("images")));
		std::fs::write(packages.join("unzipped/.git/index"), b"a change below").expect("written");
		std::fs::write(packages.join("notes.txt"), b"not a package").expect("written");
		std::fs::write(packages.join("b.awvapkg.123-0.tmp"), b"being written").expect("written");
		assert!(!cat.stale(), "files below the folder, or not packages, change nothing");
		std::fs::write(packages.join("a.awvapkg"), b"another package").expect("written");
		assert!(cat.stale(), "a package changed");
		let _ = std::fs::remove_dir_all(&d);
	}

	#[test]
	fn a_scan_removes_only_the_images_copies_no_package_has() {
		let d = scratch("images");
		let images = d.join("images");
		std::fs::create_dir_all(&images).expect("a folder");
		let stale = format!("00000000-12{LIBRARY_SUFFIX}");
		let others = ["notes.txt", "settings.json", &format!("{stale}.4242-0.tmp"), &format!("va{LIBRARY_SUFFIX}")];
		for name in others.iter().chain([&stale.as_str()]) {
			std::fs::write(images.join(name), b"a file").expect("written");
		}
		let _ = Catalog::scan(&Folders::new(d.join("builtin"), d.join("engines"), &images));
		let left = files::names(&images);
		let mut kept: Vec<String> = others.iter().map(|s| s.to_string()).collect();
		kept.sort();
		assert_eq!(left, kept, "a copy no package has removed, nothing else: another's file, a copy being written");
		let _ = Catalog::scan(&Folders::builtin(d.join("builtin")));
		assert_eq!(files::names(&images), kept, "a scan of the built-ins only touches no images folder");
		let _ = std::fs::remove_dir_all(&d);
	}
}
