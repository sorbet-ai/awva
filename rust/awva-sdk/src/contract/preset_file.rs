// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Preset files (awva-preset/1, awva/preset.h) as a host that reads them itself has them: read and
//! resolved against the component's parameters by name, then given to load_values (nsc.h: what an
//! embedded component's host does, bit for bit what load_preset does on a PC); and a component's
//! values saved as one. Any profile of a component, the embedded one too.
use std::ffi::CStr;

use awva_component::abi::{NSC_PARAM_STEPS, NSC_PARAM_TOGGLE, NscParam, schema_hash};
use awva_component::dsp::{ParamDesc, ParamKind, ParamText};
use awva_component::preset::{self, Error, Preset, Resolved};
use awva_host::{Instance, cstr};

/// what loading a preset did (preset.h resolve's report)
pub struct Loaded {
	/// the same schema hash, every value as written, nothing skipped or missing
	pub exact: bool,
	pub clamped: usize,
	pub skipped: usize,
	pub missing: usize,
}

/// a component's parameters (its engine's: without output) as preset.h resolves against them
fn descs(params: &[NscParam]) -> Vec<ParamDesc> {
	let s = |p| cstr(p).unwrap_or(c"");
	params
		.iter()
		.map(|p| ParamDesc {
			name: s(p.name),
			group: s(p.group),
			min: p.min,
			max: p.max,
			kind: match p.kind {
				NSC_PARAM_STEPS => ParamKind::Steps,
				NSC_PARAM_TOGGLE => ParamKind::Toggle,
				_ => ParamKind::Continuous,
			},
			def: p.def,
			text: ParamText { label: s(p.label), hover: s(p.hover), icon: s(p.icon) },
		})
		.collect()
}

/// the text of a preset file; Err: not one
pub fn read(json: &[u8]) -> Result<Box<Preset>, &'static CStr> {
	let mut p = Box::new(Preset::new());
	match preset::read(json, &mut p) {
		Error::None => Ok(p),
		e => Err(preset::error_name(e)),
	}
}

/// a preset file onto an instance whose engine's parameters are params; Err: why it was refused
/// (nothing changed)
pub fn load(e: &mut Instance, params: &[NscParam], json: &[u8]) -> Result<Loaded, String> {
	let p = read(json).map_err(|e| e.to_string_lossy().into_owned())?;
	let d = descs(params);
	let defaults: Vec<f32> = params.iter().map(|p| p.def).collect();
	let mut values = vec![0.0f32; params.len()];
	let mut r = Box::new(Resolved::new());
	preset::resolve(&p, e.c().id().as_bytes(), schema_hash(&d), &d, &defaults, &mut values, &mut r);
	if r.refused {
		return Err(format!("another engine's preset ({})", String::from_utf8_lossy(p.engine.as_bytes())));
	}
	if !e.load_values(&values) {
		return Err(format!("load_values refused {} values", values.len()));
	}
	Ok(Loaded { exact: r.exact, clamped: r.num_clamped, skipped: r.num_skipped, missing: r.num_missing })
}

/// an instance's values (its engine's parameters, params) as a preset file: its engine, the
/// schema hash, every parameter by name, the current preset's heroes
pub fn save(e: &Instance, params: &[NscParam], title: &str, description: &str) -> Vec<u8> {
	let mut p = Box::new(Preset::new());
	p.engine.set(e.c().id().as_bytes());
	p.params_hash = schema_hash(&descs(params));
	p.has_hash = true;
	p.title.set(title.as_bytes());
	p.description.set(description.as_bytes());
	for h in e.c().hero_names(e.preset()).into_iter().take(preset::MAX_HEROES) {
		p.heroes[p.num_heroes].set(h.as_bytes());
		p.num_heroes += 1;
	}
	for (i, d) in params.iter().enumerate() {
		p.add_param(awva_host::text(d.name).as_bytes(), e.param(i));
	}
	let mut out = vec![0u8; 32768];
	let n = preset::write(&p, &mut out);
	out.truncate(n);
	out
}
