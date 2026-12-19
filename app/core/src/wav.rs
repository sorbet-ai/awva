// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// A stereo float-32 WAV writer (the probe tap and offline renders: the exact output samples).
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Default)]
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
	pub fn open(&mut self, path: &Path, rate: i32) -> bool {
		self.close();
		let Ok(f) = File::create(path) else { return false };
		let mut f = BufWriter::with_capacity(1 << 16, f);
		self.rate = rate as u32;
		self.frames = 0;
		if f.write_all(&header(self.rate, 0)).is_err() {
			return false;
		}
		self.f = Some(f);
		true
	}
	pub fn write(&mut self, l: &[f32], r: &[f32]) {
		let Some(f) = self.f.as_mut() else { return };
		let mut buf = Vec::with_capacity(l.len() * 8);
		for (a, b) in l.iter().zip(r) {
			buf.extend_from_slice(&a.to_le_bytes());
			buf.extend_from_slice(&b.to_le_bytes());
		}
		let _ = f.write_all(&buf);
		self.frames += l.len() as u64;
	}
	pub fn close(&mut self) {
		let Some(mut f) = self.f.take() else { return };
		let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&header(self.rate, self.frames))).and_then(|_| f.flush());
	}
}

impl Drop for WavWriter {
	fn drop(&mut self) {
		self.close();
	}
}

/// a whole stereo float WAV written at once
pub fn write_wav(path: &Path, rate: i32, l: &[f32], r: &[f32]) -> bool {
	let mut w = WavWriter::default();
	if !w.open(path, rate) {
		return false;
	}
	w.write(l, r);
	w.close();
	true
}
