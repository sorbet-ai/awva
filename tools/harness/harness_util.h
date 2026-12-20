// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// A render's hash for a C++ program held to awva's goldens (an embedded host's own renderers: the
// firmware's virtual board): awva_render's (rust/awva-sdk files.rs hash_samples), FNV-1a 64's prime
// over the samples' bits from the offset basis every golden has used (FNV's 14695981039346656037 a
// digit short). Equal hashes mean bit-identical renders.
#ifndef AWVA_HARNESS_UTIL_H_
#define AWVA_HARNESS_UTIL_H_

#include <cstdint>
#include <cstring>
#include <span>

namespace harness {

[[nodiscard]] inline uint64_t hash_samples(std::span<const float> x) {
	uint64_t h = 1469598103934665603ull;
	for (float v : x) {
		uint32_t u;
		std::memcpy(&u, &v, 4);
		for (int k = 0; k < 4; k++) {
			h ^= (u >> (8 * k)) & 0xffu;
			h *= 1099511628211ull;
		}
	}
	return h;
}

} // namespace harness

#endif // AWVA_HARNESS_UTIL_H_
