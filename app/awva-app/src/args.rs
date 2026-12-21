// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The app's command line, and the core's options from it. Options:
//   --no-audio           no audio device: the core's null sink (smoke runs, tests)
//   --no-midi            no MIDI ports opened
//   --hidden             no window, the core alone (smoke runs on someone's machine)
//   --engines-dir DIR    the packages folder (default: %APPDATA%\awva\engines,
//                        ~/Library/Application Support/awva/engines)
//   --images-dir DIR     where the packages' images are copied out (default: awva's cache; smoke
//                        runs give their own)
//   --probe-wav FILE     every output sample, after the safety chain, also into FILE (float WAV)
//   --exit-after S       quit after S seconds, with a status line (smoke runs)
// A run with --no-audio or --hidden keeps nothing of the user's (no data folder: their settings and
// audio log untouched); a run with neither keeps them in the user's data folder.
use std::path::PathBuf;

use awva_core::awva_host::paths;

use crate::core::Options;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
	pub no_audio: bool,
	pub no_midi: bool,
	pub hidden: bool,
	pub engines_dir: Option<String>,
	pub images_dir: Option<String>,
	pub probe_wav: Option<String>,
	pub exit_after: Option<f64>,
}

impl Args {
	/// from the arguments after the program's name
	pub fn parse(a: &[String]) -> Args {
		let value = |name: &str| a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned();
		Args {
			no_audio: a.iter().any(|x| x == "--no-audio"),
			no_midi: a.iter().any(|x| x == "--no-midi"),
			hidden: a.iter().any(|x| x == "--hidden"),
			engines_dir: value("--engines-dir"),
			images_dir: value("--images-dir"),
			probe_wav: value("--probe-wav"),
			exit_after: value("--exit-after").and_then(|s| s.parse().ok()),
		}
	}

	/// the core's options for this run
	pub fn options(&self) -> Options {
		Options {
			no_audio: self.no_audio,
			no_midi: self.no_midi,
			data_dir: (!self.no_audio && !self.hidden).then(paths::data_dir),
			engines_dir: self.engines_dir.as_ref().map(PathBuf::from),
			images_dir: self.images_dir.as_ref().map(PathBuf::from),
			probe_wav: self.probe_wav.as_ref().map(PathBuf::from),
			..Default::default()
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn options(a: &[&str]) -> Options {
		Args::parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).options()
	}

	#[test]
	fn only_the_apps_own_runs_keep_the_users_files() {
		assert_eq!(options(&[]).data_dir, Some(paths::data_dir()), "the app's own run: the user's data folder");
		for a in [&["--no-audio"][..], &["--hidden"], &["--no-audio", "--no-midi", "--hidden", "--exit-after", "3", "--engines-dir", "x"]] {
			let o = options(a);
			assert!(o.data_dir.is_none(), "{a:?}: no data folder, nothing of the user's written");
		}
		let o = options(&["--engines-dir", "pk", "--images-dir", "im", "--probe-wav", "p.wav", "--no-midi"]);
		assert!(o.engines_dir == Some(PathBuf::from("pk")) && o.images_dir == Some(PathBuf::from("im")));
		assert!(o.probe_wav == Some(PathBuf::from("p.wav")) && o.no_midi && !o.no_audio);
	}
}
