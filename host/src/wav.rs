// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A stereo float-32 WAV writer: the exact output samples (offline renders, the app's probe tap).
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// A WAV file being written: its header says its length once finished (or dropped)
pub struct WavWriter {
	f: Option<BufWriter<File>>,
	rate: u32,
	frames: u64,
}

fn header(rate: u32, frames: u64) -> [u8; 44] {
	let data = (frames * 8) as u32;
	let mut h = [0u8; 44];
	let mut put = |at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
	put(0, b"RIFF");
	put(4, &(36u32.wrapping_add(data)).to_le_bytes());
	put(8, b"WAVEfmt ");
	put(16, &16u32.to_le_bytes());
	put(20, &3u16.to_le_bytes()); // IEEE float
	put(22, &2u16.to_le_bytes());
	put(24, &rate.to_le_bytes());
	put(28, &(rate.wrapping_mul(8)).to_le_bytes());
	put(32, &8u16.to_le_bytes());
	put(34, &32u16.to_le_bytes());
	put(36, b"data");
	put(40, &data.to_le_bytes());
	h
}

impl WavWriter {
	/// a new file at path (one there replaced), at a rate
	pub fn create(path: &Path, rate: i32) -> io::Result<WavWriter> {
		let mut f = BufWriter::with_capacity(1 << 16, File::create(path)?);
		f.write_all(&header(rate as u32, 0))?;
		Ok(WavWriter { f: Some(f), rate: rate as u32, frames: 0 })
	}
	/// the next frames, l and r (the same length)
	pub fn write(&mut self, l: &[f32], r: &[f32]) -> io::Result<()> {
		let Some(f) = self.f.as_mut() else { return Ok(()) };
		let mut buf = Vec::with_capacity(l.len() * 8);
		for (a, b) in l.iter().zip(r) {
			buf.extend_from_slice(&a.to_le_bytes());
			buf.extend_from_slice(&b.to_le_bytes());
		}
		f.write_all(&buf)?;
		self.frames += l.len() as u64;
		Ok(())
	}
	/// the header's length written, the file flushed and closed
	pub fn finish(mut self) -> io::Result<()> {
		self.close()
	}
	fn close(&mut self) -> io::Result<()> {
		let Some(mut f) = self.f.take() else { return Ok(()) };
		f.seek(SeekFrom::Start(0))?;
		f.write_all(&header(self.rate, self.frames))?;
		f.flush()
	}
}

impl Drop for WavWriter {
	fn drop(&mut self) {
		let _ = self.close();
	}
}

/// a whole stereo float WAV written at once
pub fn write_wav(path: &Path, rate: i32, l: &[f32], r: &[f32]) -> io::Result<()> {
	let mut w = WavWriter::create(path, rate)?;
	w.write(l, r)?;
	w.finish()
}
