// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva_render: any engine and preset, played by controls (a controls file: the scripted
//! performances, a key stream, an embedded host's capture) or by MIDI (a UMP file, a MIDI file), to
//! a WAV (and raw float32), through awva-host's offline renderer (Offline: the app's Player, block
//! by block; the engine's own samples, or after the master effects). It says on stderr
//! exactly which engine, preset and input it used (the input file's absolute path, size and
//! checksum), and refuses anything it can't find rather than falling back to something else.
//!
//! Usage: awva_render --engine NAME|LIBRARY [--preset N|NAME] INPUT [options]
//!   --engine          an engine linked in by name (--list shows them), or a component library's
//!                     path (an engine of another project, built by awva_add_component)
//!   INPUT (exactly one):
//!     --ctl FILE      the engine's controls, float32 per block: 10 voices x (pitch, pressure,
//!                     pressure_rate, timbre, starts: the notes started on it), then the
//!                     instrument's 5 (sustain, accel_g, spin x 3).
//!                     The scripted performances are such files (tools/harness: awva_performance_files)
//!     --ump FILE      timed UMP packets, a text file: one a line, "<frame> <word> [<word> ...]"
//!                     (decimal frame, hex words), '#' a comment; through the component's MIDI side
//!     --midi FILE     a Standard MIDI File, MIDI 1.0 or MPE (as MIDI 1.0 in UMP), the same way
//!   --seconds S       length (default: the input's: a controls file's blocks, a MIDI or UMP
//!                     file's length + 2 s), plus --tail
//!   --tail S          seconds after the input's own length (default 0)
//!   --settle S        seconds of silence rendered before the input and not written (default 0):
//!                     the parameter glide of --set has arrived when the input starts
//!   --mono            (MIDI) mono: one voice, played by every held note (the engine's family)
//!   --control-hz H    (MIDI) the control rate MIDI is taken at, Hz (default 0: every block; an
//!                     embedded host's scan, e.g. 500)
//!   --nv N            voices (default 10)
//!   --rate HZ         sample rate (default 48000); the block is always 32
//!   --set NAME=V      a parameter, written with its rule (clamped) after the preset; repeatable
//!   --params          the parameters after --preset and --set: "name group min max value", and exit
//!   --fx              through the master effects (default parameters): stereo
//!   --ftz             subnormals flushed, as a plugin's process() runs (default: the host's own
//!                     floating-point mode, NSC_MODE_KEEP_DENORMALS)
//!   (controls only: the engine's controls are the component's own with MIDI)
//!   --transpose T     every note the engine gets moved by T semitones
//!   --notes N1,N2,..  every new press takes the next note of the list, in turn
//!   --ctl-out FILE    the controls the engine got (the --ctl layout)
//!   --out FILE.f32    the render as float32: the engine's channels (a mono engine's one), L R
//!                     interleaved through the effects
//!   --wav FILE.wav    16 bit WAV, clipped at full scale (1); its INFO chunk names the engine,
//!                     preset and input
//!   --manifest FILE   a JSON record of the render: engine, preset, parameters, input, settings,
//!                     outputs, peak and hash
//!   --listen          a render for ears: stereo through the master effects, normalised to --lufs
//!                     (integrated loudness, ITU-R BS.1770-4; default -23, EBU R128) with its true
//!                     peak (4x oversampled) at or under --true-peak (dBTP, default -1); --wav is then
//!                     24 bit, not scaled or clipped. Refused (exit 1, nothing written) if it is
//!                     silent, non-finite, or would pass the ceiling at that loudness. The scripted
//!                     performances are stress scripts for regression, not for listening.
//!   --lufs L, --true-peak C   the listening render's loudness and ceiling
//!   --check           fail (exit 1) on non-finite output, a peak over --max-peak (default 2, the
//!                     output's scale), or with --silent-after T any sample above 2.5e-5 after T s
//!                     or voices still active
//!   --expect HASH     fail unless the render's hash (FNV-1a 64 of the float bits) is HASH
//!   --golden-name N   with AWVA_GOLDEN_OUT=<dir>: write the hash to <dir>/N.hash instead
//!   --levels FILE     (with --golden-name N) fail unless the render's levels are within N's
//!                     baseline in FILE (sdk/tests/goldens/levels.txt; awva_sdk::levels: the true
//!                     peak at most 0.1 dB up, the RMS within 0.5 dB); with AWVA_GOLDEN_OUT, write
//!                     them to <dir>/N.levels instead when they moved past those either way or N has
//!                     none (a baseline to accept: tools/goldens/update.sh --reason). A FILE that
//!                     can't be read or parsed fails either way
//!   --compare FILE.f32  how far the render is from another (an --out of an earlier build): the
//!                     samples that differ and the largest difference, absolute and in dB re 1.0
//!   --list            the engines linked in and their presets, and exit
//! stdout: "hash <hex>". Exit 2: bad arguments or an input that can't be read; exit 1: --check,
//! --expect, --levels or --listen failed. Renders are deterministic: the same input and settings
//! give the same hash on every run.
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use awva_component::abi::NSC_BLOCK;
use awva_host::{Offline, Render, Tap, TimedUmp, text};
use awva_sdk::engines::{LINKED, engine, find_preset};
use awva_sdk::files::{hash_samples, identity, read_f32, write_f32, write_wav16, write_wav24};
use awva_sdk::input::{CTL_WIDTH, Controls, Input, Source, at_rest};
use awva_sdk::json::{self, g};
use awva_sdk::levels::{self, Levels};
use awva_sdk::loudness::{loudness, true_peak_db};

