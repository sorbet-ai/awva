// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The few things the core needs from the OS besides audio and MIDI: a monotonic clock, paths,
// files, and lock-free rings between threads.
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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

fn env_dir(k: &str) -> Option<PathBuf> {
	std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}
fn home() -> PathBuf {
	env_dir("HOME").unwrap_or_else(|| PathBuf::from("."))
}

/// %APPDATA%\awva, ~/Library/Application Support/awva, $XDG_DATA_HOME/awva
pub fn app_data_dir() -> PathBuf {
	if cfg!(windows) {
		env_dir("APPDATA").unwrap_or_else(|| home().join("AppData/Roaming")).join("awva")
	} else if cfg!(target_os = "macos") {
		home().join("Library/Application Support").join("awva")
	} else {
		env_dir("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share")).join("awva")
	}
}

/// %LOCALAPPDATA%\awva\cache, ~/Library/Caches/awva, $XDG_CACHE_HOME/awva
pub fn cache_dir() -> PathBuf {
	if cfg!(windows) {
		env_dir("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData/Local")).join("awva").join("cache")
	} else if cfg!(target_os = "macos") {
		home().join("Library/Caches").join("awva")
	} else {
		env_dir("XDG_CACHE_HOME").unwrap_or_else(|| home().join(".cache")).join("awva")
	}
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

/// written whole: into <path>.tmp, then renamed over path (its folder made)
pub fn write_file(path: &Path, bytes: &[u8]) -> bool {
	if let Some(d) = path.parent() {
		let _ = std::fs::create_dir_all(d);
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(".tmp");
	let tmp = PathBuf::from(tmp);
	if std::fs::write(&tmp, bytes).is_err() {
		return false;
	}
	std::fs::rename(&tmp, path).is_ok()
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

/// A single-producer single-consumer ring of T (N a power of 2): one thread pushes, one pops.
pub struct Ring<T> {
	buf: Box<[UnsafeCell<MaybeUninit<T>>]>,
	w: AtomicUsize,
	r: AtomicUsize,
}

// SAFETY: one producer and one consumer; a slot is written before the release of w and read after
// its acquire, and freed by the consumer's release of r before the producer reuses it
unsafe impl<T: Send> Sync for Ring<T> {}
unsafe impl<T: Send> Send for Ring<T> {}

impl<T> Ring<T> {
	pub fn new(n: usize) -> Self {
		assert!(n.is_power_of_two());
		Self { buf: (0..n).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect(), w: AtomicUsize::new(0), r: AtomicUsize::new(0) }
	}
	/// the producer's: Err(v) when full
	pub fn push(&self, v: T) -> Result<(), T> {
		let n = self.buf.len();
		let w = self.w.load(Ordering::Relaxed);
		if w.wrapping_sub(self.r.load(Ordering::Acquire)) == n {
			return Err(v);
		}
		// SAFETY: the slot is free (the consumer released it), only the producer writes it
		unsafe { (*self.buf[w & (n - 1)].get()).write(v) };
		self.w.store(w.wrapping_add(1), Ordering::Release);
		Ok(())
	}
	/// the consumer's
	pub fn pop(&self) -> Option<T> {
		let n = self.buf.len();
		let r = self.r.load(Ordering::Relaxed);
		if r == self.w.load(Ordering::Acquire) {
			return None;
		}
		// SAFETY: the slot was written (the producer released it), only the consumer reads it, once
		let v = unsafe { (*self.buf[r & (n - 1)].get()).assume_init_read() };
		self.r.store(r.wrapping_add(1), Ordering::Release);
		Some(v)
	}
}

impl<T> Drop for Ring<T> {
	fn drop(&mut self) {
		while self.pop().is_some() {}
	}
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

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_ring_keeps_order_and_bounds() {
		let r = Ring::new(4);
		for i in 0..4 {
			assert!(r.push(i).is_ok());
		}
		assert_eq!(r.push(9), Err(9));
		assert_eq!(r.pop(), Some(0));
		assert!(r.push(4).is_ok());
		assert_eq!((1..=4).map(|_| r.pop().expect("one")).collect::<Vec<_>>(), [1, 2, 3, 4]);
		assert_eq!(r.pop(), None);
	}
}
