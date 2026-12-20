// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The few things the core needs from the OS besides audio and MIDI: a monotonic clock, the
// executable's folder. (awva's folders of the user's and the files kept in them are awva-host's:
// paths, files.)
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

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

/// an f32 in an atomic, for the figures the audio thread gives the UI
pub struct AtomicF32(std::sync::atomic::AtomicU32);

impl AtomicF32 {
	pub const fn new(v: f32) -> Self {
		Self(std::sync::atomic::AtomicU32::new(v.to_bits()))
	}
	pub fn load(&self) -> f32 {
		f32::from_bits(self.0.load(Ordering::Relaxed))
	}
	pub fn store(&self, v: f32) {
		self.0.store(v.to_bits(), Ordering::Relaxed)
	}
	pub fn swap(&self, v: f32) -> f32 {
		f32::from_bits(self.0.swap(v.to_bits(), Ordering::Relaxed))
	}
	/// the larger of it and v
	pub fn max(&self, v: f32) {
		let _ = self.0.try_update(Ordering::Relaxed, Ordering::Relaxed, |c| (v > f32::from_bits(c)).then_some(v.to_bits()));
	}
	/// the smaller of it and v
	pub fn min(&self, v: f32) {
		let _ = self.0.try_update(Ordering::Relaxed, Ordering::Relaxed, |c| (v < f32::from_bits(c)).then_some(v.to_bits()));
	}
}