fn fail(msg: impl AsRef<str>) -> ! {
	eprintln!("awva_render: {}", msg.as_ref());
	std::process::exit(2)
}

fn list() {
	for e in LINKED {
		let c = e.component();
		println!("engine {} (rust/engines/{}): {}", e.name, e.name, c.summary());
		for (i, p) in c.presets().iter().enumerate() {
			println!("  preset {i} {}", text(p.name));
		}
	}
}

/// --notes: the list
fn parse_notes(s: &str) -> Vec<f32> {
	let v: Vec<f32> = s
		.split(',')
		.filter(|t| !t.is_empty())
		.map(|t| t.parse::<f64>().map(|x| x as f32).unwrap_or_else(|_| fail(format!("--notes: \"{t}\" is not a number"))))
		.collect();
	if v.is_empty() {
		fail("--notes: no notes");
	}
	v
}

#[derive(Default)]
struct Args {
	engine: Option<String>,
	preset: Option<String>,
	ctl: Option<PathBuf>,
	ump: Option<PathBuf>,
	midi: Option<PathBuf>,
	compare: Option<PathBuf>,
	out: Option<PathBuf>,
	wav: Option<PathBuf>,
	ctl_out: Option<PathBuf>,
	manifest: Option<PathBuf>,
	expect: Option<String>,
	golden_name: Option<String>,
	levels: Option<PathBuf>,
	seconds: Option<f64>,
	silent_after: Option<f64>,
	tail: f64,
	settle: f64,
	max_peak: f64,
	lufs: f64,
	true_peak: f64,
	nv: i32,
	rate: i32,
	control_hz: i32,
	transpose: f32,
	notes: Vec<f32>,
	sets: Vec<(String, f32)>,
	mono: bool,
	fx: bool,
	ftz: bool,
	check: bool,
	params: bool,
	listen: bool,
}

