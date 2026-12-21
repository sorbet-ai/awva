// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The golden renders' levels (sdk/tests/goldens/levels.txt): "never louder". A golden render
//! fails when its true peak is more than 0.1 dB over its baseline's, or its RMS more than 0.5 dB
//! from its baseline's, or it has no baseline. The file is a log of accepted baselines in
//! sections, each headed by the reason it was accepted; a render's baseline is its last entry:
//!   ## <YYYY-MM-DD>: <reason>
//!   <golden name> <true peak, dBTP> <RMS, dBFS>
//! "-inf" is silence. '#' (not "##") starts a comment line; blank lines are skipped. An entry
//! before any section, a section without a reason or without entries, a name twice in one section,
//! or a malformed line is an error: the file is refused, and every golden render fails with it.
//! A baseline moves only by a new section (tools/goldens/update.sh --reason), and only for a
//! render that moved past the tolerances (either way) or is new: moves within them never rewrite
//! one, so they can't accumulate.
use std::collections::HashMap;
use std::fmt;

use crate::loudness::true_peak_db;

/// how far a render's true peak may rise over its baseline's, dB
pub const PEAK_UP_DB: f64 = 0.1;
/// how far a render's RMS may move from its baseline's, either way, dB
pub const RMS_DB: f64 = 0.5;

/// a render's levels: its true peak (dBTP, ITU-R BS.1770-4: loudness.rs) and its RMS over every
/// sample of every channel (dBFS); -inf for silence
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
	pub true_peak: f64,
	pub rms: f64,
}

impl Levels {
	/// the levels of interleaved channels
	pub fn measure(x: &[f32], channels: usize) -> Levels {
		let e: f64 = x.iter().map(|&v| v as f64 * v as f64).sum();
		let rms = if e > 0.0 { 10.0 * (e / x.len() as f64).log10() } else { f64::NEG_INFINITY };
		Levels { true_peak: true_peak_db(x, channels), rms }
	}
}

/// as the file writes them: "<true peak> <rms>", to 0.01 dB ("-inf": silence)
impl fmt::Display for Levels {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{:.2} {:.2}", self.true_peak, self.rms)
	}
}

/// a level's move from its baseline, dB: 0 when both are the same (silence and silence too), +inf
/// from silence to sound, NaN from or to NaN
fn change(now: f64, then: f64) -> f64 {
	if now == then { 0.0 } else { now - then }
}

/// a move within a tolerance: never NaN
fn within(d: f64, tolerance: f64) -> bool {
	d <= tolerance
}

/// the gate: Err says why the render fails (no baseline, the true peak up, the RMS moved)
pub fn check(baseline: Option<Levels>, now: Levels) -> Result<(), String> {
	let Some(b) = baseline else {
		return Err(format!("no stored levels (now {now}): a new render's baseline needs a reason (tools/goldens/update.sh --reason)"));
	};
	let (dp, dr) = (change(now.true_peak, b.true_peak), change(now.rms, b.rms));
	let mut why = Vec::new();
	if !within(dp, PEAK_UP_DB) {
		why.push(format!("true peak {:.2} dBTP, {dp:+.2} dB over its baseline {:.2} (at most +{PEAK_UP_DB})", now.true_peak, b.true_peak));
	}
	if !within(dr.abs(), RMS_DB) {
		why.push(format!("RMS {:.2} dBFS, {dr:+.2} dB from its baseline {:.2} (at most {RMS_DB} either way)", now.rms, b.rms));
	}
	if why.is_empty() { Ok(()) } else { Err(why.join("; ")) }
}

/// whether a render needs a new baseline: it has none, or it moved past the tolerances either way
/// (the true peak down as well as up)
pub fn moved(baseline: Option<Levels>, now: Levels) -> bool {
	baseline.is_none_or(|b| !(within(change(now.true_peak, b.true_peak).abs(), PEAK_UP_DB) && within(change(now.rms, b.rms).abs(), RMS_DB)))
}

