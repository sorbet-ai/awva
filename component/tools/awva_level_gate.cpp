// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// awva_level_gate <reference library> <candidate library> <phrases dir>...: the level gate of an
// engine's port (docs/rust.md): the two components of one engine (the C++ one before the port, the
// Rust one after it) played the same way - every preset on every scripted performance
// (tools/harness) and on every MIDI phrase (*.ump in the given directories; every block and 500 Hz,
// polyphonic and mono, through the SDK's MIDI side) - and their outputs compared. The candidate
// passes when, in every render, every sample is finite and within awva's bound (|x| <= 8), its true
// peak (4x oversampled, as the app's limiter measures it) is at most the reference's + 0.1 dB, and
// its RMS within +-0.5 dB of the reference's. Prints each render's numbers (the largest sample
// difference too) and exits 1 when one fails: then the port is stopped, never "close enough".
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <memory>
#include <string>
#include <vector>

#include "awva_sdk/performance.h"
#include "nsc/load.h"

namespace {

namespace sdk = awva::sdk;
constexpr int SR = 48000, NV = 10;
// awva's bound of a playing engine's samples (sdk/tests/contract.h PEAK_PLAYING: every voice at full
// pressure; the target renders' too, tools/target_render/run.cmake)
constexpr double BOUND = 8.0, PEAK_DB = 0.1, RMS_DB = 0.5;

// the true peak: the samples and three interpolated points between each two (the app's 4x
// interpolator, app/core/src/safety.rs: a Kaiser-windowed sinc, 8 taps a phase)
double true_peak(const std::vector<float>& x) {
	static constexpr float fir[3][8] = {
	    {-0.0094f, 0.0418f, -0.1308f, 0.9067f, 0.2363f, -0.0644f, 0.0186f, -0.0040f},
	    {-0.0120f, 0.0598f, -0.1781f, 0.6303f, 0.6303f, -0.1781f, 0.0598f, -0.0120f},
	    {-0.0040f, 0.0186f, -0.0644f, 0.2363f, 0.9067f, -0.1308f, 0.0418f, -0.0094f},
	};
	double peak = 0.0;
	const long n = static_cast<long>(x.size());
	for (long i = 0; i < n; i++) {
		peak = (std::max)(peak, static_cast<double>(std::fabs(x[static_cast<size_t>(i)])));
		for (const auto& ph : fir) {
			double s = 0.0;
			for (int k = 0; k < 8; k++) {
				const long j = i - 3 + k;
				if (j >= 0 && j < n) s += static_cast<double>(ph[k]) * x[static_cast<size_t>(j)];
			}
			peak = (std::max)(peak, std::fabs(s));
		}
	}
	return peak;
}

double rms(const std::vector<float>& x) {
	double e = 0.0;
	for (float v : x) e += static_cast<double>(v) * v;
	return x.empty() ? 0.0 : std::sqrt(e / static_cast<double>(x.size()));
}

double db(double a, double b) { return a > 0.0 && b > 0.0 ? 20.0 * std::log10(a / b) : (a == b ? 0.0 : INFINITY); }

struct Instance {
	nsc_instance in{};
	const nsc_component* c;
	Instance(const nsc_component* comp, int preset) :
	    c(comp) {
		if (nsc_instance_new(c, &in) != 0) std::abort();
		const nsc_config cfg = {SR, 0, NV};
		if (c->init(in.state, in.stream, in.bulk, &cfg) != 0) std::abort();
		if (preset >= 0) c->set_preset(in.state, preset);
	}
	~Instance() { nsc_instance_free(&in); }
	Instance(const Instance&) = delete;
	Instance& operator=(const Instance&) = delete;
};

// one render of a component through a player (its controls to process_voices)
std::vector<float> render(const nsc_component* c, int preset, sdk::Player& p) {
	Instance e(c, preset);
	std::vector<awva::NoteControls> vc(NV, awva::note_at_rest);
	awva::InstrumentControls g = awva::instrument_at_rest;
	const int blocks = static_cast<int>(p.seconds() * SR / NSC_BLOCK);
	std::vector<float> out(static_cast<size_t>(blocks) * NSC_BLOCK);
	for (int b = 0; b < blocks; b++) {
		p.block(b, vc.data(), g);
		float* o[1] = {&out[static_cast<size_t>(b) * NSC_BLOCK]};
		c->process_voices(e.in.state, reinterpret_cast<const nsc_voice*>(vc.data()), reinterpret_cast<const nsc_globals*>(&g), o);
	}
	return out;
}

} // namespace

