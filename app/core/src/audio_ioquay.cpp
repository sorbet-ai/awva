// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// Audio out on ioquay (third_party/ioquay: WASAPI, CoreAudio, ALSA): one output stream on the
// output chosen (AudioConfig::device; one that isn't there plays the default, info().missing) or the
// system's default (followed when it changes).
//   shared (the default): the system mixer's rate and format; one period queued ahead of the mixer
//     (WASAPI: the smallest IAudioClient3 period of at least 128 frames), so the latency is the
//     period and what the driver reports.
//   exclusive (on request): the device's own buffer, the size asked for (at least its smallest); the
//     Windows volume applied by ioquay as the mixer would. A device whose volume can't be read,
//     that another app holds, or that ioquay's Bluetooth policy keeps shared plays shared, and
//     the message says why. A Bluetooth endpoint's buffer starts at its default period and doubles
//     on its glitches (what it learned: AudioInfo::learned, kept by the app per endpoint).
// The glitches (late wake-ups, slow renders, stalls, failures) are ioquay's; a storm of them opens
// the stream again; a device that fails or goes away leaves the stream running in real time
// without it. The null sink is a ioquay null device (no device: the callback in real time), or,
// for tests, a fake endpoint (AudioConfig::simulate_*) with the same policy on a schedule.
#include <algorithm>
#include <cmath>
#include <cstring>
#include <mutex>
#include <vector>

#include "audio.h"
#include "awva_app/awva_app.h"
#include "ioquay.h"
#include "platform.h"

namespace awva_app {

namespace {

const char* bus_name(int b) { return b == IOQ_BUS_BLUETOOTH ? "bluetooth" : (b == IOQ_BUS_USB ? "usb" : "other"); }
int bus_from_name(const std::string& s) { return s == "bluetooth" ? IOQ_BUS_BLUETOOTH : (s == "usb" ? IOQ_BUS_USB : IOQ_BUS_UNKNOWN); }

const char* backend_name() {
#if defined(_WIN32)
	return "WASAPI";
#elif defined(__APPLE__)
	return "CoreAudio";
#else
	return "ALSA";
#endif
}

// ioquay, once for the process: the system backend for a device (null and fake streams run beside
// it), else the null backend (a process with the null sink only, tests: no audio system touched)
bool ioq_ready(bool device) {
	static std::mutex m;
	std::lock_guard<std::mutex> g(m);
	const int b = ioq_backend();
	if (b < 0) return ioq_init(device ? IOQ_BACKEND_SYSTEM : IOQ_BACKEND_NULL) == IOQ_OK;
	return !device || b == IOQ_BACKEND_SYSTEM;
}

class IoqAudio : public AudioOut {
public:
	IoqAudio(bool null_sink, int rate) : null_(null_sink), rate_(rate) {}
	~IoqAudio() override { stop(); }

	bool start(AudioCallback* cb) override {
		stop();
		cb_ = cb;
		if (!ioq_ready(!null_)) {
			std::lock_guard<std::mutex> g(m_);
			info_ = AudioInfo{};
			info_.backend = backend_name();
			info_.state = AWVA_AUDIO_FAILED;
			info_.message = "the audio system can't be started";
			return false;
		}
		ioq_stream_config c{};
		c.channels = 2;
		std::string id, name;
		bool missing = false;
		fake_ = null_ && (!config_.simulate_bus.empty() || !config_.simulate_devices.empty());
		if (null_) {
			c.rate = rate_;
			c.period = config_.frames;
			if (fake_) {
				// the fake endpoint: the one chosen from the fake list (or its first), else "fake-endpoint"
				id = "fake-endpoint";
				int bus = bus_from_name(config_.simulate_bus);
				if (!config_.simulate_devices.empty()) {
					const OutputDevice* d = &config_.simulate_devices.front();
					missing = !config_.device.empty();
					for (const OutputDevice& x : config_.simulate_devices)
						if (!config_.device.empty() && x.id == config_.device) d = &x, missing = false;
					id = d->id;
					name = d->name;
					bus = bus_from_name(d->bus);
				}
				c.fake = 1;
				c.fake_bus = bus;
				c.fake_wake_us = static_cast<int32_t>(std::llround(config_.simulate_wake_ms * 1000));
				c.exclusive = config_.exclusive ? 1 : 0;
				std::snprintf(c.device, sizeof c.device, "%s", id.c_str());
			} else {
				c.null_device = 1;
				if (c.period <= 0) c.period = 256;
			}
			if (!std::isnan(config_.simulate_db)) {
				c.test_volume_on = 1;
				c.test_volume = config_.simulate_db >= 0 ? 1.0f : std::pow(10.0f, config_.simulate_db / 20.0f);
			}
		} else {
			// the output chosen when it is there, else the default; the endpoint the policy is about
			ioq_enumerate();
			ioq_device d{};
			bool found = false, have_default = false;
			ioq_device def{};
			for (int i = 0; i < ioq_device_count(0); i++) {
				if (ioq_device_get(0, i, &d) != IOQ_OK) continue;
				if (!config_.device.empty() && config_.device == d.id) found = true, id = d.id;
				if (d.is_default) def = d, have_default = true;
			}
			missing = !config_.device.empty() && !found;
			if (found) std::snprintf(c.device, sizeof c.device, "%s", id.c_str());
			else if (have_default) id = def.id;
			c.exclusive = config_.exclusive ? 1 : 0;
			c.period = config_.exclusive ? config_.frames : 128; // (shared: the smallest engine period of at least 128 frames)
			c.shared_queue = 1;                                  // (one period ahead of the mixer)
			c.reopen_on_storm = 1;
			c.keep_running = 1;
			c.whole_buffers = 1;
		}
		const auto learned = config_.learned.find(id);
		c.learned = learned == config_.learned.end() ? 0 : learned->second;
		{
			std::lock_guard<std::mutex> g(m_);
			missing_ = missing;
			name_ = name;
			glitch_seq_ = 0;
		}
		ioq_callbacks callbacks{&IoqAudio::fill, &IoqAudio::post, nullptr, this};
		s_ = ioq_stream_open(&c, &callbacks);
		if (s_) {
			ioq_event ev[64];
			for (int n; (n = ioq_events(glitch_seq_, ev, 64)) > 0;) glitch_seq_ = ev[n - 1].seq; // (from now on)
		}
		return s_ != nullptr;
	}

