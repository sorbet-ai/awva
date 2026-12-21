// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Files as the programs name and write them: a file's identity for a log (its absolute path, size
//! and FNV-1a 64), a render's hash, raw float32 (a WAV is awva-host's: wav.rs).
use std::path::Path;

/// the offset basis of awva's checksums: FNV-1a 64's (14695981039346656037) a digit short, as every
/// golden hash (renders.txt, the firmware's) has always been computed: kept, so they hold
const BASIS: u64 = 1_469_598_103_934_665_603;

/// awva's checksum of bytes: FNV-1a 64 (its prime) from BASIS
pub fn fnv1a64(bytes: impl IntoIterator<Item = u8>) -> u64 {
	bytes.into_iter().fold(BASIS, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

/// a render's hash: fnv1a64 of its samples' bits (little-endian), the goldens' (renders.txt)
pub fn hash_samples(x: &[f32]) -> u64 {
	fnv1a64(x.iter().flat_map(|v| v.to_bits().to_le_bytes()))
}

/// "<absolute path> (<n> bytes, fnv <hex>)", or "<path> (unreadable)"
pub fn identity(path: &Path) -> String {
	let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
	let abs = std::fs::canonicalize(&abs).map(strip_verbatim).unwrap_or(abs);
	match std::fs::read(path) {
		Ok(b) => format!("{} ({} bytes, fnv {:016x})", abs.display(), b.len(), fnv1a64(b.iter().copied())),
		Err(_) => format!("{} (unreadable)", abs.display()),
	}
}

/// (Windows: canonicalize's \\?\ prefix off, the path as people write it)
fn strip_verbatim(p: std::path::PathBuf) -> std::path::PathBuf {
	match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
		Some(s) if !s.starts_with("UNC\\") => s.into(),
		_ => p,
	}
}

/// samples as raw float32, little-endian
pub fn write_f32(path: &Path, x: &[f32]) -> std::io::Result<()> {
	std::fs::write(path, x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())
}

/// raw float32 samples (a trailing partial sample dropped)
pub fn read_f32(path: &Path) -> std::io::Result<Vec<f32>> {
	let b = std::fs::read(path)?;
	Ok(b.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c)).collect())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fnv_and_a_render_hash() {
		assert_eq!(fnv1a64([]), BASIS);
		assert_eq!(fnv1a64(*b"a"), (BASIS ^ 0x61).wrapping_mul(0x0000_0100_0000_01b3));
		// (a float's bits, low byte first)
		assert_eq!(hash_samples(&[1.0]), fnv1a64(1.0f32.to_bits().to_le_bytes()));
	}
}
