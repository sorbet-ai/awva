// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The growl of the brass engine. The player sings or hums while blowing: a second, irregular
//! oscillator (the larynx) in the air supply, upstream of the lips, whose nonlinearity then
//! roughens the note's own partials.
//!
//! The glottis is a valve in series between the lungs and the mouth (one pressure state, the mouth
//! cavity). The key pressure is the lung pressure; the engine's mouth pressure (its drive) is the
//! lung pressure times the multiplier m(t) this module writes per sample, m <= 1: the voice only
//! takes pressure away, and the cavity smooths what it takes (a few ms).
//!   cavity    dr/dt = (U_g - U_r) / C, r = p_mouth / p_lung (C: a 3 ms drain through the reed)
//!   glottis   U_g = A_g sqrt(1 - r), A_g = A0 (1 - d a (1 - g)), the reed U_r = AR sqrt(r)
//!   m         r / r0 times a blend of steady and instantaneous glottal flow.
//!             With the glottis open r = r0 and m = 1.
//!   g(t)      the glottal opening: a Rosenberg pulse (open quotient 0.62, the closing over 27 % of
//!             the cycle), a per pulse (shimmer), every 2nd or 3rd pulse less open in an episode
//!             (the supraglottic folds: period 2 or 3), glottal aspiration noise (white, 500 Hz to
//!             5 kHz, gated by the opening) on the opening
//!   pitch     f_v = the note x the interval (unison, a fifth or a fourth below), octave-folded into
//!             106-212 Hz, plus a detune drawn per note (|delta| growl_detune x 0.5 .. 1.6, either
//!             sign) drifting (Ornstein-Uhlenbeck, sigma 4 Hz, 0.3 s; never within 6 Hz); a legato
//!             change glides it over 50 ms and draws the detune again
//!   jitter    the period as AR(1) noise (phi 0.5), 1 % (calm) to 4 % (full chaos) local jitter
//!   depth     d = growl x S (smoothstep over the remaining pressure, with a little hysteresis) x
//!             sqrt(p / (growl_from + span)) x a per-note factor (+-1.5 dB) x a slow random intensity
//!             (log-normal, Ornstein-Uhlenbeck, 130 ms, growl_wander dB rms) x rare dropouts (0.3 a
//!             second, 60-150 ms at 0.3, 20 ms edges) x an onset burst (1 + B e^(-t / 60 ms), B =
//!             growl_attack x the strike) x the engine's scale; at most 0.9
//!   chaos     with the pressure and growl_rough: jitter 1 -> 4 %, shimmer 0.5 -> 3 dB, the share of
//!             time in period-2/3 episodes 0.1 -> 0.5 (exponential dwell, 250 ms mean; about 15 % of
//!             the episode time period 3), aspiration -30 -> -10 dB; the burst raises it
//!   shake     an engine's motion input can add to S (the brass engine passes none)
//!   onset     a new note's voice starts 0-60 ms after the breath (drawn per note); on a release it
//!             fades in ~30 ms
//!   per note  the detune, the depth factor, the intensity, the onset delay and the episodes are
//!             drawn afresh
//! The engine calls block() once a block for each sounding voice when its growl parameter is above
//! 0 (or the voice is still fading): with growl 0 the engine runs as without it. No libm; two
//! square roots per sample.
use crate::{exp2s, fsqrt};
use awva_component::dsp::math::{fmax, fmin};

