// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The core without the UI, for smoke runs, renders and CI. Never opens an audio device unless
// told to (it has no option for that: every mode here runs the null sink or renders offline).
//
//   awva_app_cli version
//       the awva commit it's built on and the component ABI it loads: {"awva": "<commit>", "abi": N}
//   awva_app_cli list [--engines DIR] [--builtin DIR]
//       the catalog (built-in engines and packages) as JSON
//   awva_app_cli smoke [--engine KEY] [--seconds S] [--probe OUT.wav] [--engines DIR] [--builtin DIR]
//       the live path with the null sink: the core started (no audio device, no MIDI ports), the
//       MPE controller stream sent in real time through Core::ump() (the same rings, timestamps and
//       frames as a port's messages), the output tapped to OUT.wav; checks that it sounds and that
//       no sample passes the limiter's ceiling
//   awva_app_cli check --engine KEY [--against KEY] [--engines DIR] [--builtin DIR]
//       an engine as the app would play it: listed and playable (else its reason, exit 1), every
//       preset rendered offline (the MPE controller phrase, 3 s, 0 dB): finite, sounding, its peak
//       and RMS; with --against another engine (e.g. builtin:<id>), every preset compared sample
//       for sample with that engine's preset of the same name
//   awva_app_cli render --engine KEY [--preset I] [--seconds S] [--rate R] [--master-db DB] --out OUT.wav
//       the MPE controller stream rendered offline through the same Player and safety chain
//   awva_app_cli devices
//       the default output's offer, and every output listed (opens no stream, plays nothing)
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use awva_core::audio::{AudioOut, query_output_json};
use awva_core::awva_host::abi::NSC_ABI;
use awva_core::awva_host::paths::{cache_dir, data_dir};
use awva_core::catalog::{AWVA_COMMIT, Catalog};
use awva_core::offline::{mpe_controller_performance, render_offline};
use awva_core::platform::{exe_dir, read_file};
use awva_core::safety::CEILING;
use awva_core::wav::write_wav;
use awva_core::{Core, OutputDeviceInfo};
use serde_json::json;

struct Args(Vec<String>);

impl Args {
	/// the value after name (from the third argument on), else def
	fn get(&self, name: &str, def: &str) -> String {
		let a = &self.0;
		(2..a.len().saturating_sub(1)).find(|&i| a[i] == name).map_or_else(|| def.to_string(), |i| a[i + 1].clone())
	}
	/// the number after name, else def; one that isn't a number ends the CLI (exit 2)
	fn num<T: std::str::FromStr>(&self, name: &str, def: T) -> T {
		let v = self.get(name, "");
		if v.is_empty() {
			return def;
		}
		v.parse().unwrap_or_else(|_| {
			eprintln!("awva_app_cli: {name} {v}: not a number");
			std::process::exit(2)
		})
	}
	fn path(&self, name: &str, def: PathBuf) -> PathBuf {
		let v = self.get(name, "");
		if v.is_empty() { def } else { PathBuf::from(v) }
	}
	/// the core's options: the null sink, no MIDI, no data folder (nothing of the user's written)
	fn options(&self, probe: Option<PathBuf>) -> serde_json::Value {
		let mut o = json!({"no_audio": true, "midi": false});
		for (flag, key) in [("--engines", "engines_dir"), ("--builtin", "builtin_dir")] {
			let v = self.get(flag, "");
			if !v.is_empty() {
				o[key] = v.into();
			}
		}
		if !self.get("--period", "").is_empty() {
			o["null_period"] = self.num::<i32>("--period", 0).into();
		}
		if let Some(p) = probe {
			o["probe_wav"] = p.to_string_lossy().into_owned().into();
		}
		o
	}
}

fn start(o: &serde_json::Value) -> Option<Core> {
	Core::start(&awva_core::Options::from_json(o)).ok()
}

