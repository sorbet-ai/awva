// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What any thread may read of a playing instance (nsc.h: the calls that take a const state:
// active_voices, voices, preset, param). The audio thread's calls publish here after each change;
// the reads read only this, never the engine the audio thread is writing. Plain words of 32 bits,
// every access an atomic one (std::atomic_ref: lock-free on every target, the board's Cortex-M7
// too: plain loads and stores); each read is one value. Zero-filled memory is a Published (no
// constructor runs: an implicit-lifetime type), and init() writes it like any change: it is never
// constructed under a reader. (A PC's component, whose save_preset reads them all as one moment,
// frames its changes in a sequence count: rust/awva-component/src/published.rs.)
#ifndef NSC_PUBLISHED_H_
#define NSC_PUBLISHED_H_

#include <atomic>
#include <bit>
#include <cstdint>
#include <type_traits>

namespace nsc {

// N values: the engine's parameters, then "output"
template <int N> class Published {
	static_assert(std::atomic_ref<uint32_t>::is_always_lock_free && std::atomic_ref<int32_t>::is_always_lock_free,
	    "plain loads and stores on every target");
	// a word, atomically (the words are mutable: a read takes a const Published, and atomic_ref
	// takes no const word)
	template <class T> static std::atomic_ref<T> at(T& w) { return std::atomic_ref<T>(w); }

public:
	// the audio thread's writes (its only writer)
	void set_value(int i, float v) { at(values_[i]).store(std::bit_cast<uint32_t>(v), std::memory_order_relaxed); }
	void set_preset(int32_t p) { at(preset_).store(p, std::memory_order_relaxed); }
	void set_voices(int32_t n) { at(voices_).store(n, std::memory_order_relaxed); }
	void set_active(int32_t n) { at(active_).store(n, std::memory_order_relaxed); }

	[[nodiscard]] float value(int i) const { return std::bit_cast<float>(at(values_[i]).load(std::memory_order_relaxed)); }
	[[nodiscard]] int32_t preset() const { return at(preset_).load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t voices() const { return at(voices_).load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t active() const { return at(active_).load(std::memory_order_relaxed); }

private:
	mutable uint32_t values_[N];               // the values' bits
	mutable int32_t preset_, voices_, active_; // preset -1: none
};
static_assert(std::is_trivially_default_constructible_v<Published<1>> && std::is_trivially_destructible_v<Published<1>>,
    "an implicit-lifetime type: zero-filled memory is one, no constructor runs under a reader");

} // namespace nsc

#endif // NSC_PUBLISHED_H_
