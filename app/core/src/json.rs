// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// JSON (serde_json's): a member of an object read with its default (the options, manifests,
// presets' titles and heroes).
use serde_json::Value;

/// a JSON object's string member, else def (the simulated devices')
#[cfg(feature = "testing")]
pub fn str_of(v: &Value, k: &str, def: &str) -> String {
	v.get(k).and_then(Value::as_str).unwrap_or(def).to_string()
}
/// a JSON object's bool member, else def
pub fn flag_of(v: &Value, k: &str, def: bool) -> bool {
	v.get(k).and_then(Value::as_bool).unwrap_or(def)
}
/// a JSON object's number member, else def (the simulation's)
#[cfg(feature = "testing")]
pub fn num_of(v: &Value, k: &str, def: f64) -> f64 {
	v.get(k).and_then(Value::as_f64).unwrap_or(def)
}