/// the baselines of a levels file: each render's last entry
pub fn parse(text: &str) -> Result<HashMap<String, Levels>, String> {
	let mut all = HashMap::new();
	let mut section: Option<(usize, HashMap<String, Levels>)> = None; // (its line, its entries)
	let close = |s: Option<(usize, HashMap<String, Levels>)>, all: &mut HashMap<String, Levels>| match s {
		Some((at, e)) if e.is_empty() => Err(format!("line {at}: a section without entries")),
		Some((_, e)) => {
			all.extend(e);
			Ok(())
		}
		None => Ok(()),
	};
	for (i, l) in text.lines().enumerate() {
		let n = i + 1;
		let l = l.trim();
		if let Some(head) = l.strip_prefix("##") {
			reason(head.trim()).map_err(|e| format!("line {n}: {e}"))?;
			close(section.take(), &mut all)?;
			section = Some((n, HashMap::new()));
			continue;
		}
		if l.is_empty() || l.starts_with('#') {
			continue;
		}
		let Some((_, entries)) = section.as_mut() else {
			return Err(format!("line {n}: an entry before any section (\"## <YYYY-MM-DD>: <reason>\")"));
		};
		let f: Vec<&str> = l.split_whitespace().collect();
		let [name, tp, rms] = f[..] else {
			return Err(format!("line {n}: \"{l}\": not \"<name> <true peak> <rms>\""));
		};
		let level = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite() || *v == f64::NEG_INFINITY);
		let (Some(true_peak), Some(rms)) = (level(tp), level(rms)) else {
			return Err(format!("line {n}: \"{l}\": the levels are dB numbers or -inf"));
		};
		if entries.insert(name.to_string(), Levels { true_peak, rms }).is_some() {
			return Err(format!("line {n}: {name} twice in one section"));
		}
	}
	close(section, &mut all)?;
	Ok(all)
}

/// a section's head after "##": "<YYYY-MM-DD>: <reason>", the reason not empty
fn reason(head: &str) -> Result<&str, String> {
	let bad = || format!("\"## {head}\": a section's head is \"## <YYYY-MM-DD>: <reason>\", the reason not empty");
	let (date, why) = head.split_once(':').ok_or_else(bad)?;
	let date_ok = date.len() == 10 && date.char_indices().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
	if !date_ok || why.trim().is_empty() {
		return Err(bad());
	}
	Ok(why.trim())
}

#[cfg(test)]
mod tests {
	use super::*;

	const NO: f64 = f64::NEG_INFINITY;
	fn lv(true_peak: f64, rms: f64) -> Levels {
		Levels { true_peak, rms }
	}

	#[test]
	fn the_gate_allows_a_quieter_peak_and_a_small_rms_move_only() {
		let b = Some(lv(-1.0, -20.0));
		assert!(check(b, lv(-1.0, -20.0)).is_ok());
		assert!(check(b, lv(-0.91, -20.0)).is_ok(), "the peak up by 0.09");
		assert!(check(b, lv(-0.89, -20.0)).unwrap_err().contains("true peak"), "the peak up by 0.11");
		assert!(check(b, lv(-6.0, -20.0)).is_ok(), "any peak down");
		assert!(check(b, lv(-1.0, -19.6)).is_ok());
		assert!(check(b, lv(-1.0, -20.4)).is_ok());
		assert!(check(b, lv(-1.0, -19.4)).unwrap_err().contains("RMS"));
		assert!(check(b, lv(-1.0, -20.6)).unwrap_err().contains("RMS"));
		let both = check(b, lv(0.0, -10.0)).unwrap_err();
		assert!(both.contains("true peak") && both.contains("RMS"), "{both}");
		assert!(check(None, lv(-1.0, -20.0)).unwrap_err().contains("no stored levels"));
		assert!(check(b, lv(f64::NAN, -20.0)).is_err(), "NaN never passes");
		assert!(check(b, lv(-1.0, f64::NAN)).is_err());
	}

	#[test]
	fn silence_compares_with_silence_and_with_sound() {
		let quiet = Some(lv(NO, NO));
		assert!(check(quiet, lv(NO, NO)).is_ok());
		assert!(!moved(quiet, lv(NO, NO)));
		assert!(check(quiet, lv(-90.0, NO)).is_err(), "sound where there was silence");
		assert!(check(quiet, lv(NO, -120.0)).is_err());
		let b = Some(lv(-1.0, -20.0));
		assert!(check(b, lv(NO, -20.0)).is_ok(), "a peak down to nothing");
		assert!(check(b, lv(-1.0, NO)).is_err(), "the RMS down to nothing");
		assert!(moved(b, lv(NO, NO)));
		assert_eq!(Levels::measure(&[0.0; 4800], 2), lv(NO, NO));
		assert_eq!(lv(NO, NO).to_string(), "-inf -inf");
		let p = parse("## 2026-12-20: why\ng -inf -inf\n").unwrap();
		assert_eq!(p["g"], lv(NO, NO));
	}

