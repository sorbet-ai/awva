// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The output's safety chain, after the engine (stereo, in place):
//   1. non-finite samples: a block with a NaN or an infinity is muted and counted (the caller
//      resets the engine);
//   2. the master level: linear ramps to the target (20 ms; the start fades in over 300 ms), the
//      gain exactly the target's once there;
//   3. a true-peak limiter at -1 dBTP: the inter-sample peaks estimated by 4x oversampling, the gain
//      the minimum over a look-ahead window, released over 80 ms, then averaged over the window, so
//      the output never exceeds the ceiling; the signal is delayed by DELAY frames. Below the
//      ceiling the gain is exactly 1 and the samples pass bit for bit (delayed);
//   4. a hard ceiling at 0 dBFS, should anything get past.
// The OS's own volume comes after all of this (WASAPI shared mode, CoreAudio).

pub const MASTER_MIN_DB: f32 = -60.0;
pub const MASTER_MAX_DB: f32 = 6.0;
/// the most the app starts at, whatever was saved
pub const START_MAX_DB: f32 = -12.0;
pub const START_DEFAULT_DB: f32 = -18.0;

/// a master level as the chain takes it: MASTER_MIN_DB .. MASTER_MAX_DB, NaN silence (clamp passes a
/// NaN through)
pub fn master_db(db: f32) -> f32 {
	if db.is_nan() { MASTER_MIN_DB } else { clamp(db, MASTER_MIN_DB, MASTER_MAX_DB) }
}

pub fn db_to_gain(db: f32) -> f32 {
	if db <= MASTER_MIN_DB { 0.0 } else { 10.0f32.powf(db / 20.0) }
}

/// std::min / std::max / std::clamp of C++ (for floats: the comparisons as they are written)
#[inline]
fn min(a: f32, b: f32) -> f32 {
	if b < a { b } else { a }
}
#[inline]
fn max(a: f32, b: f32) -> f32 {
	if a < b { b } else { a }
}
#[inline]
fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
	if v < lo {
		lo
	} else if hi < v {
		hi
	} else {
		v
	}
}

