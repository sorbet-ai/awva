// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The engines the app can play: the built-in components (beside the app) and the user's packages
// (.awvapkg files, awva-package/2, app/README.md). Libraries stay loaded for the process (an
// instance may still be playing from one); a package's image is loaded from a copy, so the package
// can be written again while the app runs.
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::info::EngineInfo;
use crate::instance::Instance;
use crate::json::str_of;
use crate::nsc::{self, Component, NSC_ABI, cstr};
use crate::package::{self, KIND_IMAGE, KIND_MANIFEST, KIND_PRESET, MODULE_HEADER, MODULE_MAGIC, ModuleHeader, crc32, field_is};
use crate::platform::{LIBRARY_SUFFIX, cache_dir, file_stamp, list_dir, now_ns, read_file, write_file};

/// the awva commit the core is built from, all 40 digits: a package's images must be built on it
pub const AWVA_COMMIT: &str = env!("AWVA_APP_AWVA_COMMIT");

#[derive(Clone, Debug, Default)]
pub struct PresetEntry {
	pub name: String,
	/// a factory preset's index, or -1 for a file
	pub factory: i32,
	/// a file's awva-preset/1 text
	pub text: String,
	/// a file's own heroes (empty: the engine's)
	pub heroes: Vec<String>,
}

impl PresetEntry {
	pub fn factory(name: &str, i: i32) -> Self {
		Self { name: name.into(), factory: i, ..Default::default() }
	}
}

#[derive(Clone, Default)]
pub struct Engine {
	/// "builtin:<file>" or "package:<file name without .awvapkg>"
	pub key: String,
	/// "built in", or the package's label
	pub label: String,
	/// the file or folder it came from
	pub source: String,
	pub ok: bool,
	pub error: String,
	pub c: Option<&'static Component>,
	pub presets: Vec<PresetEntry>,
	/// preset files not loaded, and why
	pub refused: Vec<String>,
}

impl Engine {
	pub fn is_builtin(&self) -> bool {
		self.key.starts_with("builtin:")
	}
	/// its component (an engine that is ok has one)
	pub fn comp(&self) -> &'static Component {
		self.c.expect("an engine that plays has its component")
	}
	pub fn info(&self) -> EngineInfo {
		let c = self.c;
		EngineInfo {
			key: self.key.clone(),
			label: self.label.clone(),
			source: self.source.clone(),
			builtin: self.is_builtin(),
			id: c.map_or("", Component::id).into(),
			title: c.map_or_else(|| self.source.clone(), |c| c.name().to_string()),
			version: c.map_or("", Component::version).into(),
			summary: c.map_or("", Component::summary).into(),
			colour: c.map_or(String::new(), |c| colour(c.desc().colour)),
			ok: self.ok,
			error: self.error.clone(),
			refused: self.refused.clone(),
		}
	}
}

fn colour(rgb: u32) -> String {
	if rgb == 0 { String::new() } else { format!("#{:06X}", rgb & 0xff_ffff) }
}

/// the image tag of this computer in an .awvapkg ("x86_64-windows", "arm64-macos", ...)
pub fn host_tag() -> &'static str {
	if cfg!(windows) {
		"x86_64-windows"
	} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
		"arm64-macos"
	} else if cfg!(target_os = "macos") {
		"x86_64-macos"
	} else {
		"x86_64-linux"
	}
}

fn stem(file: &str) -> &str {
	file.rfind('.').map_or(file, |d| &file[..d])
}

fn factory_presets(c: &'static Component) -> Vec<PresetEntry> {
	c.presets().iter().enumerate().map(|(i, p)| PresetEntry::factory(cstr(p.name), i as i32)).collect()
}

#[derive(Default)]
pub struct Catalog {
	engines: Vec<Engine>,
	copies: u32,
}

impl Catalog {
	pub fn engines(&self) -> &[Engine] {
		&self.engines
	}
	pub fn find(&self, key: &str) -> Option<&Engine> {
		self.engines.iter().find(|e| e.key == key)
	}
	pub fn infos(&self) -> Vec<EngineInfo> {
		self.engines.iter().map(Engine::info).collect()
	}

