// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The MIDI-file proof's performance: MPE on member channels 2..5 with pitch bends, channel pressure
// and CC74, overlapping notes, a master-channel note with poly pressure and the mod wheel, the
// sustain pedal; some messages on the 2 ms MIDI steps exactly, most between them. make_test_midi
// writes it as a Standard MIDI File (file(): format 0, 480 ticks a quarter at the default 120 bpm),
// which awva_render --midi reads; clap_host_test midifile plays the same messages as CLAP MIDI events
// at the frames awva_render's reader gives them (frame()), once it has seen that the file it was
// given is this one, byte for byte. Bit identity then holds the writer, the reader's timing and the
// plugin's MIDI dialect to each other.
#pragma once

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <vector>

namespace test_midi {

struct Message {
	uint32_t tick; // 960 a second
	uint8_t bytes[3];
	uint8_t len;
};

inline constexpr int kDivision = 480; // ticks a quarter; 120 bpm: 960 ticks a second

// the messages in time order (a tick's messages in the order written)
inline std::vector<Message> performance() {
	struct At {
		double t;
		Message m;
	};
	std::vector<At> ev;
	auto add = [&](double t, int a, int b, int c, int len = 3) {
		ev.push_back({t, {0, {static_cast<uint8_t>(a), static_cast<uint8_t>(b), static_cast<uint8_t>(c)}, static_cast<uint8_t>(len)}});
	};
	// four MPE notes, staggered, each on its own member channel
	const int keys[4] = {53, 57, 60, 64};
	for (int n = 0; n < 4; n++) {
		const int ch = 1 + n; // channels 2..5
		const double on = 0.1 + 0.37 * n, off = on + 1.6;
		add(on, 0xb0 | ch, 74, 64);
		add(on, 0xe0 | ch, 0, 64);
		add(on, 0x90 | ch, keys[n], 70 + 12 * n);
		for (int k = 1; k < 60; k++) {
			const double t = on + 0.025 * k;
			if (t >= off) break;
			add(t, 0xd0 | ch, static_cast<int>(40 + 60 * std::sin(0.11 * k + n)) & 0x7f, 0, 2);
			const int bend = 8192 + static_cast<int>(600 * std::sin(0.2 * k));
			add(t + 0.004, 0xe0 | ch, bend & 0x7f, (bend >> 7) & 0x7f);
			if (k % 3 == 0) add(t + 0.009, 0xb0 | ch, 74, (64 + 4 * k) & 0x7f);
		}
		add(off, 0x80 | ch, keys[n], 40);
	}
	// the master channel: a note with poly pressure and the mod wheel, under the pedal
	add(2.3, 0xb0, 64, 127);
	add(2.4, 0x90, 48, 90);
	for (int k = 0; k < 40; k++) {
		add(2.45 + 0.03 * k, 0xa0, 48, (20 + 2 * k) & 0x7f);
		add(2.46 + 0.03 * k, 0xb0, 1, (3 * k) & 0x7f);
	}
	add(3.8, 0x80, 48, 0);
	add(4.2, 0xb0, 64, 0);
	std::stable_sort(ev.begin(), ev.end(), [](const At& a, const At& b) { return a.t < b.t; });
	std::vector<Message> v;
	for (At& e : ev) {
		e.m.tick = static_cast<uint32_t>(std::llround(e.t * 960.0));
		v.push_back(e.m);
	}
	return v;
}

// the Standard MIDI File of the messages: format 0, one track, kDivision, no tempo (120 bpm)
inline std::vector<uint8_t> file(const std::vector<Message>& msgs) {
	std::vector<uint8_t> trk;
	const auto vlq = [&trk](uint32_t v) {
		uint8_t b[5];
		int n = 0;
		b[n++] = v & 0x7fu;
		while (v >>= 7) b[n++] = 0x80u | (v & 0x7fu);
		while (n) trk.push_back(b[--n]);
	};
	uint32_t last = 0;
	for (const Message& m : msgs) {
		vlq(m.tick - last);
		last = m.tick;
		trk.insert(trk.end(), m.bytes, m.bytes + m.len);
	}
	trk.insert(trk.end(), {0x00, 0xff, 0x2f, 0x00}); // (the end of the track)
	std::vector<uint8_t> f = {'M', 'T', 'h', 'd', 0, 0, 0, 6, 0, 0, 0, 1, kDivision >> 8, kDivision & 0xff, 'M', 'T', 'r', 'k'};
	for (int i = 3; i >= 0; i--) f.push_back(static_cast<uint8_t>(trk.size() >> (8 * i)));
	f.insert(f.end(), trk.begin(), trk.end());
	return f;
}

// a tick's frame at a rate, as awva_render places a MIDI file's message: its time by the reader's
// tempo arithmetic (rust/awva-sdk smf.rs parse, at the default 500000 us a quarter, in its order of
// operations) rounded to the nearest frame (input.rs midi_events)
inline uint64_t frame(uint32_t tick, int rate) {
	const double t = static_cast<double>(tick) * 500000.0 * 1e-6 / kDivision;
	return t <= 0 ? 0u : static_cast<uint64_t>(std::llround(t * rate));
}

} // namespace test_midi
