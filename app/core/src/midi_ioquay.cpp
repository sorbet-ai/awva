// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// MIDI in on ioquay (third_party/ioquay): every input the system has, as UMP. A MIDI 1.0
// input's channel messages arrive as MIDI 1.0 in UMP (type 2), which the component up-converts (MPE
// included) exactly as the plugins' MIDI dialect does; a MIDI 2.0 input's (Windows MIDI Services,
// CoreMIDI's protocol 2.0 sources) as its own UMP. Where ioquay lists two views of one port (a
// MIDI 2.0 endpoint and the WinMM port Windows MIDI Services makes for it), the MIDI 2.0 one is
// listed and opened. Every port is opened unless the user turned it off; a port another app holds
// (WinMM without Windows MIDI Services is single-client) is listed as busy, with what to do.
#include <atomic>
#include <map>
#include <mutex>
#include <set>

#include "midi.h"
#include "ioquay_midi.h"
#include "platform.h"

namespace awva_app {

namespace {

class IoqMidiIn : public MidiIn {
public:
	~IoqMidiIn() override { stop(); }

	void start(Sink sink) override {
		sink_ = std::move(sink);
		for (auto& s : slot_) s = -1;
		started_ = ioq_midi_init("awva") == IOQ_OK;
		ioq_midi_set_sinks(nullptr, &IoqMidiIn::ump, this);
		refresh();
	}

	void stop() override {
		if (!started_) return;
		ioq_midi_set_sinks(nullptr, nullptr, nullptr); // (returns when no sink call runs)
		ioq_midi_close_all();
		std::lock_guard<std::mutex> g(m_);
		for (auto& s : slot_) s = -1;
		listed_.clear();
		started_ = false;
	}

	void refresh() override {
		if (!started_) return;
		ioq_midi_refresh();
		std::vector<ioq_midi_device> all;
		for (int i = 0; i < ioq_midi_count(); i++) {
			ioq_midi_device d{};
			if (ioq_midi_get(i, &d) == IOQ_OK && !d.is_virtual) all.push_back(d);
		}
		// one view of each port: a MIDI 2.0 endpoint stands for the MIDI 1.0 ports linked to it
		std::set<std::string> ump_links;
		for (const ioq_midi_device& d : all)
			if (d.protocol == 2 && d.link[0]) ump_links.insert(d.link);
		std::vector<MidiPort> listed;
		for (const ioq_midi_device& d : all) {
			if (d.protocol == 1 && d.link[0] && ump_links.count(d.link)) continue;
			MidiPort p;
			p.name = d.name;
			p.enabled = !disabled_.count(p.name);
			if (!d.present) {
				ioq_midi_close(d.id); // (gone: forgotten)
				release(d.slot);
				continue;
			}
			if (!p.enabled) {
				if (d.open) ioq_midi_close(d.id);
				release(d.slot);
				p.state = "closed";
			} else if (d.open) {
				p.state = "open";
			} else if (!take(d.slot)) {
				p.state = "failed";
				p.message = "too many MIDI ports open";
			} else {
				const int32_t r = ioq_midi_open(d.id);
				if (r == IOQ_OK) {
					p.state = "open";
				} else {
					release(d.slot);
					if (r == IOQ_ERR_MIDI_IN_USE) {
						p.state = "busy";
						p.message = "another app has this port open; close it there (or install Windows MIDI Services, which lets apps share ports)";
					} else {
						p.state = "failed";
						p.message = "the port can't be opened (" + std::to_string(d.os_error ? d.os_error : r) + ")";
					}
				}
			}
			listed.push_back(p);
		}
		std::lock_guard<std::mutex> g(m_);
		listed_ = listed;
	}

	std::vector<MidiPort> ports() const override {
		std::lock_guard<std::mutex> g(m_);
		return listed_;
	}

private:
	// ioquay's slot (0..63) to one of this app's kSlots (the UI thread, while the input is closed)
	bool take(int ioq_slot) {
		if (ioq_slot < 0 || ioq_slot >= IOQ_MIDI_MAX) return false;
		if (slot_[ioq_slot] >= 0) return true;
		bool used[kSlots] = {};
		for (const auto& s : slot_)
			if (s >= 0) used[s] = true;
		for (int s = 0; s < kSlots; s++)
			if (!used[s]) {
				slot_[ioq_slot] = s;
				return true;
			}
		return false;
	}
	void release(int ioq_slot) {
		if (ioq_slot >= 0 && ioq_slot < IOQ_MIDI_MAX) slot_[ioq_slot] = -1;
	}

	// the MIDI driver's thread: each UMP packet to the sink, with its input's slot and time
	static int32_t ump(void* user, const uint32_t* words, int32_t n) {
		IoqMidiIn* self = static_cast<IoqMidiIn*>(user);
		int32_t from = -1;
		int64_t t_us = 0;
		if (!ioq_midi_current(&from, &t_us) || from < 0 || from >= IOQ_MIDI_MAX) return 0;
		const int slot = self->slot_[from];
		if (slot < 0) return 0;
		const uint64_t ns = static_cast<uint64_t>(t_us) * 1000u;
		for (int32_t i = 0; i < n;) {
			const int len = ump_words(words[i]);
			if (i + len > n) break;
			self->sink_(slot, words + i, len, ns);
			i += len;
		}
		return n;
	}

	Sink sink_;
	bool started_ = false;
	std::atomic<int> slot_[IOQ_MIDI_MAX];
	mutable std::mutex m_;
	std::vector<MidiPort> listed_;
};

} // namespace

std::unique_ptr<MidiIn> make_midi_in() { return std::make_unique<IoqMidiIn>(); }

} // namespace awva_app
