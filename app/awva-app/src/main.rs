// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// awva, the standalone instrument. Options:
//   --no-audio           no audio device: the core's null sink (smoke runs, tests)
//   --no-midi            no MIDI ports opened
//   --hidden             no window, the core alone (smoke runs on someone's machine)
//   --engines-dir DIR    the packages folder (default: %APPDATA%\awva\engines,
//                        ~/Library/Application Support/awva/engines)
//   --probe-wav FILE     every output sample, after the safety chain, also into FILE (float WAV)
//   --core FILE          the core library (default: beside the app)
//   --exit-after S       quit after S seconds, with a status line (smoke runs)
// AWVA_TIMING=1: the time to the first frame on stderr.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use awva_app::controller::Controller;
use awva_app::core::FfiCore;
use awva_app::screen::{self, Chrome, Screen};
use gpui::{App, AppContext, Entity, QuitMode, WindowingRequest};

struct Args {
	no_audio: bool,
	no_midi: bool,
	hidden: bool,
	engines_dir: Option<String>,
	probe_wav: Option<String>,
	core: Option<PathBuf>,
	exit_after: Option<f64>,
}

fn args() -> Args {
	let a: Vec<String> = std::env::args().skip(1).collect();
	let value = |name: &str| a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned();
	Args {
		no_audio: a.iter().any(|x| x == "--no-audio"),
		no_midi: a.iter().any(|x| x == "--no-midi"),
		hidden: a.iter().any(|x| x == "--hidden"),
		engines_dir: value("--engines-dir"),
		probe_wav: value("--probe-wav"),
		core: value("--core").map(PathBuf::from),
		exit_after: value("--exit-after").and_then(|s| s.parse().ok()),
	}
}

/// the console of the shell that started the app (Windows: a GUI app has none of its own), so its
/// lines reach a terminal as they reach a pipe
fn attach_console() {
	#[cfg(windows)]
	{
		#[link(name = "kernel32")]
		unsafe extern "system" {
			fn AttachConsole(pid: u32) -> i32;
			fn GetStdHandle(n: u32) -> isize;
		}
		const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
		// SAFETY: plain Win32 calls; a handle already there (a pipe) is kept
		unsafe {
			let h = GetStdHandle(STD_OUTPUT_HANDLE);
			if h == 0 || h == -1 {
				AttachConsole(u32::MAX);
			}
		}
	}
}

fn main() {
	let t0 = Instant::now();
	attach_console();
	let a = args();
	let mut options = serde_json::Map::new();
	if a.no_audio {
		options.insert("no_audio".into(), true.into());
	}
	if a.no_midi {
		options.insert("midi".into(), false.into());
	}
	if let Some(d) = &a.engines_dir {
		options.insert("engines_dir".into(), d.clone().into());
	}
	if let Some(p) = &a.probe_wav {
		options.insert("probe_wav".into(), p.clone().into());
	}
	let path = a.core.clone().unwrap_or_else(FfiCore::default_path);
	let core = match FfiCore::start(&path, &serde_json::Value::Object(options)) {
		Ok(c) => c,
		Err(e) => {
			eprintln!("awva: {e}");
			std::process::exit(1);
		}
	};
	let timing = std::env::var_os("AWVA_TIMING").is_some();
	let hidden = a.hidden;
	let exit_after = a.exit_after;

	let mut app = gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed);
	if hidden {
		// no window: the core and its controller alone (no display needed; macOS: no Dock icon)
		app = app.with_windowing(WindowingRequest::Headless);
	}
	app.run(move |cx: &mut App| {
		if hidden {
			let mut k = Controller::new(Box::new(core));
			cx.spawn(async move |cx| {
				let started = Instant::now();
				loop {
					cx.background_executor().timer(Duration::from_millis(100)).await;
					k.tick();
					if exit_after.is_some_and(|s| started.elapsed().as_secs_f64() >= s) {
						report_and_stop(&mut k);
						std::process::exit(0);
					}
				}
			})
			.detach();
			return;
		}
		awva_app::load_fonts(cx);
		screen::bind_keys(cx);
		let mut core = Some(core);
		let opened = cx.open_window(awva_app::window_options(cx), move |window, cx| {
			let k = Controller::new(Box::new(core.take().expect("one window")));
			let view = cx.new(|cx| Screen::new(k, Chrome::native(), true, window, cx));
			if timing {
				window.on_next_frame(move |_, _| eprintln!("awva: first frame at {} ms", t0.elapsed().as_millis()));
			}
			// the window closed or the app quits: the core stops first (its threads, the probe file)
			let v = view.clone();
			window.on_window_should_close(cx, move |_, cx| {
				stop(&v, cx);
				true
			});
			view
		});
		cx.spawn(async move |cx| {
			let view = match opened.await.and_then(|w| cx.update(|cx| w.entity(cx))) {
				Ok(v) => v,
				Err(e) => {
					eprintln!("awva: no window: {e:#}");
					cx.update(|cx| cx.quit());
					return;
				}
			};
			let v = view.clone();
			cx.update(|cx| {
				cx.on_app_quit(move |cx| {
					stop(&v, cx);
					async {}
				})
				.detach()
			});
			let Some(s) = exit_after else { return };
			cx.background_executor().timer(Duration::from_secs_f64(s)).await;
			cx.update(|cx| view.update(cx, |s, _| report_and_stop(&mut s.k)));
			std::process::exit(0);
		})
		.detach();
	});
}

/// --exit-after's line: what played, MIDI, faults, the packages listed; then the core stopped (its
/// threads joined and the probe file finished before the process ends)
fn report_and_stop(k: &mut Controller) {
	let st = k.core.status();
	let audio = k.core.audio();
	let yours: Vec<String> = k.engines.iter().filter(|e| !e.builtin).map(|e| e.label.clone()).collect();
	println!("awva: {}, {} MIDI messages, {} faults, your engines: [{}]", audio.state, st.midi_events, st.faults, yours.join(", "));
	k.core.stop();
}

fn stop(v: &Entity<Screen>, cx: &mut App) {
	v.update(cx, |s, _| s.k.core.stop());
}
