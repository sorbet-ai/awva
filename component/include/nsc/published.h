// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What any thread may read of a playing instance (nsc.h: the calls that take a const state:
// active_voices, voices, preset, param, save_preset). The audio thread's calls publish here after
// each change; the reads read only this, never the engine the audio thread is writing. Atomics of
// 32 and 8 bits (lock-free on every target, the board's Cortex-M7 too: plain loads and stores). A
// sequence count (a seqlock: odd while the audio thread writes) frames each change, so snapshot()
// is always one moment's values, preset and heroes, never half of a preset change; the audio thread
// never waits. (rust/awva-component/src/published.rs is the same in Rust.)
#ifndef NSC_PUBLISHED_H_
#define NSC_PUBLISHED_H_

#include <atomic>
#include <cstdint>

#include "nsc/nsc.h"

namespace nsc {

// N values: the engine's parameters, then "output"
template <int N> class Published {
	static_assert(std::atomic<uint32_t>::is_always_lock_free && std::atomic<float>::is_always_lock_free &&
	        std::atomic<int32_t>::is_always_lock_free && std::atomic<uint8_t>::is_always_lock_free,
	    "plain loads and stores on every target");

public:
	// one moment of what save_preset() writes
	struct Snapshot {
		float values[N];
		int32_t preset;
		int32_t num_heroes; // -1: no heroes from a file
		uint8_t heroes[NSC_MAX_HEROES];
	};

	// The audio thread writing (write()): the readers of a snapshot see every change made through
	// it, or none
	class Writing {
	public:
		explicit Writing(Published& p) :
		    p_(p), s_(p.seq_.load(std::memory_order_relaxed)) {
			p_.seq_.store(s_ + 1, std::memory_order_relaxed);    // (odd: being written)
			std::atomic_thread_fence(std::memory_order_release); // (a reader that sees a store below sees the odd count too)
		}
		~Writing() { p_.seq_.store(s_ + 2, std::memory_order_release); } // (even: settled)
		Writing(const Writing&) = delete;
		Writing& operator=(const Writing&) = delete;
		void value(int i, float v) { p_.values_[i].store(v, std::memory_order_relaxed); }
		void preset(int32_t p) { p_.preset_.store(p, std::memory_order_relaxed); }
		void voices(int32_t n) { p_.voices_.store(n, std::memory_order_relaxed); }
		// the heroes of a preset file (parameter indices; at most NSC_MAX_HEROES); n -1: none from a file
		void heroes(const uint8_t* h, int n) {
			n = n > NSC_MAX_HEROES ? NSC_MAX_HEROES : n;
			for (int k = 0; k < n; k++) p_.heroes_[k].store(h[k], std::memory_order_relaxed);
			p_.num_heroes_.store(n, std::memory_order_relaxed);
		}

	private:
		Published& p_;
		uint32_t s_;
	};
	// the audio thread's change (its only writer): Writing's stores, settled when it goes
	[[nodiscard]] Writing write() { return Writing(*this); }
	// the active voices, after a block (one value: no snapshot needs it)
	void set_active(int32_t n) { active_.store(n, std::memory_order_relaxed); }

	[[nodiscard]] float value(int i) const { return values_[i].load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t preset() const { return preset_.load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t voices() const { return voices_.load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t active() const { return active_.load(std::memory_order_relaxed); }
	// every value, the preset and the heroes, all of one moment (read again while the audio thread
	// was writing)
	[[nodiscard]] Snapshot snapshot() const {
		Snapshot r;
		for (;;) {
			const uint32_t s0 = seq_.load(std::memory_order_acquire);
			if ((s0 & 1u) == 0) {
				for (int i = 0; i < N; i++) r.values[i] = values_[i].load(std::memory_order_relaxed);
				r.preset = preset_.load(std::memory_order_relaxed);
				r.num_heroes = num_heroes_.load(std::memory_order_relaxed);
				for (int k = 0; k < NSC_MAX_HEROES; k++) r.heroes[k] = heroes_[k].load(std::memory_order_relaxed);
				std::atomic_thread_fence(std::memory_order_acquire); // (the loads above before the count's second read)
				if (seq_.load(std::memory_order_relaxed) == s0) return r;
			}
		}
	}

private:
	std::atomic<uint32_t> seq_{0}; // even: settled; odd: the audio thread is writing
	std::atomic<float> values_[N]; // (value-initialized: C++20's atomics)
	std::atomic<int32_t> preset_{-1}, voices_{0}, active_{0}, num_heroes_{-1};
	std::atomic<uint8_t> heroes_[NSC_MAX_HEROES];
};

} // namespace nsc

#endif // NSC_PUBLISHED_H_