pub struct Params {
	/// the voice's depth (0 = none)
	pub growl: f32,
	/// the pressure where it sets in
	pub from: f32,
	/// 0 unison, 1 a fifth below, 2 a fourth below (octave-folded)
	pub interval: f32,
	/// the mean detune, Hz
	pub detune: f32,
	/// how fast the chaos rises with the pressure (0 = a calm voice)
	pub rough: f32,
	/// the slow intensity process, dB rms
	pub wander: f32,
	/// the onset burst at a full strike
	pub attack: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Voice {
	rng: u32,
	held_prev: i32,
	on: i32,
	/// the pressure law S, smoothed
	pub(super) sp: f32,
	/// the onset delay left (s)
	dly: f32,
	/// the onset burst's envelope and amplitude B
	burst: f32,
	bamp: f32,
	/// the per-note depth factor
	base: f32,
	/// the intensity process (unit spread)
	x: f32,
	/// the dropout factor, the time left in a dropout (s)
	drop: f32,
	drop_s: f32,
	/// the voice's pitch, Hz (0: not yet)
	fv: f32,
	/// the detune (Hz) and its sign
	delta: f32,
	dsign: f32,
	/// the glottal phase (turns)
	ph: f32,
	/// jitter (AR(1) state, this cycle's increment factor), this pulse's shimmer
	ej: f32,
	tj: f32,
	amp: f32,
	/// pulses since the note
	pulse: u32,
	/// the episode: 0 none, 2 or 3 (every 2nd or 3rd pulse)
	epi: i32,
	/// its depth
	es: f32,
	/// the aspiration noise's band-pass states
	nl: f32,
	nh: f32,
	/// the mouth / lung pressure ratio
	r: f32,
	/// the depth at the end of the last block
	d_last: f32,
	/// Extra turbulence proportional to the actual depth, unity at rest.
	pub chan: f32,
}

pub const VOICE_ZERO: Voice = Voice {
	rng: 0,
	held_prev: 0,
	on: 0,
	sp: 0.0,
	dly: 0.0,
	burst: 0.0,
	bamp: 0.0,
	base: 0.0,
	x: 0.0,
	drop: 0.0,
	drop_s: 0.0,
	fv: 0.0,
	delta: 0.0,
	dsign: 0.0,
	ph: 0.0,
	ej: 0.0,
	tj: 0.0,
	amp: 0.0,
	pulse: 0,
	epi: 0,
	es: 0.0,
	nl: 0.0,
	nh: 0.0,
	r: 0.0,
	d_last: 0.0,
	chan: 0.0,
};

/// the open glottis and the reed (re the reed)
const A0: f32 = 4.0;
const AR: f32 = 1.0;
/// r with the glottis open
const R0: f32 = A0 * A0 / (A0 * A0 + AR * AR);
const INV_R0: f32 = (A0 * A0 + AR * AR) / (A0 * A0);
/// the opening and the closing (of the cycle)
const TP: f32 = 0.35;
const TN: f32 = 0.27;

#[inline(always)]
fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
	fmin(fmax(x, lo), hi)
}

/// uniform in [-1, 1)
#[inline(always)]
fn uni(r: &mut u32) -> f32 {
	*r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
	*r as i32 as f32 * (1.0 / 2147483648.0)
}
/// about normal, unit spread (three uniforms)
#[inline(always)]
fn gauss(r: &mut u32) -> f32 {
	let a = uni(r);
	let b = uni(r);
	let c = uni(r);
	a + b + c
}

/// cos x for x in [0, pi]: sin(pi/2 - x)
#[inline(always)]
fn cos_pi(x: f32) -> f32 {
	let y = 1.5707963 - x;
	let y2 = y * y;
	y * (1.0 + y2 * (-0.16666667 + y2 * (0.0083333310 + y2 * (-0.00019840874 + y2 * 2.7525562e-6))))
}

pub fn init(g: &mut Voice, seed: u32) {
	*g = VOICE_ZERO;
	g.rng = seed.wrapping_mul(2_654_435_761).wrapping_add(0x5BD1_E995);
	g.base = 1.0;
	g.drop = 1.0;
	g.tj = 1.0;
	g.amp = 1.0;
	g.r = R0;
	g.chan = 1.0;
	g.dsign = 1.0;
	g.es = 0.4;
}

/// the voice's pitch for a note (Hz): the interval, octave-folded into 106-212 Hz
fn hum_of(p: &Params, f0: f32) -> f32 {
	let iv = clampf(p.interval + 0.5, 0.0, 2.0) as i32;
	let mut f = clampf(f0, 20.0, 8000.0)
		* (if iv == 1 {
			0.6666667
		} else if iv == 2 {
			0.75
		} else {
			1.0
		});
	while f >= 212.0 {
		f *= 0.5;
	}
	while f < 106.0 {
		f *= 2.0;
	}
	f
}

/// Keep a sung octave through vibrato at the fold. A fresh breath uses
/// 106–212 Hz. Allow about two semitones of overlap in either direction.
fn follow_octave(target: f32, current: f32) -> f32 {
	if target < 119.0 && current > 160.0 {
		target * 2.0
	} else if target > 189.0 && current < 150.0 {
		target * 0.5
	} else {
		target
	}
}

fn draw_detune(g: &mut Voice, p: &Params) {
	g.dsign = if uni(&mut g.rng) < 0.0 { -1.0 } else { 1.0 };
	g.delta = g.dsign * clampf(p.detune, 6.0, 50.0) * (1.05 + 0.55 * uni(&mut g.rng)); // x 0.5 .. 1.6
}

/// a new note (legato: a slur, the breath held)
fn note(g: &mut Voice, p: &Params, f0: f32, strike: f32, legato: bool) {
	draw_detune(g, p);
	if legato {
		return;
	}
	g.fv = hum_of(p, f0) + g.delta;
	g.dly = 0.03 + 0.03 * uni(&mut g.rng); // 0 .. 60 ms
	g.base = exp2s(0.25 * uni(&mut g.rng)); // +-1.5 dB
	g.x = gauss(&mut g.rng);
	let st = clampf(strike, 0.0, 1.0);
	g.bamp = clampf(p.attack, 0.0, 3.0) * st;
	g.burst = if st > 0.05 { 1.0 } else { 0.0 };
	g.drop = 1.0;
	g.drop_s = 0.0;
	g.pulse = 0;
	g.epi = if uni(&mut g.rng) > 0.6 { if uni(&mut g.rng) > 0.7 { 3 } else { 2 } } else { 0 };
	g.es = 0.4 + 0.2 * uni(&mut g.rng);
}

