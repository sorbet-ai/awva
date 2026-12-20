// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What any thread may read of a playing instance (nsc.h: the calls that take a const state:
// active_voices, voices, preset, param). The audio thread's calls publish here after each change;
// the reads read only this, never the engine the audio thread is writing. Atomics of 32 bits,
// lock-free on every target (the board's Cortex-M7 too: plain loads and stores); each read is one
// value. (A PC's component, whose save_preset reads them all as one moment, frames its changes in a
// sequence count: rust/awva-component/src/published.rs.)
#ifndef NSC_PUBLISHED_H_
#define NSC_PUBLISHED_H_

#include <atomic>
#include <cstdint>

namespace nsc {

// N values: the engine's parameters, then "output"
template <int N> class Published {
	static_assert(std::atomic<float>::is_always_lock_free && std::atomic<int32_t>::is_always_lock_free, "plain loads and stores on every target");

public:
	// the audio thread's writes (its only writer)
	void set_value(int i, float v) { values_[i].store(v, std::memory_order_relaxed); }
	void set_preset(int32_t p) { preset_.store(p, std::memory_order_relaxed); }
	void set_voices(int32_t n) { voices_.store(n, std::memory_order_relaxed); }
	void set_active(int32_t n) { active_.store(n, std::memory_order_relaxed); }

	[[nodiscard]] float value(int i) const { return values_[i].load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t preset() const { return preset_.load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t voices() const { return voices_.load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t active() const { return active_.load(std::memory_order_relaxed); }

private:
	std::atomic<float> values_[N]; // (value-initialized: C++20's atomics)
	std::atomic<int32_t> preset_{-1}, voices_{0}, active_{0};
};

} // namespace nsc

#endif // NSC_PUBLISHED_H_