fn smoke(a: &Args) -> ExitCode {
	let probe = a.path("--probe", cache_dir().join("smoke.wav"));
	let seconds = a.num("--seconds", 4.0);
	let Some(mut core) = start(&a.options(Some(probe.clone()))) else { return ExitCode::from(2) };
	let key = a.get("--engine", "");
	if !key.is_empty()
		&& let Err(e) = core.select_engine(&key)
	{
		eprintln!("smoke: {e}");
		core.stop();
		return ExitCode::from(2);
	}
	if let Err(e) = core.set_master_db(0.0) {
		eprintln!("smoke: {e}");
		core.stop();
		return ExitCode::from(2);
	}
	println!("smoke: {}", serde_json::to_string(&core.audio()).unwrap_or_default());
	// the controller's stream, each message at its time (48 kHz frames on the core's clock)
	let ev = mpe_controller_performance(48000, seconds);
	std::thread::sleep(Duration::from_millis(400)); // (past the fade-in)
	let t0 = Instant::now();
	for e in &ev {
		let at = t0 + Duration::from_nanos((e.frame as f64 * 1e9 / 48000.0) as u64);
		let now = Instant::now();
		if at > now {
			std::thread::sleep(at - now);
		}
		core.ump(&e.w[..1]);
	}
	std::thread::sleep(Duration::from_millis(800));
	let st = core.status();
	println!("smoke: {} MIDI messages, {} xruns, {} faults, cpu {:.3}", st.midi_events, st.xruns, st.faults, st.cpu);
	println!("smoke: latency {}", serde_json::to_string(&core.latency()).unwrap_or_default());
	core.stop();
	// the tap: it sounds, and nothing above the ceiling
	let Some(wav) = read_file(&probe, 1 << 30).filter(|w| w.len() >= 44) else {
		eprintln!("smoke: no probe file {}", probe.display());
		return ExitCode::from(1);
	};
	let s: Vec<f32> = wav[44..].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
	let n = s.len();
	let (mut peak, mut sq) = (0.0f64, 0.0f64);
	for &x in &s {
		peak = peak.max(x.abs() as f64);
		sq += x as f64 * x as f64;
	}
	let rms = if n > 0 { (sq / n as f64).sqrt() } else { 0.0 };
	println!("smoke: probe {}: {} frames, peak {peak:.4}, rms {rms:.4}", probe.display(), n / 2);
	let ok = n > 48000 && rms > 1e-4 && peak <= CEILING as f64 * 1.0001 && st.faults == 0;
	println!("smoke: {}", if ok { "ok" } else { "FAILED" });
	if ok { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

fn catalog(a: &Args) -> Catalog {
	let mut cat = Catalog::default();
	cat.scan(&a.path("--builtin", exe_dir().join("engines")), &a.path("--engines", data_dir().join("engines")));
	cat
}

fn check(a: &Args) -> ExitCode {
	let cat = catalog(a);
	let (key, vs) = (a.get("--engine", ""), a.get("--against", ""));
	let Some(e) = cat.find(&key) else {
		println!("check: {key} isn't listed");
		return ExitCode::from(1);
	};
	if !e.ok {
		println!("check: {key} is refused: {}", e.error);
		return ExitCode::from(1);
	}
	let reference = if vs.is_empty() { None } else { cat.find(&vs) };
	if !vs.is_empty() && !reference.is_some_and(|r| r.ok) {
		println!("check: {vs} (to compare with) isn't playable");
		return ExitCode::from(1);
	}
	let c = e.comp();
	println!("check: {key} \"{}\": {} {}, {} presets", e.label, c.name(), c.version(), e.presets.len());
	for r in &e.refused {
		println!("  preset refused: {r}");
	}
	let rate = 48000;
	let ev = mpe_controller_performance(rate, 3.0);
	let mut ok = e.refused.is_empty();
	let n = e.presets.len().max(1);
	for i in 0..n {
		let p = e.presets.get(i);
		let name = p.map_or("(default)", |p| p.name.as_str());
		let Some((l, r)) = render_offline(c, p, false, &ev, (rate * 3) as u64, rate, 0.0, true) else {
			println!("  {name:<24} doesn't render");
			ok = false;
			continue;
		};
		let (mut peak, mut sq, mut finite) = (0.0f64, 0.0f64, true);
		for k in 0..l.len() {
			finite = finite && l[k].is_finite() && r[k].is_finite();
			peak = peak.max(l[k].abs() as f64);
			sq += l[k] as f64 * l[k] as f64;
		}
		let rms = (sq / l.len().max(1) as f64).sqrt();
		let sounds = finite && rms > 1e-5;
		let mut cmp = String::new();
		if let Some(rf) = reference {
			let q = rf.presets.iter().rfind(|x| p.is_some_and(|p| x.name == p.name));
			if p.is_some() && q.is_none() {
				cmp = "  (no preset of that name to compare)".into();
			} else if let Some((rl, rr)) = render_offline(rf.comp(), q, false, &ev, (rate * 3) as u64, rate, 0.0, true) {
				let diff =
					(0..l.len().min(rl.len())).filter(|&k| l[k].to_bits() != rl[k].to_bits() || r[k].to_bits() != rr[k].to_bits()).count();
				cmp = if diff > 0 { format!("  differs from {vs} in {diff} frames") } else { format!("  bit for bit {vs}'s") };
			}
		}
		println!(
			"  {name:<24} {} peak {:6.1} dBFS, rms {:6.1} dBFS{cmp}",
			if sounds { "ok  " } else { "FAIL" },
			20.0 * peak.max(1e-12).log10(),
			20.0 * rms.max(1e-12).log10()
		);
		ok = ok && sounds;
	}
	println!("check: {}", if ok { "ok" } else { "FAILED" });
	if ok { ExitCode::SUCCESS } else { ExitCode::from(1) }
}

fn render(a: &Args) -> ExitCode {
	let cat = catalog(a);
	let out = a.get("--out", "");
	let e = cat.find(&a.get("--engine", "")).filter(|e| e.ok);
	let Some(e) = e.filter(|_| !out.is_empty()) else {
		eprintln!("render: --engine KEY (a catalog key, e.g. builtin:va) and --out OUT.wav");
		return ExitCode::from(2);
	};
	let rate = a.num("--rate", 48000);
	let d = e.comp().desc();
	if !(d.min_rate..=d.max_rate).contains(&rate) {
		eprintln!("render: --rate {rate}: {} runs at {} to {} Hz", e.key, d.min_rate, d.max_rate);
		return ExitCode::from(2);
	}
	let seconds = a.num("--seconds", 4.0);
	let pi: i32 = a.num("--preset", -1);
	let p = usize::try_from(pi).ok().and_then(|i| e.presets.get(i));
	let frames = (rate as f64 * seconds) as u64;
	let db = a.num("--master-db", 0.0f32);
	let Some((l, r)) = render_offline(e.comp(), p, false, &mpe_controller_performance(rate, seconds), frames, rate, db, true) else {
		return ExitCode::from(1);
	};
	if !write_wav(std::path::Path::new(&out), rate, &l, &r) {
		return ExitCode::from(1);
	}
	println!("render: {out}, {} frames", l.len());
	ExitCode::SUCCESS
}

fn main() -> ExitCode {
	let a = Args(std::env::args().collect());
	match a.0.get(1).map(String::as_str).unwrap_or("") {
		"version" => {
			println!("{{\"awva\":\"{AWVA_COMMIT}\",\"abi\":{NSC_ABI}}}");
			ExitCode::SUCCESS
		}
		"list" => {
			let Some(mut core) = start(&a.options(None)) else { return ExitCode::from(2) };
			println!("{}", serde_json::to_string(&core.catalog()).unwrap_or_default());
			core.stop();
			ExitCode::SUCCESS
		}
		"smoke" => smoke(&a),
		"render" => render(&a),
		"check" => check(&a),
		"devices" => {
			// (the default output's offer, and every output listed; opens no stream, plays nothing)
			let outs: Vec<OutputDeviceInfo> = AudioOut::device()
				.devices()
				.into_iter()
				.map(|d| OutputDeviceInfo { id: d.id, name: d.name, bus: d.bus, is_default: d.is_default })
				.collect();
			println!("{}\n{}", query_output_json(), serde_json::to_string(&outs).unwrap_or_default());
			ExitCode::SUCCESS
		}
		_ => {
			eprintln!("usage: awva_app_cli version|list|check|smoke|render|devices [options] (see the source's header)");
			ExitCode::from(2)
		}
	}
}