/// the look-ahead window (1.3 ms at 48 kHz)
pub const WINDOW: usize = 64;
/// per phase of the 4x interpolator
const TAPS: usize = 8;
/// frames from input to output
pub const DELAY: usize = WINDOW - 1 + TAPS / 2;
/// -1 dBTP
pub const CEILING: f32 = 0.891_250_94;
/// > DELAY + TAPS, a power of 2
const RING: usize = 128;
// the 4x interpolator's phases 1..3 (phase 0 is the sample itself): a Kaiser-windowed sinc
#[allow(clippy::approx_constant)]
const FIR: [[f32; TAPS]; 4] = [
	[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
	[-0.0094, 0.0418, -0.1308, 0.9067, 0.2363, -0.0644, 0.0186, -0.0040],
	[-0.0120, 0.0598, -0.1781, 0.6303, 0.6303, -0.1781, 0.0598, -0.0120],
	[-0.0040, 0.0186, -0.0644, 0.2363, 0.9067, -0.1308, 0.0418, -0.0094],
];

#[derive(Clone)]
pub struct Limiter {
	x: [[f32; RING]; 2],
	req: [f32; WINDOW],
	g2: [f32; WINDOW],
	g2_last: f32,
	release: f32,
	n: i32,
}

impl Default for Limiter {
	fn default() -> Self {
		Self { x: [[0.0; RING]; 2], req: [1.0; WINDOW], g2: [1.0; WINDOW], g2_last: 1.0, release: 0.0003, n: 0 }
	}
}

impl Limiter {
	pub fn prepare(&mut self, rate: i32) {
		self.release = 1.0 - (-1.0f32 / (0.080f32 * rate as f32)).exp();
		self.reset();
	}
	pub fn reset(&mut self) {
		self.x = [[0.0; RING]; 2];
		self.req = [1.0; WINDOW];
		self.g2 = [1.0; WINDOW];
		self.g2_last = 1.0;
		self.n = 0;
	}
	/// one frame in, one frame out (DELAY frames later); returns the gain applied (the loops as written:
	/// the sums in this order, the output's bits depend on it)
	#[allow(clippy::needless_range_loop)]
	pub fn process(&mut self, l: &mut f32, r: &mut f32) -> f32 {
		let m = (RING - 1) as i32;
		let n = self.n;
		let i = (n & m) as usize;
		self.x[0][i] = *l;
		self.x[1][i] = *r;
		// the true peak of the frame TAPS/2 back (its interpolated neighbours need the frames after it)
		let half = (TAPS / 2) as i32;
		let c = ((n - half) & m) as usize;
		let mut peak = max(self.x[0][c].abs(), self.x[1][c].abs());
		for ch in 0..2 {
			for ph in 1..4 {
				let mut s = 0.0f32;
				for k in 0..TAPS {
					s += FIR[ph][k] * self.x[ch][((n - half - half + 1 + k as i32) & m) as usize];
				}
				peak = max(peak, s.abs());
			}
		}
		self.req[c & (WINDOW - 1)] = if peak > CEILING { CEILING / peak } else { 1.0 };
		// g1: the least gain the window ahead needs (the window: frames c-WINDOW+1 .. c)
		let mut g1 = 1.0f32;
		for k in 0..WINDOW {
			g1 = min(g1, self.req[k]);
		}
		// g2: drops at once, released slowly; exactly 1 once close
		let mut g2 = if g1 < self.g2_last { g1 } else { self.g2_last + (g1 - self.g2_last) * self.release };
		if g2 > 0.999999 {
			g2 = 1.0;
		}
		self.g2_last = g2;
		self.g2[c & (WINDOW - 1)] = g2;
		// the gain: g2 averaged over the window (exactly 1 when all are 1)
		let mut all = true;
		let mut sum = 0.0f32;
		for k in 0..WINDOW {
			sum += self.g2[k];
			all = all && self.g2[k] == 1.0;
		}
		let g = if all { 1.0 } else { sum / WINDOW as f32 };
		let o = ((n - DELAY as i32) & m) as usize;
		*l = if g == 1.0 { self.x[0][o] } else { self.x[0][o] * g };
		*r = if g == 1.0 { self.x[1][o] } else { self.x[1][o] * g };
		self.n = n.wrapping_add(1);
		g
	}
}

/// what a block of the safety chain did
#[derive(Clone, Copy, Debug)]
pub struct SafetyResult {
	pub peak_l: f32,
	pub peak_r: f32,
	pub min_gain: f32,
	pub fault: bool,
}

#[derive(Clone)]
pub struct Safety {
	lim: Limiter,
	rate: i32,
	target_db: f32,
	gain: f32,
	step: f32,
	ramp_left: i32,
}

impl Default for Safety {
	fn default() -> Self {
		Self { lim: Limiter::default(), rate: 48000, target_db: START_DEFAULT_DB, gain: 0.0, step: 0.0, ramp_left: 0 }
	}
}

impl Safety {
	pub fn prepare(&mut self, rate: i32) {
		self.rate = rate;
		self.lim.prepare(rate);
		self.ramp_left = 0;
	}
	/// start from silence, fading in to the target (the start, a new engine, after a fault)
	pub fn fade_in(&mut self, seconds: f32) {
		self.gain = 0.0;
		self.start_ramp(seconds);
	}
	pub fn set_target_db(&mut self, db: f32) {
		self.target_db = master_db(db);
		self.start_ramp(0.020);
	}
	/// the level at once, no ramp (offline renders)
	pub fn set_now_db(&mut self, db: f32) {
		self.target_db = master_db(db);
		self.gain = db_to_gain(self.target_db);
		self.ramp_left = 0;
	}
	pub fn target_db(&self) -> f32 {
		self.target_db
	}
	pub fn reset(&mut self) {
		self.lim.reset();
	}

	/// in place; a fault (a non-finite sample in the block): the block muted, the caller resets the engine
	pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) -> SafetyResult {
		let mut res = SafetyResult { peak_l: 0.0, peak_r: 0.0, min_gain: 1.0, fault: false };
		res.fault = l.iter().zip(r.iter()).any(|(a, b)| !a.is_finite() || !b.is_finite());
		if res.fault {
			l.fill(0.0);
			r.fill(0.0);
			self.fade_in(0.300);
		}
		for i in 0..l.len() {
			if self.ramp_left > 0 {
				self.gain += self.step;
				self.ramp_left -= 1;
				if self.ramp_left == 0 {
					self.gain = db_to_gain(self.target_db);
				}
			}
			let mut a = if self.gain == 1.0 { l[i] } else { l[i] * self.gain };
			let mut b = if self.gain == 1.0 { r[i] } else { r[i] * self.gain };
			res.min_gain = min(res.min_gain, self.lim.process(&mut a, &mut b));
			a = clamp(a, -1.0, 1.0);
			b = clamp(b, -1.0, 1.0);
			res.peak_l = max(res.peak_l, a.abs());
			res.peak_r = max(res.peak_r, b.abs());
			l[i] = a;
			r[i] = b;
		}
		res
	}

	fn start_ramp(&mut self, seconds: f32) {
		let to = db_to_gain(self.target_db);
		self.ramp_left = 1.max((seconds * self.rate as f32) as i32);
		self.step = (to - self.gain) / self.ramp_left as f32;
	}
}