	void stop() override {
		if (!s_) return;
		ioq_stream_status st{};
		ioq_stream_status_get(s_, &st);
		glitches_base_ += st.glitches;
		recoveries_base_ += st.recoveries;
		ioq_stream_close(s_);
		s_ = nullptr;
	}

	AudioInfo info() const override {
		std::lock_guard<std::mutex> g(m_);
		if (!s_) return info_;
		ioq_stream_status st{};
		ioq_stream_status_get(s_, &st);
		AudioInfo i;
		i.backend = null_ ? "null" : backend_name();
		i.missing = missing_;
		i.rate = st.rate > 0 ? st.rate : rate_;
		i.period = st.period;
		i.buffer = null_ ? st.period : st.buffer;
		i.stream_ms = null_ ? -1.0f : static_cast<float>(st.stream_latency_us / 1000.0);
		i.glitches = glitches_base_ + st.glitches;
		i.recoveries = recoveries_base_ + st.recoveries;
		if (null_ && !fake_) {
			i.device = "no audio device";
			i.mode = "null";
			i.state = AWVA_AUDIO_NULL;
		} else {
			i.device = !name_.empty() ? name_ : st.device_name;
			i.mode = st.exclusive ? "exclusive" : "shared";
			i.state = null_ ? AWVA_AUDIO_NULL : (st.state == IOQ_STREAM_RUNNING ? AWVA_AUDIO_RUNNING : AWVA_AUDIO_FAILED);
			i.endpoint = st.device_id;
			i.bus = bus_name(st.bus);
			i.learned = st.learned;
#if defined(_WIN32)
			i.exclusive_available = true;
#else
			i.exclusive_available = fake_;
#endif
			i.message = message(st);
		}
		if (st.exclusive || (null_ && !std::isnan(config_.simulate_db))) i.volume = st.volume;
		return i;
	}

	int probe_rate() override {
		if (null_) return rate_;
		if (!ioq_ready(true)) return 0;
		ioq_enumerate();
		// the output chosen when it is there, else the default
		ioq_device d{}, chosen{}, def{};
		bool have_chosen = false, have_default = false;
		for (int i = 0; i < ioq_device_count(0); i++) {
			if (ioq_device_get(0, i, &d) != IOQ_OK) continue;
			if (!config_.device.empty() && config_.device == d.id) chosen = d, have_chosen = true;
			if (d.is_default) def = d, have_default = true;
		}
		if (!have_chosen && !have_default) return 0;
		const ioq_device& pick = have_chosen ? chosen : def;
		const auto learned = config_.learned.find(pick.id);
		const bool shared_only = learned != config_.learned.end() && learned->second < 0;
		const int r = config_.exclusive && !shared_only && pick.exclusive_rate > 0 ? pick.exclusive_rate : pick.shared_rate;
		return r > 0 ? r : pick.native_rate;
	}

	std::vector<OutputDevice> devices() override {
		std::vector<OutputDevice> v;
		if (null_) {
			v = config_.simulate_devices;
			for (size_t k = 0; k < v.size(); k++) v[k].is_default = k == 0;
			return v;
		}
		if (!ioq_ready(true)) return v;
		ioq_enumerate();
		ioq_device d{};
		for (int i = 0; i < ioq_device_count(0); i++)
			if (ioq_device_get(0, i, &d) == IOQ_OK) v.push_back({d.id, d.name, bus_name(d.bus), d.is_default != 0});
		return v;
	}

	bool take_default_changed() override { return !null_ && ioq_backend() == IOQ_BACKEND_SYSTEM && ioq_default_changed(); }
	bool take_devices_changed() override { return !null_ && ioq_backend() == IOQ_BACKEND_SYSTEM && ioq_devices_changed(); }