int main(int argc, char** argv) {
	if (argc < 3) {
		std::fprintf(stderr, "usage: awva_level_gate <reference library> <candidate library> [<phrases dir>...]\n");
		return 2;
	}
	nsc_library ref{}, cand{};
	if (nsc_load(argv[1], &ref) != 0 || nsc_load(argv[2], &cand) != 0) {
		std::fprintf(stderr, "awva_level_gate: cannot load %s or %s\n", argv[1], argv[2]);
		return 2;
	}
	const nsc_desc &rd = *ref.c->desc, &cd = *cand.c->desc;
	if (std::strcmp(rd.id, cd.id) != 0 || rd.num_presets != cd.num_presets) {
		std::fprintf(stderr, "awva_level_gate: %s (%d presets) and %s (%d presets) are not one engine\n", rd.id, rd.num_presets, cd.id, cd.num_presets);
		return 2;
	}
	std::vector<std::string> phrases;
	for (int i = 3; i < argc; i++)
		for (const auto& f : std::filesystem::recursive_directory_iterator(argv[i]))
			if (f.path().extension() == ".ump") phrases.push_back(f.path().string());
	std::sort(phrases.begin(), phrases.end());
	std::vector<int> presets;
	for (int p = 0; p < cd.num_presets; p++) presets.push_back(p);
	if (presets.empty()) presets.push_back(-1);
	const awva::voices::MonoStyle mono = awva::voices::MonoStyle::of(static_cast<awva::MonoFamily>(cd.mono));

	int failed = 0, n = 0;
	double worst_peak = -INFINITY, worst_rms = 0.0, worst_diff = 0.0;
	std::printf("%s: %s against %s\n%-52s %8s %9s %9s %10s %s\n", cd.id, argv[2], argv[1], "render", "peak", "peak dB", "rms dB", "max |d|", "");
	const auto gate = [&](const std::string& what, const std::vector<float>& a, const std::vector<float>& b) {
		bool finite = true;
		double diff = 0.0;
		for (size_t i = 0; i < b.size(); i++) {
			finite = finite && std::isfinite(b[i]) && std::fabs(b[i]) <= BOUND;
			diff = (std::max)(diff, std::fabs(static_cast<double>(b[i]) - a[i]));
		}
		const double tp = true_peak(b), dp = db(tp, true_peak(a)), dr = db(rms(b), rms(a));
		const bool ok = finite && dp <= PEAK_DB && std::fabs(dr) <= RMS_DB;
		std::printf("%-52s %8.4f %+9.4f %+9.4f %10.3g %s\n", what.c_str(), tp, dp, dr, diff, ok ? "" : (finite ? "FAIL" : "FAIL (non-finite or out of bounds)"));
		failed += !ok;
		n++;
		worst_peak = (std::max)(worst_peak, dp);
		worst_rms = (std::max)(worst_rms, std::fabs(dr));
		worst_diff = (std::max)(worst_diff, diff);
	};
	for (int p : presets) {
		const std::string pre = p >= 0 ? std::string(" preset ") + std::to_string(p) : std::string();
		for (const sdk::ScriptedPerformance* s : sdk::performances()) {
			std::string err;
			auto pa = sdk::scripted_player(s->name, NV, SR, &err), pb = sdk::scripted_player(s->name, NV, SR, &err);
			if (!pa || !pb) continue;
			gate(std::string("perf ") + s->name + pre, render(ref.c, p, *pa), render(cand.c, p, *pb));
		}
		for (const std::string& f : phrases)
			for (int hz : {0, 500})
				for (bool m : {false, true}) {
					std::string err;
					const sdk::HostConfig host{SR, hz, NV};
					auto pa = sdk::ump_player(f.c_str(), host, m ? &mono : nullptr, &err), pb = sdk::ump_player(f.c_str(), host, m ? &mono : nullptr, &err);
					if (!pa || !pb) {
						std::fprintf(stderr, "awva_level_gate: %s: %s\n", f.c_str(), err.c_str());
						return 2;
					}
					const std::string name = std::filesystem::path(f).filename().string() + (m ? " mono" : "") + (hz ? " 500 Hz" : "") + pre;
					gate(name, render(ref.c, p, *pa), render(cand.c, p, *pb));
				}
	}
	std::printf("%s: %d renders, %d failed; the largest true-peak change %+.4f dB (gate +%.1f), RMS change %.4f dB (gate %.1f), sample difference %.3g\n", cd.id, n,
	    failed, worst_peak, PEAK_DB, worst_rms, RMS_DB, worst_diff);
	nsc_unload(&ref);
	nsc_unload(&cand);
	return failed ? 1 : 0;
}
