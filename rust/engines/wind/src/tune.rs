// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! Tuning correction tables (samples of extra loop delay per instrument, at notes 20 + 7k,
//! k = 0..13), measured on the host at 48 kHz with tools/harness/out/wind_tune.h. The flute's below
//! note 62 measured again once its low notes spoke (the fundamental's spectral peak at pressure 0.6:
//! notes 48 and 55; below 48 the 48's), within 3 c from note 45 up.

#[rustfmt::skip]
pub(crate) const CORR: [[f32; 14]; super::NUM_INSTRUMENTS] = [
	[0.90, 0.92, 0.91, 0.90, 0.88, 0.82, 0.70, 0.48, 0.38, 0.26, 0.17, 0.16, 0.20, 0.18], // clarinet
	[1.62, 1.61, 1.58, 1.53, 1.41, 1.16, 0.75, 0.67, 0.45, 0.30, 0.20, 0.18, 0.23, 0.21], // bass clarinet
	[-10.16, -6.63, -4.23, -2.61, -1.50, -0.69, -0.08, 0.34, 0.88, 0.69, 0.47, 0.42, 0.55, -0.36], // soprano sax
	[-10.13, -6.60, -4.19, -2.55, -1.42, -0.61, -0.19, 0.59, 1.02, 0.69, 0.47, 0.42, 0.55, -0.20], // alto sax
	[-10.54, -6.82, -4.28, -2.54, -1.54, -0.84, 0.20, 1.10, 1.10, 0.73, 0.49, 0.44, 0.58, -0.30], // tenor sax
	[-10.90, -6.97, -4.28, -2.93, -1.76, -0.32, 0.89, 1.77, 1.15, 0.77, 0.52, 0.47, 0.61, -0.32], // baritone sax
	[-6.95, -4.63, -2.98, -1.86, -1.10, -0.56, -0.21, 0.08, 0.50, 0.59, 0.39, 0.34, 0.41, 0.42], // oboe
	[-4.13, -2.80, -1.60, -1.48, -0.29, 0.52, 0.76, 0.80, 0.63, 0.42, 0.28, 0.24, 0.29, 0.30], // bassoon
	[0.45, 0.45, 0.45, 0.45, 0.45, 0.40, 0.06, 0.07, 0.02, -0.01, -0.01, -0.00, -0.00, 0.00], // flute
];
