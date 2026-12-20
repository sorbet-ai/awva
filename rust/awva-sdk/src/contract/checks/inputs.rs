// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The inputs an engine declares (nsc_desc.inputs) against what it reads:
//!   inputs.undeclared  an input it doesn't declare makes no difference to its output, bit for bit
//!   inputs.declared    an input it declares changes its sound in at least one preset
use std::f64::consts::PI;

use awva_component::abi::NSC_BLOCK as BLOCK;
use awva_component::dsp::input;

use crate::contract::play::{Keys, SR, blocks, phrase, play, same_bits};
use crate::contract::{Report, Subject, check};

/// An input's probe: it modulates that input of the phrase
struct Probe {
	bit: u32,
	name: &'static str,
	modulate: fn(&mut Keys, f64),
}

const PROBES: &[Probe] = &[
	Probe { bit: input::PRESSURE_RATE, name: "pressure rate", modulate: |k, _| k.vc.iter_mut().for_each(|c| c.pressure_rate = 0.0) },
	Probe {
		bit: input::TIMBRE,
		name: "timbre",
		modulate: |k, t| k.vc.iter_mut().for_each(|c| c.timbre = (0.9 * (2.0 * PI * 2.0 * t).sin()) as f32),
	},
	Probe {
		bit: input::VELOCITY,
		name: "velocity",
		modulate: |k, t| k.vc.iter_mut().for_each(|c| c.velocity = (0.5 + 0.5 * (2.0 * PI * 3.0 * t).sin()) as f32),
	},
	Probe {
		bit: input::RELEASE,
		name: "release",
		modulate: |k, t| k.vc.iter_mut().for_each(|c| c.release = (0.5 + 0.5 * (2.0 * PI * 4.0 * t).sin()) as f32),
	},
	Probe {
		bit: input::ACCEL,
		name: "acceleration",
		modulate: |k, t| {
			let s = (2.0 * PI * 3.0 * t).sin();
			k.g.motion.accel_g = (1.0 + 2.5 * s * s) as f32;
		},
	},
	Probe {
		bit: input::SPIN,
		name: "spin",
		modulate: |k, t| {
			k.g.motion.spin[0] = (0.8 * (2.0 * PI * 0.9 * t).sin()) as f32;
			k.g.motion.spin[1] = (0.8 * (2.0 * PI * 1.3 * t + 1.0).sin()) as f32;
			k.g.motion.spin[2] = (0.8 * (2.0 * PI * 1.7 * t + 2.0).sin()) as f32;
		},
	},
	Probe { bit: input::SUSTAIN, name: "sustain", modulate: |k, _| k.g.sustain = 1.0 },
];

/// the phrase played plain, and with one input modulated: the same, bit for bit?
fn makes_no_difference(s: &Subject, p: i32, probe: &Probe) -> bool {
	let render = |modulated: bool| {
		let mut e = s.fresh(p);
		let mut k = Keys::new(e.voices(), SR);
		let mut out = Vec::new();
		play(&mut e, &mut k, blocks(2.5, SR), Some(&mut out), |n, k, _| {
			phrase(k, n, 0.0);
			if modulated {
				(probe.modulate)(k, n as f64 * BLOCK as f64 / SR as f64);
			}
		});
		out
	};
	same_bits(&render(false), &render(true))
}

pub fn undeclared(s: &Subject, r: &mut Report) {
	for probe in PROBES.iter().filter(|pr| s.desc().inputs & pr.bit == 0) {
		for p in s.presets() {
			check!(r, makes_no_difference(s, p, probe), "preset {}: the undeclared input {} changes the sound", s.label(p), probe.name);
		}
	}
}

pub fn declared(s: &Subject, r: &mut Report) {
	for probe in PROBES.iter().filter(|pr| s.desc().inputs & pr.bit != 0) {
		let moves = s.presets().into_iter().any(|p| !makes_no_difference(s, p, probe));
		check!(r, moves, "the declared input {} changes the sound in no preset", probe.name);
	}
}
