// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The factory presets, and presets as files (awva/preset.h):
//!   presets        names and numbering; switching while notes sound stays finite and bounded
//!   presets.files  each factory preset is its file (presets/<engine>/<NN>-<name>.preset.json),
//!                  by name, bit for bit
//!   presets.saved  what an engine saves, it loads: the same values and sound
use std::collections::HashSet;
use std::path::Path;

use awva_host::text;

use crate::contract::play::{Keys, Rng, SR, Under, blocks, hold, phrase, play, same_bits};
use crate::contract::preset_file::{load, read, save};
use crate::contract::{Report, Subject, check};
use crate::json::g;

pub fn presets(s: &Subject, r: &mut Report) {
	let np = s.c.presets().len() as i32;
	let mut e = s.fresh(-1);
	let mut names = HashSet::new();
	for i in 0..np {
		let n = s.preset_name(i).unwrap_or("");
		check!(r, !n.is_empty(), "preset {i}: a name");
		check!(r, names.insert(n), "preset {i}: a name of its own, not {n}");
		e.set_preset(i);
		check!(r, e.preset() == i, "preset {i}: set, it reads {}", e.preset());
	}
	if np == 0 {
		return;
	}
	// a chord held while the presets go round, twice, every 0.1 s
	let mut k = Keys::new(e.voices(), SR);
	let mut next = 0;
	let st = play(&mut e, &mut k, blocks(0.2 * np as f64 + 1.0, SR), None, |b, k, e| {
		phrase(k, b % blocks(1.4, SR), 0.0);
		if b % blocks(0.1, SR) == 0 {
			e.set_preset(next % np);
			next += 1;
		}
	});
	check!(r, st.nonfinite == 0, "{} non-finite samples", st.nonfinite);
	check!(r, st.peak <= s.peak_fuzz(), "the peak {}", g(st.peak as f64, 6));
}

/// the factory preset file of preset i (<dir>/<engine>/<NN>-<name>.preset.json), if there is one
fn preset_file(dir: &Path, engine: &str, i: i32) -> Option<Vec<u8>> {
	let nn = format!("{i:02}-");
	let f = std::fs::read_dir(dir.join(engine)).ok()?.filter_map(|f| f.ok()).find(|f| {
		let n = f.file_name().to_string_lossy().into_owned();
		n.starts_with(&nn) && n.len() > 12 && n.ends_with(".preset.json")
	})?;
	std::fs::read(f.path()).ok()
}

/// the phrase from a quiet start (the parameters' glides settled)
fn render_phrase(e: &mut Under) -> Vec<f32> {
	let mut k = Keys::new(e.voices(), SR);
	let mut out = Vec::new();
	hold(e, &mut k, 100, Some(&mut out));
	play(e, &mut k, blocks(1.0, SR), Some(&mut out), |b, k, _| phrase(k, b, 0.0));
	out
}

/// The factory presets are data: each engine's presets/<engine>/<NN>-<name>.preset.json is its
/// preset NN by name. Loaded by name onto an engine (preset.h resolve, then load_values) it is
/// exact, every parameter reads back as set_preset(NN) leaves it, and the engine plays bit for bit
/// as with set_preset(NN). A preset that set state no parameter holds would fail here (that state
/// belongs in a parameter: wind's instrument, modal's model). Its title is the preset's name, its
/// heroes the preset's.
pub fn files(s: &Subject, r: &mut Report) {
	let np = s.c.presets().len() as i32;
	if np == 0 || s.params().is_empty() {
		return;
	}
	let Some(dir) = &s.presets_dir else {
		r.skip("no --presets folder (the factory presets as files)");
		return;
	};
	for i in 0..np {
		let at = s.label(i);
		let Some(json) = preset_file(dir, s.name(), i) else {
			r.fail(format!("preset {at}: no {}/{}/{i:02}-*.preset.json", dir.display(), s.name()));
			continue;
		};
		let mut a = s.fresh(i);
		let mut b = s.fresh(s.presets()[0]);
		let loaded = match load(&mut b, s.params(), &json) {
			Ok(l) => l,
			Err(why) => {
				r.fail(format!("preset {at}: its file refused: {why}"));
				continue;
			}
		};
		check!(r, loaded.exact, "preset {at}: its file loads exactly");
		check!(
			r,
			loaded.clamped + loaded.skipped + loaded.missing == 0,
			"preset {at}: {} clamped, {} skipped, {} missing",
			loaded.clamped,
			loaded.skipped,
			loaded.missing
		);
		for (k, d) in s.params().iter().enumerate() {
			check!(
				r,
				a.param(k).to_bits() == b.param(k).to_bits(),
				"preset {at}: {} is {} from the file, {} as the preset",
				text(d.name),
				b.param(k),
				a.param(k)
			);
		}
		check!(r, same_bits(&render_phrase(&mut a), &render_phrase(&mut b)), "preset {at}: the file plays as the preset, bit for bit");
		let Ok(p) = read(&json) else { continue }; // (it loaded: it reads)
		check!(r, p.title.as_bytes() == s.preset_name(i).unwrap_or("").as_bytes(), "preset {at}: its file's title");
		let file_heroes: Vec<&[u8]> = p.heroes[..p.num_heroes].iter().map(|h| h.as_bytes()).collect();
		let heroes: Vec<&[u8]> = s.c.hero_names(i).into_iter().map(str::as_bytes).collect();
		check!(r, file_heroes == heroes, "preset {at}: its file's heroes are the preset's");
	}
}

/// What an engine saves, it loads: the values of a played-with engine, saved as a preset, written
/// as JSON, read and loaded onto a fresh engine, are bit for bit the same and so is the sound.
pub fn saved(s: &Subject, r: &mut Report) {
	let params = s.params();
	if params.is_empty() {
		return;
	}
	for p in s.presets() {
		let at = s.label(p);
		let mut a = s.fresh(p);
		let mut rng = Rng(0x5eed_u32.wrapping_add((p + 7) as u32));
		for (i, d) in params.iter().enumerate() {
			if rng.unit() < 0.5 {
				a.set_param(i, rng.range(d.min, d.max));
			}
		}
		let json = save(&a, params, "test", "a saved preset");
		check!(r, !json.is_empty(), "preset {at}: saved");
		let mut b = s.fresh(s.presets()[0]);
		match load(&mut b, params, &json) {
			Ok(l) => {
				check!(r, l.exact, "preset {at}: the saved preset loads exactly");
			}
			Err(why) => r.fail(format!("preset {at}: the saved preset refused: {why}")),
		}
		for (i, d) in params.iter().enumerate() {
			check!(
				r,
				a.param(i).to_bits() == b.param(i).to_bits(),
				"preset {at}: {} saved {}, loaded {}",
				text(d.name),
				a.param(i),
				b.param(i)
			);
		}
		// both from the same values as presets: the same sound
		let mut c = s.fresh(s.presets()[0]);
		check!(r, load(&mut c, params, &json).is_ok(), "preset {at}: the saved preset loads again");
		check!(r, same_bits(&render_phrase(&mut b), &render_phrase(&mut c)), "preset {at}: the same values, the same sound");
	}
}
