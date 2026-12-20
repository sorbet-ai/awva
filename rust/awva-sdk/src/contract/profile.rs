// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! A host's limits, and whether an engine fits them. The limits are a host's own (its RAM per
//! memory region, its processor); awva has none of its own beyond the engines' declarations
//! (nsc_desc: max_voices, cost, the regions). A host project checks every engine it ships against
//! its profile (awva_contract --profile); the suite's default is the example below.
use awva_component::abi::NscDesc;

#[derive(Clone, Debug, PartialEq)]
pub struct HostProfile {
	pub name: String,
	/// the bytes it has for each region of one engine
	pub hot_max: u32,
	pub stream_max: u32,
	pub bulk_max: u32,
	/// reference instructions (nsc_desc.cost's core) it runs a second for the engine
	pub instr_per_second: f64,
	pub sample_rate: i32,
	pub voices: i32,
}

impl HostProfile {
	/// An example: a 480 MHz Cortex-M7 (the reference core) running 10 voices at 48828 Hz, with
	/// 128 KB of tightly coupled RAM for the hot region, 256 KB of fast RAM and 512 KB of other RAM
	pub fn example() -> HostProfile {
		HostProfile {
			name: "a 480 MHz Cortex-M7, 10 voices at 48828 Hz".into(),
			hot_max: 128 * 1024,
			stream_max: 256 * 1024,
			bulk_max: 512 * 1024,
			instr_per_second: 480e6,
			sample_rate: 48828,
			voices: 10,
		}
	}
	/// "HOT,STREAM,BULK,INSTRUCTIONS_PER_S,RATE,VOICES" (--profile)
	pub fn parse(s: &str) -> Option<HostProfile> {
		let v: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>().ok()).collect::<Option<_>>()?;
		let [hot, stream, bulk, ips, rate, voices] = v[..] else { return None };
		let whole = |x: f64| (x >= 0.0 && x.fract() == 0.0 && x <= u32::MAX as f64).then_some(x as u32);
		Some(HostProfile {
			name: format!("the profile {s}"),
			hot_max: whole(hot)?,
			stream_max: whole(stream)?,
			bulk_max: whole(bulk)?,
			instr_per_second: (ips > 0.0).then_some(ips)?,
			sample_rate: whole(rate).filter(|&r| r > 0)? as i32,
			voices: whole(voices).filter(|&n| n > 0)? as i32,
		})
	}
	/// how an engine fits: each region, and the share of the processor it takes at the profile's
	/// voices (at most its own) and rate
	pub fn fit(&self, d: &NscDesc) -> Fit {
		let voices = self.voices.min(d.max_voices);
		Fit {
			hot: d.hot_bytes < self.hot_max,
			stream: d.stream_bytes <= self.stream_max,
			bulk: d.bulk_bytes <= self.bulk_max,
			cpu: d.cost as f64 * voices as f64 * self.sample_rate as f64 / self.instr_per_second,
		}
	}
}

pub struct Fit {
	pub hot: bool,
	pub stream: bool,
	pub bulk: bool,
	/// the share of instr_per_second the engine takes
	pub cpu: f64,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_profile_from_its_numbers() {
		let p = HostProfile::parse("131072, 262144, 524288, 480e6, 48828, 10").expect("a profile");
		assert_eq!(
			(p.hot_max, p.stream_max, p.bulk_max, p.instr_per_second, p.sample_rate, p.voices),
			(131072, 262144, 524288, 480e6, 48828, 10)
		);
		for bad in ["1,2,3,4,5", "1,2,3,4,5,6,7", "1,2,3,0,5,6", "1,2,3,4,5,0", "-1,2,3,4,5,6", "1.5,2,3,4,5,6", "a,2,3,4,5,6"] {
			assert_eq!(HostProfile::parse(bad), None, "{bad}");
		}
	}
}
