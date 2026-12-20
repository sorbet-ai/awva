// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The MIDI-file proof's performance (tests/test_midi.h) as a Standard MIDI File, for awva_render --midi.
// Usage: make_test_midi out.mid
#include <cstdio>

#include "test_midi.h"

int main(int argc, char** argv) {
	if (argc != 2) {
		std::fprintf(stderr, "usage: make_test_midi out.mid\n");
		return 2;
	}
	const std::vector<test_midi::Message> msgs = test_midi::performance();
	const std::vector<uint8_t> file = test_midi::file(msgs);
	FILE* f = std::fopen(argv[1], "wb");
	const bool ok = f && std::fwrite(file.data(), 1, file.size(), f) == file.size();
	if (!f || std::fclose(f) != 0 || !ok) {
		std::fprintf(stderr, "make_test_midi: cannot write %s\n", argv[1]);
		return 2;
	}
	std::printf("make_test_midi: %zu messages, %zu bytes\n", msgs.size(), file.size());
	return 0;
}
