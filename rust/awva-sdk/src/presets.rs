// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The factory presets as files: each preset of an engine as its component saves it (save_preset,
//! titled with its name), named as presets/<engine>/ names them, `<NN>-<slug>.preset.json`. Those
//! files are the source the engines compile in (tools/presets_inc.cmake); saved again they are the
//! same bytes (the test below), so an engine's presets and its files can't drift apart. A factory
//! file names no version of the engine: it is compiled into every version (save_preset names the
//! build's, which the file leaves out, through the format's own reader and writer).
use awva_component::preset::{self, Error, Preset};
use awva_host::{Component, Instance, text};

/// a saved preset file without its engine version
fn without_version(saved: &[u8]) -> Vec<u8> {
	let mut p = Box::new(Preset::new());
	assert_eq!(preset::read(saved, &mut p), Error::None, "a component's own preset file reads");
	p.version.set(b"");
	let mut out = vec![0u8; saved.len() + 1];
	let n = preset::write(&p, &mut out);
	assert!(n > 0, "a preset file without its version fits where it did with it");
	out.truncate(n);
	out
}

/// the file name of factory preset `index` titled `title`: "07-strings.preset.json"
pub fn file_name(index: usize, title: &str) -> String {
	let mut slug = String::new();
	for c in title.bytes() {
		if c.is_ascii_alphanumeric() {
			slug.push(c.to_ascii_lowercase() as char);
		} else if !slug.is_empty() && !slug.ends_with('-') {
			slug.push('-');
		}
	}
	format!("{index:02}-{}.preset.json", slug.trim_end_matches('-'))
}

/// every factory preset of the component as a file: its name and its bytes (none for an engine
/// whose parameters are the sound)
pub fn factory_files(c: Component) -> Vec<(String, Vec<u8>)> {
	(0..c.presets().len())
		.map(|i| {
			let mut inst = Instance::new(c, 48000, 1).unwrap_or_else(|why| panic!("{}: init at 48 kHz: {why}", c.id()));
			inst.set_preset(i as i32);
			let title = text(c.presets()[i].name);
			(file_name(i, title), without_version(&inst.save_preset(title)))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::engines::{LINKED, linked};
	use awva_host::PresetLoad;

	#[test]
	fn a_file_name_is_its_number_and_its_title_in_lower_case_words() {
		assert_eq!(file_name(7, "Strings"), "07-strings.preset.json");
		assert_eq!(file_name(12, "Wurli 200A (bright)!"), "12-wurli-200a-bright.preset.json");
	}

	#[test]
	fn the_engines_save_their_presets_as_the_files_they_compile_in() {
		let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
		for e in LINKED {
			let dir = root.join(e.name);
			let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
				.map(|d| d.filter_map(|f| f.ok()).map(|f| f.file_name().to_string_lossy().into_owned()).collect())
				.unwrap_or_default();
			on_disk.sort();
			let files = factory_files(e.component());
			assert_eq!(files.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), on_disk, "{}: the preset files", e.name);
			for (name, bytes) in files {
				let file = std::fs::read(dir.join(&name)).expect("the file");
				assert!(file == bytes, "{}/{name}: saved, not the file's bytes:\n{}", e.name, String::from_utf8_lossy(&bytes));
			}
		}
	}

	#[test]
	fn a_preset_survives_an_engines_versions_by_name() {
		// (modal's component: a preset file by its parameters' names, as any host loads one)
		let c = linked("modal").expect("modal").component();
		let mut inst = Instance::new(c, 48000, 4).expect("modal at 48 kHz");
		let defaults = inst.values();
		let at = |name: &str| c.param_named(name).unwrap_or_else(|| panic!("no parameter {name}"));
		let own = c.params().len() as i32 - 1; // (the engine's: not "output")

		// every parameter as it is: exact
		let all = inst.save_preset("all");
		assert_eq!(inst.load_preset(&all), Ok(PresetLoad { exact: true, clamped: 0, skipped: 0, missing: 0 }));

		// an older or newer version: one value out of today's range, a step between steps, one
		// parameter it had that this one doesn't, the rest not named
		let old = br#"{"format": "awva-preset/1", "engine": {"id": "modal", "params_hash": "00000001"},
			"params": {"level": 99, "model": 2.6, "retired": 0.5, "decay": 2}}"#;
		inst.set_param(at("upper"), 0.25); // (a parameter not named gets its default, not what was there)
		assert_eq!(inst.load_preset(old), Ok(PresetLoad { exact: false, clamped: 2, skipped: 1, missing: own - 3 }));
		assert_eq!(inst.param(at("level")), c.params()[at("level")].max);
		assert_eq!((inst.param(at("model")), inst.param(at("decay"))), (3.0, 2.0));
		assert_eq!(inst.param(at("upper")), defaults[at("upper")]);
		assert_eq!(inst.preset(), -1);

		// every value in range under another schema hash: loaded as written, but not exact
		let mut p = Box::new(Preset::new());
		assert_eq!(preset::read(&all, &mut p), Error::None);
		p.params_hash ^= 1;
		let mut other = vec![0u8; all.len() + 1];
		let n = preset::write(&p, &mut other);
		assert_eq!(inst.load_preset(&other[..n]), Ok(PresetLoad { exact: false, clamped: 0, skipped: 0, missing: 0 }));

		// another engine's preset, and a text that isn't one: refused, nothing changed
		let level = inst.param(at("level"));
		let va = br#"{"format": "awva-preset/1", "engine": {"id": "va"}, "params": {"level": 0.5}}"#;
		assert_eq!(inst.load_preset(va).map_err(|e| e.to_string()), Err("another engine's preset".into()));
		assert_eq!(inst.load_preset(b"not json").map_err(|e| e.to_string()), Err("syntax".into()));
		assert_eq!(inst.param(at("level")), level);
	}
}
