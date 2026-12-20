// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The engine package (nsc/package.h, docs/packages.md): the golden vectors (tests/packages/, written
// by the Rust crate awva-package, which reads them too: package.h and the crate give the same
// verdicts in the same words), and the packages the packager (awva-package) writes from this
// build: a component's (its library as this PC's image, its preset files, the manifest) and a
// presets-only one, read back with package.h's own checks. A program of its own (nsc_package_tests).
#define DOCTEST_CONFIG_IMPLEMENT_WITH_MAIN
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <initializer_list>
#include <iterator>
#include <sstream>
#include <string>
#include <vector>

#include "doctest/doctest.h"
#include "nsc/package.h"

TEST_CASE("package: a relocation must hold a whole word inside the image, near 4 GB too") {
	const auto ok = [](std::initializer_list<uint32_t> offsets, uint32_t image_size) {
		std::vector<uint8_t> b;
		for (uint32_t o : offsets)
			for (int k = 0; k < 4; k++) b.push_back(static_cast<uint8_t>(o >> (8 * k)));
		nscpkg::Reason why;
		return nscpkg::check_relocs(b.data(), static_cast<uint32_t>(offsets.size()), image_size, why);
	};
	CHECK(ok({0, 60}, 64));
	CHECK_FALSE(ok({64}, 64));
	CHECK_FALSE(ok({0}, 2));
	CHECK_FALSE(ok({0, 2}, 64));
	CHECK_FALSE(ok({8, 4}, 64));
	CHECK_FALSE(ok({0xfffffffcu}, 64)); // (o + 4 wraps to 0: was taken, and never applied)
	CHECK_FALSE(ok({0, 0xfffffffcu}, 64));
}

namespace {
// a Thumb-2 MOVW (T3) or MOVT (T1) of register 0 with the immediate v, as its two halfwords
void put_movw_movt(std::vector<uint8_t>& image, uint32_t at, bool movt, uint32_t v) {
	const uint16_t h1 = static_cast<uint16_t>((movt ? 0xF2C0u : 0xF240u) | ((v >> 1) & 0x0400u) | ((v >> 12) & 0xFu));
	const uint16_t h2 = static_cast<uint16_t>(((v << 4) & 0x7000u) | (v & 0xFFu));
	for (int k = 0; k < 2; k++) image[at + k] = static_cast<uint8_t>(h1 >> (8 * k)), image[at + 2 + k] = static_cast<uint8_t>(h2 >> (8 * k));
}
uint32_t imm_of(const uint8_t* p) {
	const uint32_t h1 = p[0] | p[1] << 8, h2 = p[2] | p[3] << 8;
	return (h1 & 0xFu) << 12 | ((h1 >> 10) & 1u) << 11 | ((h2 >> 12) & 7u) << 8 | (h2 & 0xFFu);
}
std::vector<uint8_t> words(std::initializer_list<uint32_t> w) {
	std::vector<uint8_t> b;
	for (uint32_t x : w)
		for (int k = 0; k < 4; k++) b.push_back(static_cast<uint8_t>(x >> (8 * k)));
	return b;
}
} // namespace

