// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// What the default output device offers, asked without opening a stream (ioquay's enumeration:
// nothing plays, the device isn't taken): its bus and USB IDs, its native format, the shared and
// exclusive rates, its smallest and default periods. For awva_app_cli devices (with every output
// endpoint, outputs_json()).
#include <string>

#include "audio.h"
#include "json.h"
#include "ioquay.h"

namespace awva_app {

namespace {

const char* bus_text(int b) {
	static const char* n[] = {"unknown", "usb", "bluetooth", "builtin", "hdmi", "virtual", "thunderbolt", "pci"};
	return b >= 0 && b < 8 ? n[b] : "unknown";
}

} // namespace

std::string query_output_json() {
	make_device_audio()->devices(); // (ioquay up, the list fresh)
	ioq_device d{};
	for (int i = 0; i < ioq_device_count(0); i++) {
		if (ioq_device_get(0, i, &d) != IOQ_OK || !d.is_default) continue;
		std::string s = "{\"name\":" + jstr(d.name) + ",\"id\":" + jstr(d.id) + ",\"bus\":" + jstr(bus_text(d.bus));
		if (d.usb_vid) s += ",\"usb_vid\":" + std::to_string(d.usb_vid) + ",\"usb_pid\":" + std::to_string(d.usb_pid);
		s += ",\"shared_rate\":" + std::to_string(d.shared_rate) + ",\"exclusive_rate\":" + std::to_string(d.exclusive_rate) +
		    ",\"native_bits\":" + std::to_string(d.native_bits) + ",\"native_channels\":" + std::to_string(d.native_channels) +
		    ",\"period_min_frames\":" + std::to_string(d.period_min) + ",\"period_default_frames\":" + std::to_string(d.period_default) + "}";
		return s;
	}
	return "{\"error\":\"no default output\"}";
}

std::string outputs_json() {
	std::string s = "[";
	for (const OutputDevice& d : make_device_audio()->devices())
		s += std::string(s.size() > 1 ? "," : "") + "{\"id\":" + jstr(d.id) + ",\"name\":" + jstr(d.name) + ",\"bus\":" + jstr(d.bus) +
		    ",\"default\":" + (d.is_default ? "true" : "false") + "}";
	return s + "]";
}

} // namespace awva_app
