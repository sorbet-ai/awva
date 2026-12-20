// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Files as the programs name and write them: a file's identity for a log (its absolute path, size
//! and FNV-1a 64), a render's hash, raw float32, WAV, and numbers as text as C's printf writes them.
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

fn riff(channels: u16, rate: u32, bits: u16, info: &[u8], data: &[u8]) -> Vec<u8> {
	let mut f = Vec::with_capacity(44 + info.len() + data.len());
	let list = if info.is_empty() { 0 } else { 8 + info.len() };
	f.extend_from_slice(b"RIFF");
	f.extend_from_slice(&((4 + 8 + 16 + list + 8 + data.len()) as u32).to_le_bytes());
	f.extend_from_slice(b"WAVEfmt ");
	f.extend_from_slice(&16u32.to_le_bytes());
	f.extend_from_slice(&1u16.to_le_bytes());
	f.extend_from_slice(&channels.to_le_bytes());
	f.extend_from_slice(&rate.to_le_bytes());
	let frame = channels as u32 * bits as u32 / 8;
	f.extend_from_slice(&(rate * frame).to_le_bytes());
	f.extend_from_slice(&(frame as u16).to_le_bytes());
	f.extend_from_slice(&bits.to_le_bytes());
	if !info.is_empty() {
		f.extend_from_slice(b"LIST");
		f.extend_from_slice(&(info.len() as u32).to_le_bytes());
		f.extend_from_slice(info);
	}
	f.extend_from_slice(b"data");
	f.extend_from_slice(&(data.len() as u32).to_le_bytes());
	f.extend_from_slice(data);
	f
}

/// 16 bit WAV of interleaved channels, hard clipped at full scale (1), with a LIST/INFO chunk: the
/// program (ISFT) and a comment (ICMT)
pub fn write_wav16(path: &Path, x: &[f32], channels: u16, rate: u32, software: &str, comment: &str) -> std::io::Result<()> {
	let mut info = b"INFO".to_vec();
	for (id, s) in [(b"ISFT", software), (b"ICMT", comment)] {
		info.extend_from_slice(id);
		info.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
		info.extend_from_slice(s.as_bytes());
		info.push(0);
		if (s.len() + 1) % 2 == 1 {
			info.push(0);
		}
	}
	let data: Vec<u8> = x.iter().flat_map(|&v| ((v.clamp(-1.0, 1.0) * 32767.0).round_ties_even() as i16).to_le_bytes()).collect();
	std::fs::write(path, riff(channels, rate, 16, &info, &data))
}

/// 24 bit WAV of interleaved channels already at their level (a listening render): not scaled or
/// clipped beyond full scale
pub fn write_wav24(path: &Path, x: &[f32], channels: u16, rate: u32) -> std::io::Result<()> {
	let data: Vec<u8> = x
		.iter()
		.flat_map(|&v| {
			let q = ((v as f64).clamp(-1.0, 1.0) * 8_388_607.0).round_ties_even() as i32;
			[q as u8, (q >> 8) as u8, (q >> 16) as u8]
		})
		.collect();
	std::fs::write(path, riff(channels, rate, 24, &[], &data))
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

	#[test]
	fn a_wav_is_its_header_and_its_samples() {
		let dir = std::env::temp_dir().join(format!("awva-sdk-wav-{}", std::process::id()));
		std::fs::create_dir_all(&dir).expect("temp");
		let p = dir.join("x.wav");
		write_wav16(&p, &[0.5, -2.0, 1.0], 1, 48000, "awva_render", "odd").expect("write");
		let b = std::fs::read(&p).expect("read");
		assert_eq!(&b[0..4], b"RIFF");
		assert_eq!(u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize, b.len() - 8);
		let n = b.len();
		assert_eq!(&b[n - 6..], &[0x00, 0x40, 0x01, 0x80, 0xff, 0x7f]); // (16384, -32767 clipped, 32767)
		write_wav24(&p, &[1.0, -1.0], 2, 44100).expect("write");
		let b = std::fs::read(&p).expect("read");
		assert_eq!(b.len(), 44 + 6);
		assert_eq!(&b[44..], &[0xff, 0xff, 0x7f, 0x01, 0x00, 0x80]);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