TEST_CASE("package: MOVW/MOVT relocations take the halves of the address plus the base, a halfword in either flash word") {
	// a MOVW across the first 32-byte flash word's end, its MOVT and an address word after it (each
	// of the address 0x30, inside the image), and a base whose low half carries into the high one
	std::vector<uint8_t> image(64, 0);
	const uint32_t addr = 0x30, base = 0x2001FFF0u, mw = nscpkg::RELOC_MOVW << 30, mt = nscpkg::RELOC_MOVT << 30;
	put_movw_movt(image, 30, false, addr & 0xFFFFu);
	put_movw_movt(image, 36, true, addr >> 16);
	image[40] = 0x30; // (the word at 40 holds 0x30)
	const std::vector<uint8_t> r = words({30 | mw, addr, 36 | mt, addr, 40});
	nscpkg::Reason why;
	REQUIRE_MESSAGE(nscpkg::check_relocs(r.data(), 5, 64, why), why.text);
	std::vector<uint8_t> out(64);
	uint32_t next = 0;
	for (uint32_t at = 0; at < 64; at += 32) nscpkg::relocate(out.data() + at, image.data() + at, at, 32, r.data(), 5, next, base);
	CHECK(next == 5);
	const uint32_t want = addr + base;
	CHECK(imm_of(&out[30]) == (want & 0xFFFFu));
	CHECK(imm_of(&out[36]) == (want >> 16));
	CHECK(nscpkg::rd32(&out[40]) == want);
	CHECK((out[31] & 0xF2) == 0xF2); // (the opcodes kept: MOVW's first halfword is 0xF24x)
	CHECK(out[33] == 0x00);          // (and the register, r0)
	// refused: a MOVW at an odd place, an address word at a halfword, an address beyond the image,
	// an entry without its address, an unknown kind, places that overlap (each patches 4 bytes)
	CHECK_FALSE(nscpkg::check_relocs(words({31 | mw, addr}).data(), 2, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30 | mw, addr, 32 | mt, addr}).data(), 4, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30 | mw, addr, 32}).data(), 3, 64, why));
	CHECK(nscpkg::check_relocs(words({30 | mw, addr, 34 | mt, addr}).data(), 4, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30}).data(), 1, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30 | mw, 65}).data(), 2, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30 | mw}).data(), 1, 64, why));
	CHECK_FALSE(nscpkg::check_relocs(words({30 | 3u << 30, addr}).data(), 2, 64, why));
}

namespace {

std::vector<uint8_t> vector_file(const std::string& name) {
	std::ifstream f(std::string(NSC_PACKAGE_VECTORS) + "/" + name, std::ios::binary);
	REQUIRE_MESSAGE(f.good(), name);
	return std::vector<uint8_t>(std::istreambuf_iterator<char>(f), {});
}

// the vectors' targets (rust/awva-package/src/vectors.rs): an embedded host's, and a PC's
const nscpkg::Target kVectorBoard = {"armv7em-fpv5-d16-softfp", "armv7em", "fpv5-d16", "softfp", 24 * 1024, 100 * 1024, 160 * 1024, 4096, 10, 128};
const nscpkg::Target kVectorPC = {"x86_64-linux", "x86_64-linux", "", "", 0xffffffffu, 0xffffffffu, 0xffffffffu, 0, 1, 0xffffffffu};

std::string verdict(bool ok, const nscpkg::Reason& why) { return ok ? "ok" : why.text; }

} // namespace

