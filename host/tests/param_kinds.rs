// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//! awva-param's kinds are nsc.h's (it has no dependency on the ABI's crate to read them from).
use awva_component::abi::{NSC_PARAM_CONTINUOUS, NSC_PARAM_STEPS, NSC_PARAM_TOGGLE};

#[test]
fn awva_params_kinds_are_the_abis() {
	assert_eq!(
		(awva_param::NSC_PARAM_CONTINUOUS, awva_param::NSC_PARAM_STEPS, awva_param::NSC_PARAM_TOGGLE),
		(NSC_PARAM_CONTINUOUS, NSC_PARAM_STEPS, NSC_PARAM_TOGGLE)
	);
}
