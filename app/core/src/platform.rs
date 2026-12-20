// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The few things the core needs from the OS besides audio and MIDI: a monotonic clock, paths, files.
// (awva's folders of the user's are awva-host's: paths::data_dir, cache_dir.)
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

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

/// a file's bytes, None when it can't be read or is larger than limit
pub fn read_file(path: &Path, limit: usize) -> Option<Vec<u8>> {
	let m = std::fs::metadata(path).ok()?;
	if m.len() as usize > limit {
		return None;
	}
	let b = std::fs::read(path).ok()?;
	(b.len() <= limit).then_some(b)
}

/// written whole and durably: into a temporary file of its own beside it (<path>.<process>-<n>.tmp:
/// two writers never share one), synced to the disk, then renamed over path (its folder made); false:
/// not written, path as it was
pub fn write_file(path: &Path, bytes: &[u8]) -> bool {
	static N: AtomicU32 = AtomicU32::new(0);
	if let Some(d) = path.parent() {
		let _ = std::fs::create_dir_all(d);
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
	let tmp = PathBuf::from(tmp);
	let synced = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
	if synced.and_then(|()| std::fs::rename(&tmp, path)).is_err() {
		let _ = std::fs::remove_file(&tmp);
		return false;
	}
	true
}

pub fn make_dirs(path: &Path) -> bool {
	let _ = std::fs::create_dir_all(path);
	path.is_dir()
}

/// the names in a folder (files, or folders), sorted
pub fn list_dir(path: &Path, dirs: bool) -> Vec<String> {
	let mut v: Vec<String> = match std::fs::read_dir(path) {
		Ok(rd) => rd
			.filter_map(Result::ok)
			.filter(|e| e.file_type().map(|t| t.is_dir() == dirs).unwrap_or(false))
			.map(|e| e.file_name().to_string_lossy().into_owned())
			.collect(),
		Err(_) => Vec::new(),
	};
	v.sort();
	v
}

/// ".dll", ".dylib", ".so"
pub const LIBRARY_SUFFIX: &str = std::env::consts::DLL_SUFFIX;

/// every file under dir: its name, size and time (a new value: something came, went or changed)
pub fn file_stamp(dir: &Path) -> String {
	fn walk(d: &Path, s: &mut String) {
		let Ok(rd) = std::fs::read_dir(d) else { return };
		let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
		entries.sort_by_key(|e| e.file_name());
		for e in entries {
			let Ok(t) = e.file_type() else { continue };
			if t.is_dir() {
				walk(&e.path(), s);
			} else if t.is_file() {
				let m = e.metadata().ok();
				let size = m.as_ref().map_or(0, |m| m.len());
				let time = m
					.and_then(|m| m.modified().ok())
					.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
					.map_or(0, |d| d.as_nanos());
				s.push_str(&format!("{}:{size}:{time};", e.file_name().to_string_lossy()));
			}
		}
	}
	let mut s = String::new();
	walk(dir, &mut s);
	s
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