TEST_CASE("package: the golden vectors get the crate's verdicts, word for word (tests/packages/vectors.txt)") {
	std::ifstream f(std::string(NSC_PACKAGE_VECTORS) + "/vectors.txt");
	REQUIRE(f.good());
	int checked = 0;
	for (std::string line; std::getline(f, line);) {
		if (line.empty() || line[0] == '#') continue;
		std::vector<std::string> w;
		std::stringstream ss(line);
		for (std::string x; std::getline(ss, x, '\t');) w.push_back(x);
		REQUIRE(w.size() >= 3);
		INFO(line);
		const std::vector<uint8_t> b = vector_file(w[1]);
		nscpkg::Reason why;
		if (w[0] == "package") {
			CHECK(verdict(nscpkg::check_package(b.data(), b.size(), static_cast<uint32_t>(b.size()), why), why) == w[2]);
			checked++;
			continue;
		}
		REQUIRE(w.size() >= 4);
		const nscpkg::Target& t = w[2] == "board" ? kVectorBoard : kVectorPC;
		nscpkg::Section s;
		if (nscpkg::find_section(b.data(), nscpkg::KIND_IMAGE, t.tag, &s) < 0) {
			CHECK(w[3] == "no section");
			checked++;
			continue;
		}
		nscpkg::ModuleHeader m;
		std::memcpy(&m, b.data() + s.offset, sizeof m);
		const uint8_t* relocs = b.data() + s.offset + sizeof m;
		if (w[0] == "module") CHECK(verdict(nscpkg::check_module(m, s.size, t, why), why) == w[3]);
		else if (w[0] == "relocs") CHECK(verdict(nscpkg::check_relocs(relocs, m.reloc_count, m.image_size, why), why) == w[3]);
		else {
			REQUIRE(w[0] == "relocated");
			REQUIRE(w.size() == 5);
			const uint32_t base = static_cast<uint32_t>(std::stoul(w[3], nullptr, 16));
			const uint8_t* src = relocs + 4 * m.reloc_count;
			std::vector<uint8_t> out(m.image_size);
			uint32_t next = 0;
			for (uint32_t at = 0; at < m.image_size; at += 32)
				nscpkg::relocate(out.data() + at, src + at, at, std::min<uint32_t>(32, m.image_size - at), relocs, m.reloc_count, next, base);
			char crc[16];
			std::snprintf(crc, sizeof crc, "%08x", nscpkg::crc32(0, out.data(), out.size()));
			CHECK(std::string(crc) == w[4]);
		}
		checked++;
	}
	CHECK(checked > 40);
}

#ifdef NSC_TEST_PACKAGES // (the packages the packager writes from this build)

namespace {

std::vector<uint8_t> read_file(const std::filesystem::path& p) {
	std::ifstream f(p, std::ios::binary);
	REQUIRE_MESSAGE(f.good(), p.string());
	return std::vector<uint8_t>(std::istreambuf_iterator<char>(f), {});
}

std::vector<nscpkg::Section> sections(const std::vector<uint8_t>& b) {
	std::vector<nscpkg::Section> out(nscpkg::rd32(b.data() + offsetof(nscpkg::PackageHeader, n_sections)));
	for (size_t i = 0; i < out.size(); i++) std::memcpy(&out[i], b.data() + 64 + 48 * i, sizeof out[i]);
	return out;
}

std::string text_of(const std::vector<uint8_t>& b, const nscpkg::Section& s) {
	return std::string(reinterpret_cast<const char*>(b.data() + s.offset), s.size);
}

size_t preset_files(const char* engine) {
	size_t n = 0;
	for (const auto& f : std::filesystem::directory_iterator(std::string(AWVA_PRESETS_DIR) + "/" + engine))
		n += f.path().string().size() > 12 && f.path().string().ends_with(".preset.json");
	return n;
}

// this PC, with room for any engine (the checks of the regions and the stack are an embedded host's)
constexpr nscpkg::Target kPC = {NSC_PACKAGE_TAG, NSC_PACKAGE_TAG, "", "", 1u << 30, 1u << 30, 1u << 30, 0, 1, 0xffffffffu};

} // namespace