	/// the built-ins and the packages, again
	pub fn scan(&mut self, builtin_dir: &Path, user_dir: &Path) {
		let mut out: Vec<Engine> = Vec::new();
		// the built-ins: every component library in the folder, under its descriptor's title
		for f in list_dir(builtin_dir, false) {
			if !f.ends_with(LIBRARY_SUFFIX) {
				continue;
			}
			let key = format!("builtin:{}", stem(&f));
			// (one loaded copy for the process: a rescan reuses it)
			let had = self.find(&key).and_then(|e| e.c);
			let mut e = Engine { key, label: "built in".into(), source: f.clone(), ..Default::default() };
			e.c = match had {
				Some(c) => Some(c),
				None => nsc::load(&builtin_dir.join(&f)).map_err(|err| e.error = err.text()).ok(),
			};
			e.ok = e.c.is_some();
			if let Some(c) = e.c {
				e.presets = factory_presets(c);
			}
			out.push(e);
		}
		// the packages: <name>.awvapkg files (a ".tmp" being written is not one yet)
		for f in list_dir(user_dir, false) {
			if f.is_empty() || f.starts_with('.') || !f.ends_with(".awvapkg") {
				continue;
			}
			let source = f[..f.len() - 8].to_string();
			let mut e = Engine { key: format!("package:{source}"), label: source.clone(), source, ..Default::default() };
			self.add_package(&mut e, &user_dir.join(&f), &out);
			out.push(e);
		}
		self.engines = out;
	}

	/// what the packages folder holds now (its files' names, sizes and times): a new value means a
	/// package came, went or changed
	pub fn signature(user_dir: &Path) -> String {
		file_stamp(user_dir)
	}

	/// one .awvapkg (app/README.md): its container checked, its manifest, this computer's image
	/// copied out and loaded, its presets; e.error says why when refused
	fn add_package(&mut self, e: &mut Engine, path: &Path, builtins: &[Engine]) {
		let Some(bytes) = read_file(path, 256 << 20) else {
			e.error = "can't be read".into();
			return;
		};
		let p = bytes.as_slice();
		if let Err(why) = package::check_package(p, p.len() as u32) {
			e.error = why;
			return;
		}
		let h = package::PackageHeader::read(p);
		if h.abi != NSC_ABI {
			e.error = format!("an awva component of ABI {} (this app takes ABI {NSC_ABI})", h.abi);
			return;
		}
		// every section's crc
		let secs = package::sections(p);
		for s in &secs {
			if crc32(0, s.of(p)) != s.crc {
				e.error = format!("section {}: crc", s.tag());
				return;
			}
		}
		// the manifest
		let m = package::find_section(p, KIND_MANIFEST, None).and_then(|ms| serde_json::from_slice::<Value>(ms.of(p)).ok());
		let Some(m) = m.filter(Value::is_object) else {
			e.error = "no manifest".into();
			return;
		};
		let format = str_of(&m, "format", "");
		if format != "awva-package/2" {
			e.error = format!("manifest format \"{format}\" (this app reads awva-package/2)");
			return;
		}
		e.label = str_of(&m, "label", &e.label);
		let id = str_of(&m, "id", "");
		let base = str_of(&m, "awva", "");
		let pin = AWVA_COMMIT;
		let any_image = m.get("images").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
		let mut presets: Vec<(String, Vec<u8>)> =
			secs.iter().filter(|s| s.kind == KIND_PRESET).map(|s| (s.tag(), s.of(p).to_vec())).collect();
		presets.sort();
		if !any_image {
			// presets for the built-in engine of its id (the pinned awva's), never another package's
			e.c = builtins.iter().find(|b| b.ok && b.is_builtin() && b.c.is_some_and(|c| c.id() == id)).and_then(|b| b.c);
			if e.c.is_none() {
				e.error = format!("presets for \"{id}\", which isn't a built-in engine");
				return;
			}
		} else {
			if base.len() < 7 || base.len() > pin.len() || !pin.starts_with(&base) {
				let what = if base.is_empty() { "no \"awva\" commit".to_string() } else { base.clone() };
				e.error = format!("built for a different awva ({what}; this app needs {})", &pin[..pin.len().min(7)]);
				return;
			}
			let Some(is) = package::find_section(p, KIND_IMAGE, Some(host_tag())) else {
				e.error = format!("no image for this computer ({})", host_tag());
				return;
			};
			if (is.size as usize) < MODULE_HEADER {
				e.error = "image: short".into();
				return;
			}
			let img = is.of(p);
			let mh = ModuleHeader::read(img);
			if mh.magic != MODULE_MAGIC
				|| crc32(0, &img[..252]) != mh.header_crc
				|| mh.reloc_count != 0
				|| MODULE_HEADER as u64 + mh.image_size as u64 > is.size as u64
				|| !field_is(&mh.arch, host_tag())
				|| mh.abi != NSC_ABI
				|| crc32(0, &img[MODULE_HEADER..]) != mh.payload_crc
			{
				e.error = format!("image for {}: damaged or another ABI", host_tag());
				return;
			}
			// copied out (a package can be written again while its engine plays) and loaded
			let copy: PathBuf = cache_dir().join(format!("{}-{}-{}{LIBRARY_SUFFIX}", e.source, now_ns(), self.copies));
			self.copies += 1;
			if !write_file(&copy, &img[MODULE_HEADER..MODULE_HEADER + mh.image_size as usize]) {
				e.error = "the image can't be copied out".into();
				return;
			}
			match nsc::load(&copy) {
				Ok(c) => e.c = Some(c),
				Err(err) => {
					e.error = err.text();
					return;
				}
			}
			let c = e.comp();
			if id != c.id() {
				e.error = format!("the image is {}, the manifest says {id}", c.id());
				e.c = None;
				return;
			}
			e.presets = factory_presets(c);
		}
		e.ok = true;
		add_presets(e, &presets);
		if e.presets.is_empty() && !any_image {
			e.ok = false;
			e.error = "a presets-only package without a preset that loads".into();
		}
	}
}

