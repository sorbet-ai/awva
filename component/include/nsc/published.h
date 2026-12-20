// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What any thread may read of a playing instance (nsc.h: the calls that take a const state:
// active_voices, voices, preset, param, save_preset). The audio thread's calls publish here after
// each change; the reads read only this, never the engine the audio thread is writing. Plain words
// of 32 and 8 bits, every access an atomic one (std::atomic_ref: lock-free on every target, the
// board's Cortex-M7 too: plain loads and stores). A sequence count (a seqlock: odd while the audio
// thread writes) frames each change, so snapshot() is always one moment's values, preset and
// heroes, never half of a preset change; the audio thread never waits.
// Zero-filled memory is a Published (no constructor runs: an implicit-lifetime type), and init()
// writes it through write() like any change: it is never constructed over a reader, and its count
// only goes forward, so a reader's snapshot can't straddle a re-init either. (A reader waits,
// reading again, only while the audio thread is inside a change.) (rust/awva-component/src/
// published.rs is the same in Rust.)
#ifndef NSC_PUBLISHED_H_
#define NSC_PUBLISHED_H_

#include <atomic>
#include <bit>
#include <cstdint>
#include <type_traits>

#if defined(__x86_64__) || defined(_M_X64) || defined(__i386__) || defined(_M_IX86)
#include <immintrin.h>
#elif defined(_MSC_VER) && !defined(__clang__) && defined(_M_ARM64)
#include <intrin.h>
#endif

#include "nsc/nsc.h"

namespace nsc {

// a spinning reader's hint to the core (x86 pause, Arm yield: as Rust's spin_loop)
inline void spin_pause() {
#if defined(__x86_64__) || defined(_M_X64) || defined(__i386__) || defined(_M_IX86)
	_mm_pause();
#elif defined(_MSC_VER) && !defined(__clang__) && defined(_M_ARM64)
	__yield();
#elif defined(__aarch64__) || defined(__arm__)
	__asm__ __volatile__("yield");
#endif
}

// N values: the engine's parameters, then "output"
template <int N> class Published {
	static_assert(std::atomic_ref<uint32_t>::is_always_lock_free && std::atomic_ref<int32_t>::is_always_lock_free &&
	        std::atomic_ref<uint8_t>::is_always_lock_free,
	    "plain loads and stores on every target");
	// a word, atomically (the words are mutable: a read takes a const Published, and atomic_ref
	// takes no const word)
	template <class T> static std::atomic_ref<T> at(T& w) { return std::atomic_ref<T>(w); }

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
		    p_(p), s_(at(p.seq_).load(std::memory_order_relaxed)) {
			at(p_.seq_).store(s_ + 1, std::memory_order_relaxed); // (odd: being written)
			std::atomic_thread_fence(std::memory_order_release);  // (a reader that sees a store below sees the odd count too)
		}
		~Writing() { at(p_.seq_).store(s_ + 2, std::memory_order_release); } // (even: settled)
		Writing(const Writing&) = delete;
		Writing& operator=(const Writing&) = delete;
		void value(int i, float v) { at(p_.values_[i]).store(std::bit_cast<uint32_t>(v), std::memory_order_relaxed); }
		void preset(int32_t p) { at(p_.preset_).store(p, std::memory_order_relaxed); }
		void voices(int32_t n) { at(p_.voices_).store(n, std::memory_order_relaxed); }
		// the heroes of a preset file (parameter indices; at most NSC_MAX_HEROES); n -1: none from a file
		void heroes(const uint8_t* h, int n) {
			n = n > NSC_MAX_HEROES ? NSC_MAX_HEROES : n;
			for (int k = 0; k < n; k++) at(p_.heroes_[k]).store(h[k], std::memory_order_relaxed);
			at(p_.num_heroes_).store(n, std::memory_order_relaxed);
		}

	private:
		Published& p_;
		uint32_t s_;
	};
	// the audio thread's change (its only writer): Writing's stores, settled when it goes
	[[nodiscard]] Writing write() { return Writing(*this); }
	// the active voices, after a block (one value: no snapshot needs it)
	void set_active(int32_t n) { at(active_).store(n, std::memory_order_relaxed); }

	[[nodiscard]] float value(int i) const { return std::bit_cast<float>(at(values_[i]).load(std::memory_order_relaxed)); }
	[[nodiscard]] int32_t preset() const { return at(preset_).load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t voices() const { return at(voices_).load(std::memory_order_relaxed); }
	[[nodiscard]] int32_t active() const { return at(active_).load(std::memory_order_relaxed); }
	// every value, the preset and the heroes, all of one moment (read again while the audio thread
	// was writing: a wait only as long as the audio thread's change in progress)
	[[nodiscard]] Snapshot snapshot() const {
		Snapshot r;
		for (;;) {
			const uint32_t s0 = at(seq_).load(std::memory_order_acquire);
			if ((s0 & 1u) == 0) {
				for (int i = 0; i < N; i++) r.values[i] = std::bit_cast<float>(at(values_[i]).load(std::memory_order_relaxed));
				r.preset = at(preset_).load(std::memory_order_relaxed);
				r.num_heroes = at(num_heroes_).load(std::memory_order_relaxed);
				for (int k = 0; k < NSC_MAX_HEROES; k++) r.heroes[k] = at(heroes_[k]).load(std::memory_order_relaxed);
				std::atomic_thread_fence(std::memory_order_acquire); // (the loads above before the count's second read)
				if (at(seq_).load(std::memory_order_relaxed) == s0) return r;
			}
			spin_pause();
		}
	}

private:
	mutable uint32_t seq_;                     // even: settled; odd: the audio thread is writing
	mutable uint32_t values_[N];               // the values' bits
	mutable int32_t preset_, voices_, active_; // preset -1: none
	mutable int32_t num_heroes_;               // -1: no heroes from a file
	mutable uint8_t heroes_[NSC_MAX_HEROES];
};
static_assert(std::is_trivially_default_constructible_v<Published<1>> && std::is_trivially_destructible_v<Published<1>>,
    "an implicit-lifetime type: zero-filled memory is one, no constructor runs over a reader");

} // namespace nsc

#endif // NSC_PUBLISHED_H_
