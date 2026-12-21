// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The few things the core needs from the OS besides audio and MIDI: a monotonic clock, the
// executable's folder. (awva's folders of the user's and the files kept in them are awva-host's:
// paths, files.)
use std::path::{Path, PathBuf};

/// a monotonic clock, the one MIDI and audio timestamps are on (ioquay's: QueryPerformanceCounter,
/// mach_absolute_time's, CLOCK_MONOTONIC)
pub fn now_ns() -> u64 {
	// SAFETY: a plain read of the clock
	unsafe { ioquay_sys::ioq_clock_ns() as u64 }
}

/// the folder of the executable the core runs in (the app's, the CLI's)
pub fn exe_dir() -> PathBuf {
	std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| PathBuf::from("."))
}

/// the built-in engines beside the executable: its engines/ folder, or (a macOS bundle's)
/// ../Resources/engines when that one has no file
pub fn builtin_dir() -> PathBuf {
	let d = exe_dir().join("engines");
	let has_files = std::fs::read_dir(&d).is_ok_and(|rd| rd.filter_map(Result::ok).any(|e| e.file_type().is_ok_and(|t| !t.is_dir())));
	if has_files { d } else { exe_dir().join("..").join("Resources/engines") }
}

pub fn make_dirs(path: &Path) -> bool {
	let _ = std::fs::create_dir_all(path);
	path.is_dir()
}