	#[test]
	fn a_baseline_moves_only_past_the_tolerances_either_way() {
		let b = Some(lv(-1.0, -20.0));
		assert!(moved(None, lv(-1.0, -20.0)), "new");
		assert!(!moved(b, lv(-0.95, -19.6)));
		assert!(!moved(b, lv(-1.05, -20.4)));
		assert!(moved(b, lv(-1.2, -20.0)), "the peak down past 0.1");
		assert!(moved(b, lv(-0.8, -20.0)));
		assert!(moved(b, lv(-1.0, -20.6)));
		assert!(moved(b, lv(-1.0, -19.4)));
	}

	#[test]
	fn measured_levels_of_a_square_wave() {
		// a ±0.5 square: RMS 0.5 (-6.02 dBFS); its true peak over its samples' (the sinc's ringing)
		let x: Vec<f32> = (0..4800).map(|i| if (i / 24) % 2 == 0 { 0.5 } else { -0.5 }).collect();
		let l = Levels::measure(&x, 1);
		assert!((l.rms - -6.02).abs() < 0.01, "{l}");
		assert!(l.true_peak > -6.03, "{l}");
	}

	#[test]
	fn the_last_entry_of_a_render_is_its_baseline() {
		let t =
			"# a comment\n\n## 2026-12-20: the first\na -1.00 -20.00\nb -2.00 -30.00\n\n## 2026-12-21: a fix\n# b only\nb -1.50 -29.00\n";
		let p = parse(t).unwrap();
		assert_eq!(p.len(), 2);
		assert_eq!(p["a"], lv(-1.0, -20.0));
		assert_eq!(p["b"], lv(-1.5, -29.0));
		let again = format!("{t}## 2026-12-22: back\nb -2.00 -30.00\n");
		assert_eq!(parse(&again).unwrap()["b"], lv(-2.0, -30.0));
	}

	#[test]
	fn a_file_without_reasons_is_refused() {
		let err = |t: &str| parse(t).unwrap_err();
		assert!(err("a -1 -20\n").contains("before any section"));
		assert!(err("## 2026-12-20:\na -1 -20\n").contains("reason"), "an empty reason");
		assert!(err("##   2026-12-20:   \na -1 -20\n").contains("reason"), "a reason of spaces");
		assert!(err("## the reason, no date\na -1 -20\n").contains("reason"));
		assert!(err("## 20261220: why\na -1 -20\n").contains("reason"), "not a date");
		assert!(err("##\na -1 -20\n").contains("reason"));
		assert!(err("## 2026-12-20: why\n").contains("without entries"));
		assert!(err("## 2026-12-20: why\n## 2026-12-21: and\na -1 -20\n").contains("without entries"));
		assert!(err("## 2026-12-20: why\na -1\n").contains("line 2"));
		assert!(err("## 2026-12-20: why\na -1 -20 3\n").contains("line 2"));
		assert!(err("## 2026-12-20: why\na loud -20\n").contains("dB numbers"));
		assert!(err("## 2026-12-20: why\na NaN -20\n").contains("dB numbers"));
		assert!(err("## 2026-12-20: why\na -1 inf\n").contains("dB numbers"));
		assert!(err("## 2026-12-20: why\na -1 -20\na -1 -20\n").contains("twice"));
		assert!(parse("# only comments\n").unwrap().is_empty());
		assert_eq!(reason("2026-12-20: a: b").unwrap(), "a: b");
	}

	#[test]
	fn written_levels_read_back() {
		let l = lv(-0.8312, -21.456);
		let p = parse(&format!("## 2026-12-20: why\ng {l}\n")).unwrap();
		assert_eq!(p["g"], lv(-0.83, -21.46));
		assert!(check(Some(p["g"]), l).is_ok());
	}
}
