// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! The checks, by subject (each file says what its checks guarantee; docs/conformance.md has them all).
mod basic;
mod blocks;
mod guard;
mod inputs;
mod memory;
mod parameters;
mod presets;
mod rates;
mod repress;
mod slur;
mod soak;
mod tuning;

use super::Check;

pub(super) const ALL: &[Check] = &[
	Check { name: "info", run: basic::info },
	Check { name: "profile", run: basic::profile },
	Check { name: "init", run: basic::init },
	Check { name: "release", run: basic::release },
	Check { name: "reset", run: basic::reset },
	Check { name: "determinism", run: basic::determinism },
	Check { name: "independence", run: basic::independence },
	Check { name: "fuzz", run: basic::fuzz },
	Check { name: "parameters", run: parameters::parameters },
	Check { name: "parameters.extremes", run: parameters::extremes },
	Check { name: "heroes", run: parameters::heroes },
	Check { name: "text", run: parameters::param_text },
	Check { name: "presets", run: presets::presets },
	Check { name: "presets.files", run: presets::files },
	Check { name: "presets.saved", run: presets::saved },
	Check { name: "voice_stealing", run: basic::voice_stealing },
	Check { name: "inputs.undeclared", run: inputs::undeclared },
	Check { name: "inputs.declared", run: inputs::declared },
	Check { name: "cpu", run: basic::cpu },
	Check { name: "ftz_guard", run: guard::ftz_guard },
	Check { name: "denormals", run: guard::denormals },
	Check { name: "blocks", run: blocks::blocks },
	Check { name: "memory", run: memory::guards },
	Check { name: "memory.init_writes_memory", run: memory::init_writes_memory },
	Check { name: "rates", run: rates::rates },
	Check { name: "repress", run: repress::run },
	Check { name: "slur", run: slur::slur },
	Check { name: "roll", run: slur::rolls },
	Check { name: "tuning", run: tuning::run },
];

pub(super) const SOAK: Check = Check { name: "soak", run: soak::run };