fn parse_args() -> Args {
	let mut a = Args { max_peak: 2.0, lufs: -23.0, true_peak: -1.0, nv: 10, rate: 48000, ..Default::default() };
	let mut it = std::env::args().skip(1);
	while let Some(s) = it.next() {
		let mut next = || it.next().unwrap_or_else(|| fail(format!("{s} needs a value")));
		let num = |v: String| v.parse::<f64>().unwrap_or_else(|_| fail(format!("{s}: \"{v}\" is not a number")));
		let int = |v: String| v.parse::<i32>().unwrap_or_else(|_| fail(format!("{s}: \"{v}\" is not a whole number")));
		match s.as_str() {
			"--engine" => a.engine = Some(next()),
			"--preset" => a.preset = Some(next()),
			"--ctl" => a.ctl = Some(next().into()),
			"--ump" => a.ump = Some(next().into()),
			"--midi" => a.midi = Some(next().into()),
			"--mono" => a.mono = true,
			"--control-hz" => a.control_hz = int(next()),
			"--compare" => a.compare = Some(next().into()),
			"--listen" => a.listen = true,
			"--lufs" => a.lufs = num(next()),
			"--true-peak" => a.true_peak = num(next()),
			"--seconds" => a.seconds = Some(num(next())),
			"--tail" => a.tail = num(next()),
			"--settle" => a.settle = num(next()),
			"--nv" => a.nv = int(next()),
			"--rate" => a.rate = int(next()),
			"--set" => {
				let kv = next();
				let v = kv
					.split_once('=')
					.filter(|(k, _)| !k.is_empty())
					.and_then(|(k, v)| v.parse::<f64>().ok().map(|v| (k.to_string(), v as f32)));
				a.sets.push(v.unwrap_or_else(|| fail(format!("--set wants name=value, not {kv}"))));
			}
			"--transpose" => a.transpose = num(next()) as f32,
			"--notes" => a.notes = parse_notes(&next()),
			"--params" => a.params = true,
			"--fx" => a.fx = true,
			"--ftz" => a.ftz = true,
			"--out" => a.out = Some(next().into()),
			"--wav" => a.wav = Some(next().into()),
			"--ctl-out" => a.ctl_out = Some(next().into()),
			"--manifest" => a.manifest = Some(next().into()),
			"--check" => a.check = true,
			"--max-peak" => a.max_peak = num(next()),
			"--silent-after" => a.silent_after = Some(num(next())),
			"--expect" => a.expect = Some(next()),
			"--golden-name" => a.golden_name = Some(next()),
			"--levels" => a.levels = Some(next().into()),
			"--list" => {
				list();
				std::process::exit(0);
			}
			_ => fail(format!("unknown argument {s} (see the usage at the top of rust/awva-sdk/src/bin/awva_render.rs)")),
		}
	}
	a
}