/// a package's presets (its kind-3 sections, in tag order), each checked by the component's own
/// load_preset(); another engine's preset is listed as refused. A file that is one of the engine's
/// factory presets (its title and every value: a package's image carries its presets/<id> files,
/// which its factory presets are compiled from) is listed once, as the factory preset.
fn add_presets(e: &mut Engine, files: &[(String, Vec<u8>)]) {
	let c = e.comp();
	let mut scratch: Option<Box<Instance>> = None;
	let mut factory: Option<Box<Instance>> = None;
	for (tag, text) in files {
		if scratch.is_none() {
			let mut s = Instance::new(c);
			if !s.init(48000) {
				return;
			}
			scratch = Some(s);
		}
		let s = scratch.as_mut().expect("made above");
		if let Err(why) = s.load_preset(text) {
			e.refused.push(format!("{tag}: {why}"));
			continue;
		}
		let text = String::from_utf8_lossy(text).into_owned();
		let mut p = PresetEntry { factory: -1, ..Default::default() };
		if let Ok(j) = serde_json::from_str::<Value>(&text) {
			p.name = str_of(&j, "title", "");
			if let Some(h) = j.get("heroes").and_then(Value::as_array) {
				p.heroes = h.iter().filter_map(Value::as_str).map(String::from).collect();
			}
		}
		if p.name.is_empty() {
			p.name = tag.clone();
		}
		let mut listed = false;
		for q in &e.presets {
			if q.factory < 0 || q.name != p.name {
				continue;
			}
			if factory.is_none() {
				let mut f = Instance::new(c);
				if !f.init(48000) {
					break;
				}
				factory = Some(f);
			}
			let f = factory.as_mut().expect("made above");
			f.set_preset(q.factory);
			listed = (0..c.num_params()).all(|i| f.param(i) == s.param(i));
			if listed {
				break;
			}
		}
		if listed {
			continue;
		}
		p.text = text;
		e.presets.push(p);
	}
}