	// the glitches since the last call: ioquay's events of this stream
	int take_glitches(Glitch* out, int max) override {
		if (!s_) return 0;
		const int me = ioq_stream_number(s_);
		ioq_event ev[64];
		int k = 0, n;
		while (k < max && (n = ioq_events(glitch_seq_, ev, 64)) > 0) {
			for (int j = 0; j < n; j++) {
				glitch_seq_ = ev[j].seq;
				if (ev[j].stream != me || k >= max) continue;
				Glitch g{static_cast<uint64_t>(ev[j].t_us) * 1000u, 0, 0, 0, 0};
				switch (ev[j].type) {
				case IOQ_EV_LATE: g.kind = 1, g.dt_us = ev[j].a; break;
				case IOQ_EV_SLOW: g.kind = 2, g.render_us = ev[j].a; break;
				case IOQ_EV_STALL: g.kind = 3, g.dt_us = ev[j].a; break;
				case IOQ_EV_FAILED: g.kind = 4; break;
				default: continue;
				}
				out[k++] = g;
			}
		}
		return k;
	}

private:
	static std::string message(const ioq_stream_status& st) {
		if (st.state == IOQ_STREAM_FAILED)
			return st.error == IOQ_ERR_LOST ? "the audio device went away"
			                                : (st.error == IOQ_ERR_NOT_FOUND ? "no audio output device" : "the audio device refused the stream (" + std::to_string(st.os_result) + ")");
		if (st.note == IOQ_NOTE_BT_SHARED)
			return "Bluetooth output: exclusive mode glitched" + (st.tried > 0 ? " up to " + std::to_string(st.tried) + " frames" : std::string()) + ", playing shared";
		if (st.excl_result == IOQ_EXCL_NO_VOLUME) return "the Windows volume can't be read: playing shared";
		if (st.excl_result == IOQ_EXCL_BUSY) return "exclusive mode refused (another app holds the device): playing shared";
		if (st.excl_result != IOQ_EXCL_NONE && st.excl_result != IOQ_EXCL_POLICY && st.excl_result != IOQ_EXCL_NA)
			return "exclusive mode refused (" + std::to_string(st.excl_result) + "): playing shared";
		return {};
	}

	// the device thread: the engine renders into l and r, interleaved into the device's buffer (its
	// other channels silent)
	static void fill(void* user, float* data, const ioq_block* b) {
		IoqAudio* self = static_cast<IoqAudio*>(user);
		const int ch = b->channels;
		const uint64_t t = now_ns();
		for (int32_t done = 0; done < b->frames;) {
			const uint32_t n = static_cast<uint32_t>(std::min<int32_t>(b->frames - done, static_cast<int32_t>(AudioCallback::kMaxFrames)));
			self->cb_->render(self->l_, self->r_, n, t);
			float* o = data + static_cast<size_t>(done) * ch;
			if (ch == 2) {
				for (uint32_t i = 0; i < n; i++) o[2 * i] = self->l_[i], o[2 * i + 1] = self->r_[i];
			} else {
				for (uint32_t i = 0; i < n; i++)
					for (int c = 0; c < ch; c++) o[i * ch + c] = c == 0 ? self->l_[i] : (c == 1 ? self->r_[i] : 0.0f);
			}
			done += static_cast<int32_t>(n);
		}
	}

	// the exact samples the device gets (after ioquay's volume stage)
	static void post(void* user, const float* data, const ioq_block* b) {
		IoqAudio* self = static_cast<IoqAudio*>(user);
		const int ch = b->channels;
		for (int32_t done = 0; done < b->frames;) {
			const uint32_t n = static_cast<uint32_t>(std::min<int32_t>(b->frames - done, static_cast<int32_t>(AudioCallback::kMaxFrames)));
			const float* x = data + static_cast<size_t>(done) * ch;
			for (uint32_t i = 0; i < n; i++) self->tl_[i] = x[i * ch], self->tr_[i] = ch > 1 ? x[i * ch + 1] : x[i * ch];
			self->cb_->tap(self->tl_, self->tr_, n);
			done += static_cast<int32_t>(n);
		}
	}

	const bool null_;
	const int rate_;
	bool fake_ = false;
	AudioCallback* cb_ = nullptr;
	ioq_stream* s_ = nullptr;
	mutable std::mutex m_;
	AudioInfo info_;
	bool missing_ = false;
	std::string name_;
	uint32_t glitch_seq_ = 0, glitches_base_ = 0, recoveries_base_ = 0;
	float l_[AudioCallback::kMaxFrames], r_[AudioCallback::kMaxFrames], tl_[AudioCallback::kMaxFrames], tr_[AudioCallback::kMaxFrames];
};

} // namespace

std::unique_ptr<AudioOut> make_null_audio(int rate) { return std::make_unique<IoqAudio>(true, rate); }
std::unique_ptr<AudioOut> make_device_audio() { return std::make_unique<IoqAudio>(false, 48000); }

} // namespace awva_app