fn main() -> ExitCode {
	let a = parse_args();

	// the engine and the preset: by name, or not at all
	let name = a.engine.as_deref().unwrap_or_else(|| fail("no --engine (--list shows them)"));
	let eng = engine(name).unwrap_or_else(|e| fail(e));
	let c = eng.c;
	let preset = a
		.preset
		.as_deref()
		.map(|p| find_preset(c, p).unwrap_or_else(|| fail(format!("the engine {name} has no preset \"{p}\" (--list shows them)"))));
	let max_voices = c.desc().max_voices;
	if a.nv < 1 || a.nv > max_voices {
		fail(format!("--nv {}: the engine runs 1 to {max_voices} voices", a.nv));
	}
	if a.tail < 0.0 || a.settle < 0.0 {
		fail("--tail and --settle are seconds, 0 or more");
	}

	// the input: exactly one
	let inputs = a.ctl.is_some() as u8 + a.ump.is_some() as u8 + a.midi.is_some() as u8;
	if inputs != 1 {
		fail(if inputs == 0 { "no input: --ctl, --ump or --midi" } else { "one input only: --ctl, --ump or --midi" });
	}
	let midi = a.ctl.is_none();
	if !midi && (a.mono || a.control_hz != 0) {
		fail("--mono and --control-hz are MIDI's (--ump, --midi): a controls file plays the voices as they are");
	}
	if midi && (a.transpose != 0.0 || !a.notes.is_empty() || a.ctl_out.is_some()) {
		fail(
			"--transpose, --notes and --ctl-out act on a controls file's controls (--ctl): with MIDI the component's own MIDI side makes them",
		);
	}
	if a.control_hz < 0 {
		fail("--control-hz: 0 (every block) or a rate in Hz");
	}
	if a.rate <= 0 {
		fail(format!("--rate {}: a sample rate", a.rate));
	}
	let fx = a.fx || a.listen; // (a render for ears goes through the effects)
	let sr = a.rate;
	let src = match (&a.ctl, &a.ump, &a.midi) {
		(Some(p), _, _) => Source::controls(p, sr),
		(_, Some(p), _) => Source::ump(p, sr, a.mono),
		(_, _, Some(p)) => Source::midi(p, sr, a.mono),
		_ => unreachable!("one input"),
	}
	.unwrap_or_else(|e| fail(e));
	// the MIDI, after the silence of --settle (controls are given block by block)
	let nsettle = (a.settle * sr as f64 / NSC_BLOCK as f64) as usize;
	let events: Vec<TimedUmp> = match &src.input {
		Input::Events(ev) => ev.iter().map(|e| TimedUmp { frame: e.frame + (nsettle * NSC_BLOCK) as u64, w: e.w }).collect(),
		Input::Controls(_) => Vec::new(),
	};
	let how = Render {
		mono: a.mono,
		voices: a.nv,
		control_hz: a.control_hz,
		rate: sr,
		keep_denormals: !a.ftz,
		tap: if fx { Tap::Effects } else { Tap::Engine },
		..Render::default()
	};
	let mut o = Offline::new(c, &how, &events)
		.unwrap_or_else(|e| fail(format!("the engine {} doesn't play at {sr} Hz with {} voices so: {e}", c.id(), a.nv)));
	let inst = o.instance_mut();
	if let Some(p) = preset {
		inst.set_preset(p);
	}
	let mut sets_desc = Vec::new();
	let mut set_values = Vec::new();
	for (n, v) in &a.sets {
		let i = c.param_named(n).unwrap_or_else(|| fail(format!("the engine {name} has no parameter \"{n}\" (--params shows them)")));
		inst.set_param(i, *v);
		sets_desc.push(format!("{n}={}", inst.param(i)));
		set_values.push((n.clone(), inst.param(i)));
	}
	if a.params {
		for (i, p) in c.params().iter().enumerate() {
			println!("{} {} {} {} {}", text(p.name), text(p.group), p.min, p.max, inst.param(i));
		}
		return ExitCode::SUCCESS;
	}

	let own_length = a.seconds.is_none();
	let seconds = a.seconds.unwrap_or(src.seconds + a.tail);

	let preset_now = inst.preset();
	let pname = usize::try_from(preset_now).ok().and_then(|p| c.presets().get(p)).map(|p| text(p.name));
	let head = format!(
		"engine {} ({}), preset {}{}{}, {} voices, {} Hz{}{}",
		c.id(),
		eng.source,
		if a.preset.is_some() { "" } else { "(its default) " },
		preset_now,
		pname.map_or(String::new(), |n| format!(" \"{n}\"")),
		a.nv,
		sr,
		if fx { ", master effects" } else { "" },
		if a.ftz { ", subnormals flushed" } else { "" }
	);
	let mut input = src.describe.clone();
	if midi {
		input += &if a.control_hz != 0 { format!(", control {} Hz", a.control_hz) } else { ", control every block".into() };
	}
	let mut shaping = String::new();
	if !sets_desc.is_empty() {
		shaping += &format!(", set {}", sets_desc.join(" "));
	}
	if a.transpose != 0.0 {
		shaping += &format!(", transposed {}", json::number(a.transpose as f64));
	}
	if !a.notes.is_empty() {
		shaping += &format!(", a list of {} notes", a.notes.len());
	}
	if a.settle > 0.0 {
		shaping += &format!(", settled {} s", json::number(a.settle));
	}
	eprintln!("awva_render: {head}{shaping}\nawva_render: input {input}");

	// a controls file's own length in whole blocks (no rounding of seconds)
	let nblocks = match &src.input {
		Input::Controls(cf) if own_length && a.tail == 0.0 => cf.blocks.len(),
		_ => (seconds * sr as f64 / NSC_BLOCK as f64) as usize,
	};
	// the engine's own channels (a mono engine's first), both through the effects
	let channels = if fx { 2 } else { c.desc().channels as usize };
	let (mut l, mut r) = (Vec::with_capacity(nblocks * NSC_BLOCK), Vec::with_capacity(nblocks * NSC_BLOCK));
	let mut ctl_rec: Vec<[f32; CTL_WIDTH]> = Vec::new();
	let compute = Instant::now();
	match &src.input {
		Input::Events(_) => {
			for _ in 0..nsettle + nblocks {
				o.block(&mut l, &mut r);
			}
		}
		Input::Controls(cf) => {
			let nv = a.nv as usize;
			let (mut vc, mut g) = at_rest(nv);
			for _ in 0..nsettle {
				o.block_controls(&vc, &g, &mut l, &mut r);
			}
			// the engine gets a moved copy (the file writes only what changes): transposed, the list's notes
			let moved = a.transpose != 0.0 || !a.notes.is_empty();
			let (mut held, mut list_note, mut next_note) = (vec![0.0f32; nv], vec![69.0f32; nv], 0usize);
			let mut to = vc.clone();
			for b in 0..nblocks {
				cf.block(b, &mut vc, &mut g);
				to.copy_from_slice(&vc);
				if moved {
					for v in 0..nv {
						if !a.notes.is_empty() && vc[v].pressure > 0.0 && held[v] <= 0.0 {
							list_note[v] = a.notes[next_note % a.notes.len()];
							next_note += 1;
						}
						held[v] = vc[v].pressure;
						to[v].pitch = (if a.notes.is_empty() { vc[v].pitch } else { list_note[v] }) + a.transpose;
					}
				}
				if a.ctl_out.is_some() {
					ctl_rec.push(Controls::record(&to, &g));
				}
				o.block_controls(&to, &g, &mut l, &mut r);
			}
		}
	}
	let compute_s = compute.elapsed().as_secs_f64();
	// (the silence of --settle: nothing of it written)
	let (l, r) = (l.split_off(nsettle * NSC_BLOCK), r.split_off(nsettle * NSC_BLOCK));
	let mut out = if channels == 2 { l.iter().zip(&r).flat_map(|(&x, &y)| [x, y]).collect() } else { l };

	// the listening render: normalised to its loudness, its true peak checked, refused if it would clip
	let (mut lufs_raw, mut lufs_out, mut tp_out, mut gain_db) = (f64::NAN, f64::NAN, f64::NAN, 0.0);
	if a.listen {
		if out.iter().any(|x| !x.is_finite()) {
			eprintln!("!! --listen: the render has non-finite samples: refused");
			return ExitCode::from(1);
		}
		lufs_raw = loudness(&out, channels, sr);
		if !lufs_raw.is_finite() {
			eprintln!("!! --listen: the render is silent: refused");
			return ExitCode::from(1);
		}
		gain_db = a.lufs - lufs_raw;
		let gain = 10f64.powf(gain_db / 20.0) as f32;
		for x in &mut out {
			*x *= gain;
		}
		lufs_out = loudness(&out, channels, sr);
		tp_out = true_peak_db(&out, channels);
		eprintln!(
			"awva_render: listening render {lufs_out:.2} LUFS (gain {gain_db:+.2} dB), true peak {tp_out:.2} dBTP (ceiling {:.1})",
			a.true_peak
		);
		if tp_out > a.true_peak {
			eprintln!(
				"!! --listen: at {:.1} LUFS the true peak would be {tp_out:.2} dBTP, over the ceiling {:.1}: refused (ask for less loudness)",
				a.lufs, a.true_peak
			);
			return ExitCode::from(1);
		}
	}

	let tail_from = a.silent_after.map_or(out.len(), |t| (t * sr as f64) as usize * channels);
	let (mut bad, mut loud_tail, mut peak) = (0usize, 0usize, 0.0f32);
	for (i, &x) in out.iter().enumerate() {
		if !x.is_finite() {
			bad += 1;
		} else {
			peak = peak.max(x.abs());
			if i >= tail_from && x.abs() > 2.5e-5 {
				loud_tail += 1;
			}
		}
	}
	if bad > 0 {
		eprintln!("!! {bad} NON-FINITE OUTPUT SAMPLES");
	}
	let wrote = |p: &Path, r: std::io::Result<()>| {
		r.unwrap_or_else(|_| fail(format!("cannot write {}", p.display())));
		eprintln!("awva_render: wrote {}", identity(p));
	};
	if let Some(p) = &a.out {
		wrote(p, write_f32(p, &out));
	}
	if let Some(p) = &a.wav {
		let res = if a.listen {
			write_wav24(p, &out, channels as u16, sr as u32)
		} else {
			write_wav16(p, &out, channels as u16, sr as u32, "awva_render", &format!("{head}{shaping}; input {input}"))
		};
		wrote(p, res);
	}
	if let Some(p) = &a.ctl_out {
		wrote(p, Controls::write(p, &ctl_rec));
	}
	if let Some(p) = &a.compare {
		let reference = read_f32(p).unwrap_or_else(|_| fail(format!("cannot read {}", p.display())));
		let (mut differ, mut first, mut maxd, mut refpeak) = (0usize, 0usize, 0.0f64, 0.0f64);
		for (i, (&x, &y)) in out.iter().zip(&reference).enumerate() {
			refpeak = refpeak.max((y as f64).abs());
			if x.to_bits() == y.to_bits() {
				continue; // (bit for bit)
			}
			if differ == 0 {
				first = i;
			}
			differ += 1;
			maxd = maxd.max((x as f64 - y as f64).abs());
		}
		print!(
			"compare {}: {differ} of {} samples differ{}",
			p.display(),
			out.len(),
			if reference.len() != out.len() { " (the lengths differ)" } else { "" }
		);
		if differ > 0 {
			print!(
				", the first at {:.4} s, max |d| {} ({:.1} dB re 1.0; the reference's peak {})",
				(first / channels) as f64 / sr as f64,
				g(maxd, 3),
				20.0 * maxd.log10(),
				g(refpeak, 3)
			);
		}
		println!();
	}
	let h = format!("{:016x}", hash_samples(&out));
	eprintln!("awva_render: {:.1} s audio, host compute {compute_s:.3} s, peak {peak:.3}", (nblocks * NSC_BLOCK) as f64 / sr as f64);
	println!("hash {h}");

	if let Some(p) = &a.manifest {
		let file = |p: &Option<PathBuf>| p.as_ref().map_or("null".into(), |p| json::string(&identity(p)));
		let mut f: Vec<(&str, String)> = vec![
			("tool", json::string("awva_render")),
			("engine", json::string(c.id())),
			("engine_source", json::string(&eng.source)),
			("preset", preset_now.to_string()),
			("preset_name", pname.map_or("null".into(), json::string)),
			(
				"set",
				format!(
					"{{{}}}",
					set_values
						.iter()
						.map(|(n, v)| format!("{}: {}", json::string(n), json::number(*v as f64)))
						.collect::<Vec<_>>()
						.join(", ")
				),
			),
			("input", json::string(&input)),
		];
		if a.listen {
			f.extend([
				("listen", "true".into()),
				("lufs", json::number(lufs_out)),
				("lufs_target", json::number(a.lufs)),
				("lufs_before", json::number(lufs_raw)),
				("gain_db", json::number(gain_db)),
				("true_peak_dbtp", json::number(tp_out)),
				("true_peak_ceiling", json::number(a.true_peak)),
			]);
		}
		f.extend([
			("input_kind", json::string(src.kind)),
			("mono", a.mono.to_string()),
			("sample_rate", sr.to_string()),
			("control_hz", a.control_hz.to_string()),
			("block", NSC_BLOCK.to_string()),
			("voices", a.nv.to_string()),
			("blocks", nblocks.to_string()),
			("seconds", json::number((nblocks * NSC_BLOCK) as f64 / sr as f64)),
			("settle", json::number(a.settle)),
			("tail", json::number(a.tail)),
			("transpose", json::number(a.transpose as f64)),
			("notes", format!("[{}]", a.notes.iter().map(|&n| json::number(n as f64)).collect::<Vec<_>>().join(", "))),
			("fx", fx.to_string()),
			("ftz", a.ftz.to_string()),
			("channels", channels.to_string()),
			("out", file(&a.out)),
			("wav", file(&a.wav)),
			("ctl_out", file(&a.ctl_out)),
			("peak", json::number(peak as f64)),
			("nonfinite", bad.to_string()),
			("deterministic", "true".into()),
			("hash", json::string(&h)),
		]);
		let body: Vec<String> = f.iter().map(|(k, v)| format!("  {}: {v}", json::string(k))).collect();
		std::fs::write(p, format!("{{\n{}\n}}\n", body.join(",\n"))).unwrap_or_else(|_| fail(format!("cannot write {}", p.display())));
	}

	let mut failed = false;
	if a.check {
		failed |= bad > 0;
		if peak as f64 > a.max_peak {
			eprintln!("!! peak {peak:.3} over {:.3}", a.max_peak);
			failed = true;
		}
		if let Some(t) = a.silent_after {
			let active = o.instance().active_voices();
			if loud_tail > 0 {
				eprintln!("!! {loud_tail} samples above 2.5e-5 after {t:.2} s");
				failed = true;
			}
			if active > 0 {
				eprintln!("!! {active} voices still active at the end");
				failed = true;
			}
		}
	}
	let mut expect = a.expect.clone();
	let golden_out = std::env::var_os("AWVA_GOLDEN_OUT").filter(|d| !d.is_empty());
	if let (Some(n), Some(dir)) = (&a.golden_name, &golden_out) {
		let p = Path::new(dir).join(format!("{n}.hash"));
		std::fs::write(&p, format!("{n} {h}\n")).unwrap_or_else(|_| fail(format!("cannot write {}", p.display())));
		expect = None;
	}
	if let Some(e) = expect.filter(|e| *e != h) {
		eprintln!("!! render hash {h}, expected {e} (golden render changed)");
		failed = true;
	}
	if let Some(file) = &a.levels {
		let n = a.golden_name.as_deref().unwrap_or_else(|| fail("--levels needs --golden-name: the render's name in the file"));
		let text = std::fs::read_to_string(file).unwrap_or_else(|_| fail(format!("--levels: cannot read {}", file.display())));
		let baselines = levels::parse(&text).unwrap_or_else(|e| {
			eprintln!("!! --levels {}: {e}", file.display());
			std::process::exit(1)
		});
		let (then, now) = (baselines.get(n).copied(), Levels::measure(&out, channels));
		let was = then.map_or("none".into(), |b| b.to_string());
		eprintln!("awva_render: levels {now} (true peak dBTP, RMS dBFS), baseline {was}");
		match &golden_out {
			Some(dir) if levels::moved(then, now) => {
				let p = Path::new(dir).join(format!("{n}.levels"));
				std::fs::write(&p, format!("# {n} was {was}, now {now}\n{n} {now}\n"))
					.unwrap_or_else(|_| fail(format!("cannot write {}", p.display())));
			}
			Some(_) => {}
			None => {
				if let Err(e) = levels::check(then, now) {
					eprintln!("!! levels of {n}: {e}");
					failed = true;
				}
			}
		}
	}
	if failed { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