/// One block: the multipliers on the drive into m; false (m untouched) when the voice is silent.
/// p: the breath (key) pressure, held: the note is held, new_note: a new note (a slur when held),
/// strike: the attack's strength (0 .. 1), shake: adds to the pressure law (the engine's motion, 0
/// none), f0: the note (Hz), sr: the rate, scale: the engine's depth (the brass engine's lips: 1).
#[allow(clippy::too_many_arguments)]
pub fn block(
	g: &mut Voice,
	pp: &Params,
	p: f32,
	held: bool,
	new_note: bool,
	strike: f32,
	shake: f32,
	f0: f32,
	sr: f32,
	scale: f32,
	m: &mut [f32],
) -> bool {
	if held && g.held_prev == 0 {
		note(g, pp, f0, strike, false);
	} else if held && new_note {
		note(g, pp, f0, strike, true);
	}
	g.held_prev = held as i32;
	let growl = clampf(pp.growl, 0.0, 1.0);
	if g.on == 0 && !(growl > 0.0 && held) {
		return false;
	}
	let n = m.len();
	let dt = 1.0 / sr;
	let bdt = n as f32 * dt;

	// the pressure law (hysteresis on the way down), the onset delay, the release
	// Leave room to reach full growl on MIDI (maximum pressure 1), even
	// with a late threshold. Keep a playable transition on extended sensors.
	let from = clampf(pp.from, 0.0, 1.5);
	let span = clampf(1.0 - from, 0.15, 0.35);
	let xs = clampf((p - from) / span + 0.12 * g.sp, 0.0, 1.0);
	let mut st = if held { fmin(xs * xs * (3.0 - 2.0 * xs) + fmax(shake, 0.0), 1.2) } else { 0.0 };
	if g.dly > 0.0 {
		g.dly -= bdt;
		st = 0.0;
	}
	g.sp += fmin(bdt * (if st > g.sp { 1.0 / 0.015 } else { 1.0 / 0.03 }), 1.0) * (st - g.sp);
	if g.sp < 1e-6 {
		g.sp = 0.0;
	}
	// the slow intensity process, the dropouts, the burst
	{
		let a = fmin(bdt * (1.0 / 0.13), 1.0);
		let gs = gauss(&mut g.rng);
		g.x = clampf(g.x - a * g.x + fsqrt(2.0 * a) * gs, -3.5, 3.5);
		if g.drop_s > 0.0 {
			g.drop_s -= bdt;
		} else if uni(&mut g.rng) > 1.0 - 0.6 * bdt {
			g.drop_s = 0.105 + 0.045 * uni(&mut g.rng); // 0.3 a second, 60-150 ms
		}
		g.drop += fmin(bdt * (1.0 / 0.02), 1.0) * ((if g.drop_s > 0.0 { 0.3 } else { 1.0 }) - g.drop);
		g.burst *= fmax(1.0 - bdt * (1.0 / 0.06), 0.0);
	}
	let wl = clampf(pp.wander, 0.0, 6.0) * (1.0 / 6.0206); // dB -> octaves of level
	let pr = fsqrt(clampf(p, 0.0, 2.0) * (1.0 / (from + span)));
	let d_t = clampf(growl * g.sp * pr * g.base * exp2s(wl * g.x) * g.drop * (1.0 + g.bamp * g.burst) * scale, 0.0, 0.9);
	// the chaos: with the pressure and growl_rough, raised by the burst
	let c = clampf(
		2.0 * clampf(pp.rough, 0.0, 1.0) * (g.sp - 0.3) * (1.0 / 0.7) + 0.5 * g.burst * (if g.bamp > 0.0 { 1.0 } else { 0.0 }),
		0.0,
		1.0,
	);
	let jit = (0.01 + 0.03 * c) * 1.25; // AR(1) spread for the local jitter
	let shim = (0.5 + 2.5 * c) * (1.0 / 6.8); // octaves of spread (/ 1.13 / 6.02 dB)
	let share = 0.1 + 0.4 * c;
	let nlev = exp2s((-30.0 + 20.0 * c) * (1.0 / 6.0206)) * 4.0;
	g.chan = 1.0 + d_t;
	// the episodes: in one, leave with 1 / 250 ms; out, enter with share / (1 - share) / 250 ms
	{
		let k = bdt * (1.0 / 0.25);
		if g.epi != 0 {
			if uni(&mut g.rng) * 0.5 + 0.5 < k {
				g.epi = 0;
			}
		} else if uni(&mut g.rng) * 0.5 + 0.5 < k * share / (1.0 - share) {
			g.epi = if uni(&mut g.rng) > 0.7 { 3 } else { 2 };
			g.es = 0.4 + 0.2 * uni(&mut g.rng);
		}
	}
	// the pitch: the detune drifts (never within 6 Hz), the voice glides to its note
	{
		let a = fmin(bdt * (1.0 / 0.3), 1.0);
		let mu = g.dsign * clampf(pp.detune, 6.0, 50.0) * 1.05;
		let gs = gauss(&mut g.rng);
		g.delta += a * (mu - g.delta) + 4.0 * fsqrt(2.0 * a) * gs;
		if g.dsign * g.delta < 6.0 {
			g.delta = g.dsign * (12.0 - g.dsign * g.delta);
		}
		let ft = follow_octave(hum_of(pp, f0), g.fv - g.delta) + g.delta;
		if g.fv <= 0.0 {
			g.fv = ft;
		}
		g.fv += fmin(bdt * (1.0 / 0.05), 1.0) * (ft - g.fv);
	}
	if d_t <= 0.0 && g.d_last <= 0.0 && g.r >= R0 {
		// silent: the engine runs as without it
		g.on = 0;
		return false;
	}
	let inc = clampf(g.fv, 30.0, 500.0) * dt;
	let k5 = fmin(6.2831853 * 5000.0 * dt, 1.0);
	let k05 = fmin(6.2831853 * 500.0 * dt, 1.0);
	let hc = dt * (1.0 / 0.0021); // the cavity: h / C
	let (mut ph, mut ej, mut tj, mut amp, mut nl, mut nh, mut r, mut d) = (g.ph, g.ej, g.tj, g.amp, g.nl, g.nh, g.r, g.d_last);
	let (mut pulse, mut rng) = (g.pulse, g.rng);
	let dd = (d_t - d) / n as f32;
	let epi = g.epi;
	let es = g.es;
	for mi in m.iter_mut() {
		d += dd;
		ph += inc * tj;
		if ph >= 1.0 {
			// a new cycle (the glottis closed): its own length and strength
			ph -= ph as i32 as f32;
			pulse = pulse.wrapping_add(1);
			ej = 0.5 * ej + 0.8660254 * gauss(&mut rng);
			tj = clampf(1.0 - jit * ej, 0.8, 1.25);
			amp = exp2s(shim * gauss(&mut rng));
		}
		let mut gp = if ph < TP {
			0.5 - 0.5 * cos_pi(ph * (3.1415927 / TP))
		} else if ph < TP + TN {
			0.5 + 0.5 * cos_pi((ph - TP) * (3.1415927 / TN))
		} else {
			0.0
		};
		if epi != 0 && pulse % (epi as u32) == 0 {
			gp *= 1.0 - es;
		}
		// aspiration: band-passed white noise, gated by the opening
		nl += k5 * (uni(&mut rng) - nl);
		nh += k05 * (nl - nh);
		let open = fmin(gp + nlev * gp * (nl - nh), 1.0);
		let ag = A0 * clampf(1.0 - fmin(d * amp, 0.95) * (1.0 - open), 0.02, 1.0);
		r += hc * (ag * fsqrt(fmax(1.0 - r, 0.0)) - AR * fsqrt(fmax(r, 0.0)));
		r = clampf(r, 0.01, R0);
		// The cavity averages the pressure. A portion of the airflow still
		// follows the glottal pulse directly, carrying its irregular edges.
		let flow = 0.74 + (0.26 / A0) * ag;
		*mi = fmin(r * INV_R0, 1.0) * flow;
	}
	g.ph = ph;
	g.ej = ej;
	g.tj = tj;
	g.amp = amp;
	g.nl = nl;
	g.nh = nh;
	g.r = r;
	g.pulse = pulse;
	g.rng = rng;
	g.d_last = d_t;
	g.on = (d_t > 0.0 || r < R0 * (1.0 - 1e-6)) as i32;
	if g.on == 0 {
		g.r = R0;
	}
	true
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn vibrato_across_the_fold_keeps_the_sung_octave() {
		for start in [107.0, 211.0] {
			let mut f = start;
			for target in [106.1, 211.9, 106.1, 211.9] {
				f = follow_octave(target, f);
				assert!((f - start).abs() < 2.0);
			}
		}
		assert_eq!(follow_octave(124.0, 210.0), 124.0);
		assert_eq!(follow_octave(180.0, 106.0), 180.0);
	}
}
