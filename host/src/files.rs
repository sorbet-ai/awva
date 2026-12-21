// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A host's files: read whole up to a limit, written whole and durably (the app's settings, a
//! package's image copied out); and the names in the folders the catalog scans.
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// a file's bytes; Err when it can't be read, or is larger than limit (FileTooLarge)
pub fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
	let too_large = || io::Error::new(io::ErrorKind::FileTooLarge, format!("over {limit} bytes"));
	if std::fs::metadata(path)?.len() > limit as u64 {
		return Err(too_large());
	}
	let b = std::fs::read(path)?;
	if b.len() > limit { Err(too_large()) } else { Ok(b) }
}

/// written whole and durably: into a temporary file of its own beside it (<path>.<process>-<n>.tmp:
/// two writers never share one), synced to the disk (macOS: F_FULLFSYNC, std's sync_all), then
/// renamed over path (its folder made), and on unix the folder synced too, which holds the rename
/// (Windows has no folder to sync: NTFS journals the rename); Err: not written, path as it was, or
/// (unix) written but the folder not synced
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
	static N: AtomicU32 = AtomicU32::new(0);
	if let Some(d) = path.parent() {
		std::fs::create_dir_all(d)?;
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
	let tmp = PathBuf::from(tmp);
	let written = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()));
	let r = written.and_then(|()| std::fs::rename(&tmp, path));
	if r.is_err() {
		let _ = std::fs::remove_file(&tmp);
	}
	r?;
	#[cfg(unix)]
	std::fs::File::open(path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")))?.sync_all()?;
	Ok(())
}

/// the names in a folder of everything but its folders, sorted (none: it can't be read)
pub(crate) fn names(dir: &Path) -> Vec<String> {
	let mut v: Vec<String> = match std::fs::read_dir(dir) {
		Ok(rd) => rd
			.filter_map(Result::ok)
			.filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
			.map(|e| e.file_name().to_string_lossy().into_owned())
			.collect(),
		Err(_) => Vec::new(),
	};
	v.sort();
	v
}