TEST_CASE("package: a component's package is its library as this PC's image, its presets and a manifest") {
	const std::vector<uint8_t> b = read_file(std::string(NSC_TEST_PACKAGES) + "/va.awvapkg");
	nscpkg::Reason why;
	REQUIRE_MESSAGE(nscpkg::check_package(b.data(), b.size(), static_cast<uint32_t>(b.size()), why), why.text);
	const std::vector<nscpkg::Section> s = sections(b);
	REQUIRE(!s.empty());
	for (const nscpkg::Section& x : s) CHECK(nscpkg::crc32(0, b.data() + x.offset, x.size) == x.crc);
	// the manifest first: the package's own fields and the engine's
	CHECK(s[0].kind == nscpkg::KIND_MANIFEST);
	const std::string m = text_of(b, s[0]);
	CHECK(m.find("\"format\": \"awva-package/2\"") != std::string::npos);
	CHECK(m.find("\"label\": \"va, a test package\"") != std::string::npos);
	CHECK(m.find("\"id\": \"va\"") != std::string::npos);
	// built with the MIDI tables every host of a package takes (AWVA_PACKAGE_MIDI)
	CHECK(m.find("\"max_events\": 256,") != std::string::npos);
	CHECK(m.find("\"max_note_ids\": 16,") != std::string::npos);
	CHECK(m.find(std::string("\"images\": [\n    \"") + NSC_PACKAGE_TAG + "\"\n  ]") != std::string::npos);
	// this PC's image: its module header passes, and its image is the library, byte for byte
	nscpkg::Section img;
	REQUIRE(nscpkg::find_section(b.data(), nscpkg::KIND_IMAGE, NSC_PACKAGE_TAG, &img) >= 0);
	nscpkg::ModuleHeader h;
	std::memcpy(&h, b.data() + img.offset, sizeof h);
	REQUIRE_MESSAGE(nscpkg::check_module(h, img.size, kPC, why), why.text);
	CHECK(std::string(h.id) == "va");
	CHECK(h.abi == NSC_ABI);
	CHECK(h.reloc_count == 0);
	CHECK(nscpkg::crc32(0, b.data() + img.offset + sizeof h, img.size - sizeof h) == h.payload_crc);
	const std::vector<uint8_t> lib = read_file(std::string(NSC_PACKAGE_LIBS) + "/va" + NSC_COMPONENT_SUFFIX);
	CHECK(h.image_size == lib.size());
	CHECK(std::memcmp(b.data() + img.offset + sizeof h, lib.data(), lib.size()) == 0);
	// no image for another target
	CHECK(nscpkg::find_section(b.data(), nscpkg::KIND_IMAGE, "armv7em-fpv5-d16-softfp", nullptr) < 0);
	// the engine's preset files, in name order
	std::vector<std::string> tags;
	for (const nscpkg::Section& x : s)
		if (x.kind == nscpkg::KIND_PRESET) tags.emplace_back(x.tag);
	CHECK(tags.size() == preset_files("va"));
	CHECK(std::is_sorted(tags.begin(), tags.end()));
	CHECK(tags.front() == "00-classic");
}

TEST_CASE("package: a presets-only package has a manifest and presets, no image") {
	const std::vector<uint8_t> b = read_file(std::string(NSC_TEST_PACKAGES) + "/bowed_presets.awvapkg");
	nscpkg::Reason why;
	REQUIRE_MESSAGE(nscpkg::check_package(b.data(), b.size(), static_cast<uint32_t>(b.size()), why), why.text);
	const std::vector<nscpkg::Section> s = sections(b);
	const std::string m = text_of(b, s[0]);
	CHECK(m.find("\"id\": \"bowed\"") != std::string::npos);
	CHECK(m.find("\"images\": []") != std::string::npos);
	CHECK(nscpkg::find_section(b.data(), nscpkg::KIND_IMAGE, nullptr, nullptr) < 0);
	CHECK(s.size() == 1 + preset_files("bowed"));
}

TEST_CASE("package: a byte changed is refused by the crcs, with the words every host uses") {
	const std::vector<uint8_t> good = read_file(std::string(NSC_TEST_PACKAGES) + "/va.awvapkg");
	const auto refused = [&](size_t at) {
		std::vector<uint8_t> b = good;
		b[at] ^= 1;
		nscpkg::Reason why;
		CHECK_FALSE(nscpkg::check_package(b.data(), b.size(), static_cast<uint32_t>(b.size()), why));
		return std::string(why.text);
	};
	CHECK(refused(0) == "not a package");
	CHECK(refused(13) == "package header crc");
	CHECK(refused(64 + 40) == "section table crc");
	nscpkg::Reason why;
	CHECK_FALSE(nscpkg::check_package(good.data(), good.size(), static_cast<uint32_t>(good.size()) + 4, why));
	CHECK(std::string(why.text).rfind("package size ", 0) == 0);
}

#endif // NSC_TEST_PACKAGES
