// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The engine package (.awvapkg, awva-package/2: docs/packages.md): the one file an awva engine
// ships in, for every host. The format, its checks and the relocator of an embedded host's module
// image; embedded hosts, virtual devices, apps and plugins read packages with this file, so all
// refuse the same things with the same words. Freestanding: no allocation, no I/O, no exceptions;
// every function works on bytes (an embedded host's loader includes it as it is).
//
// A package, little-endian, every offset from the start of the file:
//   package header (64 B)  'NSCP', format, the ABI, the schema hash, the section table's place
//   section table          n x 48 B: kind, tag, offset, size, crc32; offsets ascending, no overlap,
//                          no two sections of one kind and tag
//   sections               kind 1 the manifest (JSON, the first), kind 2 an image (tag: its target),
//                          kind 3 a preset file (tag: its name; awva-preset/1)
// An image section is a module header (256 B), then the relocation list (reloc_count uint32
// words: the places that hold an address, ascending; below), then the image. The relocations come
// first so an embedded host can stream the image into flash through the relocator 32 bytes at a time
// (a programmed flash word can't be patched later). On a PC the image is the DLL / dylib / so and
// there are no relocations (the OS loader relocates). The other hosts and the packager read and
// write packages with the Rust crate rust/awva-package (its wire format, src/format.rs, is this
// file function for function); tests/packages/ (the golden vectors) holds the two to the same
// verdicts in the same words.
#ifndef NSC_PACKAGE_H_
#define NSC_PACKAGE_H_

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "nsc/nsc.h"

namespace nscpkg {

constexpr uint32_t PACKAGE_MAGIC = 0x5043534eu; // "NSCP"
constexpr uint32_t MODULE_MAGIC = 0x4d43534eu;  // "NSCM"
constexpr uint16_t FORMAT = 1;
constexpr uint32_t MAX_SECTIONS = 32;
constexpr uint32_t MAX_RELOCS = 4096; // an embedded host buffers the list before the image
enum Kind : uint32_t { KIND_MANIFEST = 1,
	KIND_IMAGE = 2,
	KIND_PRESET = 3 };

struct PackageHeader {
	uint32_t magic;
	uint16_t format, header_size;
	uint32_t abi, schema_hash;
	uint32_t n_sections, table_offset, file_size, table_crc;
	uint8_t reserved[28];
	uint32_t header_crc; // crc32 of bytes 0..59
};
static_assert(sizeof(PackageHeader) == 64 && offsetof(PackageHeader, header_crc) == 60, "the package header is 64 bytes");

struct Section {
	uint32_t kind;
	char tag[32]; // NUL-padded, the last byte NUL
	uint32_t offset, size, crc;
};
static_assert(sizeof(Section) == 48 && offsetof(Section, offset) == 36 && offsetof(Section, crc) == 44, "a section entry is 48 bytes");

struct ModuleHeader {
	uint32_t magic;
	uint16_t format, header_size;
	uint32_t abi;
	char arch[16];      // "armv7em", "x86_64-windows", "arm64-macos", "x86_64-macos", "x86_64-linux"
	char fpu[12];       // "fpv5-d16"; "" on a PC
	char float_abi[8];  // "softfp"; "" on a PC
	char toolchain[24]; // "gcc 14.2.1"
	uint32_t image_size, reloc_count;
	uint32_t entry_offset;                        // nsc_entry from the image's start (Thumb bit set on Arm; 0 on a PC)
	uint32_t stack_bytes;                         // deepest stack of the component's functions (0: not measured)
	uint32_t hot_bytes, stream_bytes, bulk_bytes; // the regions (nsc_desc's)
	int32_t max_voices, channels;
	uint32_t colour, schema_hash; // 0xrrggbb
	char id[32], uid[64], version[32];
	uint32_t payload_crc; // crc32 of everything after the header: the relocations, then the image
	uint32_t reserved;
	uint32_t header_crc; // crc32 of bytes 0..251
};
static_assert(sizeof(ModuleHeader) == 256, "the module header is 256 bytes");
static_assert(offsetof(ModuleHeader, image_size) == 72 && offsetof(ModuleHeader, max_voices) == 100 &&
        offsetof(ModuleHeader, id) == 116 && offsetof(ModuleHeader, version) == 212 && offsetof(ModuleHeader, header_crc) == 252,
    "the module header's layout is frozen");

// crc32 (zlib's: reflected 0xEDB88320, ~0 in and out), resumable: crc32(crc32(0, a), b) = crc32(0, a b)
inline uint32_t crc32(uint32_t crc, const void* data, size_t n) {
	const uint8_t* p = static_cast<const uint8_t*>(data);
	crc = ~crc;
	for (size_t i = 0; i < n; i++) {
		crc ^= p[i];
		for (int k = 0; k < 8; k++) crc = (crc >> 1) ^ (0xEDB88320u & (0u - (crc & 1u)));
	}
	return ~crc;
}

// a short reason, built without printf (an embedded loader has none at hand)
struct Reason {
	char text[80];
	size_t n = 0;
	Reason() { text[0] = 0; }
	Reason& s(const char* t) {
		while (t && *t && n + 1 < sizeof text) text[n++] = *t++;
		text[n] = 0;
		return *this;
	}
	Reason& u(uint32_t v) {
		char b[11];
		int k = 0;
		do b[k++] = static_cast<char>('0' + v % 10);
		while ((v /= 10) && k < 10);
		while (k && n + 1 < sizeof text) text[n++] = b[--k];
		text[n] = 0;
		return *this;
	}
	Reason& kb(uint32_t bytes) { return u((bytes + 1023) / 1024).s(" KB"); }
	bool empty() const { return n == 0; }
};

// a fixed string field as a C string (its last byte is checked to be NUL)
inline bool terminated(const char* f, size_t n) { return memchr(f, 0, n) != nullptr; }
template <size_t N> inline bool field_is(const char (&f)[N], const char* s) { return strncmp(f, s, N) == 0; }

inline uint32_t rd32(const uint8_t* p) { return p[0] | p[1] << 8 | p[2] << 16 | static_cast<uint32_t>(p[3]) << 24; }

// the package header and its section table: the first 64 + n * 48 bytes of a package. 0 ok, else
// the reason. total: the package's size when known (0: streaming, the size is checked later).
inline bool check_package(const uint8_t* p, size_t have, uint32_t total, Reason& why) {
	if (have < sizeof(PackageHeader)) return why.s("not a package (short)"), false;
	PackageHeader h;
	memcpy(&h, p, sizeof h);
	if (h.magic != PACKAGE_MAGIC) return why.s("not a package"), false;
	if (crc32(0, p, 60) != h.header_crc) return why.s("package header crc"), false;
	if (h.format != FORMAT || h.header_size != sizeof(PackageHeader)) return why.s("package format ").u(h.format).s(", the host reads ").u(FORMAT), false;
	if (h.n_sections == 0 || h.n_sections > MAX_SECTIONS || h.table_offset != sizeof(PackageHeader))
		return why.s("bad section table"), false;
	if (total && h.file_size != total) return why.s("package size ").u(total).s(", header says ").u(h.file_size), false;
	const size_t table_end = sizeof(PackageHeader) + h.n_sections * sizeof(Section);
	if (have < table_end) return why.s("not a package (short)"), false;
	if (crc32(0, p + sizeof(PackageHeader), h.n_sections * sizeof(Section)) != h.table_crc) return why.s("section table crc"), false;
	// each section: a known kind, the manifest first and only there, no two of one kind and tag,
	// its tag terminated, its bytes 4-byte aligned, after the one before and inside the file
	uint32_t at = static_cast<uint32_t>(table_end);
	for (uint32_t i = 0; i < h.n_sections; i++) {
		Section s;
		memcpy(&s, p + sizeof(PackageHeader) + i * sizeof(Section), sizeof s);
		const bool known = s.kind >= KIND_MANIFEST && s.kind <= KIND_PRESET && (s.kind == KIND_MANIFEST) == (i == 0);
		bool twice = false;
		for (uint32_t j = 0; j < i; j++) {
			Section o;
			memcpy(&o, p + sizeof(PackageHeader) + j * sizeof(Section), sizeof o);
			twice = twice || (o.kind == s.kind && strncmp(o.tag, s.tag, sizeof s.tag) == 0);
		}
		if (!known || twice || !terminated(s.tag, sizeof s.tag) || s.offset < at || s.offset % 4 || s.size > h.file_size ||
		    s.offset > h.file_size - s.size)
			return why.s("bad section ").u(i), false;
		at = s.offset + s.size;
	}
	return true;
}

// the section of kind with tag (nullptr: any tag), after check_package; -1 none
inline int find_section(const uint8_t* p, uint32_t kind, const char* tag, Section* out) {
	const uint32_t n = rd32(p + offsetof(PackageHeader, n_sections));
	for (uint32_t i = 0; i < n; i++) {
		Section s;
		memcpy(&s, p + sizeof(PackageHeader) + i * sizeof(Section), sizeof s);
		if (s.kind == kind && (!tag || strncmp(s.tag, tag, sizeof s.tag) == 0)) {
			if (out) *out = s;
			return static_cast<int>(i);
		}
	}
	return -1;
}

// what a target is: the image it takes and what it has room for
struct Target {
	const char* tag;       // the image section it takes, "armv7em-fpv5-d16-softfp" / "x86_64-windows" ...
	const char* arch;      // the module header's arch
	const char* fpu;       // "" on a PC
	const char* float_abi; // "" on a PC
	uint32_t hot_max, stream_max, bulk_max;
	uint32_t stack_max; // 0: not checked (a PC's images aren't measured)
	int32_t voices;     // the host's voices: a module must take at least this many
	uint32_t image_max; // the largest image it takes (an embedded host's slot)
};

// a module header against the target: its own integrity first (magic, crc, format, fields, its
// relocations' count, its sizes, entry and channels: whatever the target), then whether the
// target takes it (ABI, architecture, FPU, float ABI, regions, image, stack and voices). size: the
// image section's size (0: not known yet).
inline bool check_module(const ModuleHeader& m, uint32_t size, const Target& t, Reason& why) {
	if (m.magic != MODULE_MAGIC) return why.s("not a module"), false;
	if (crc32(0, &m, 252) != m.header_crc) return why.s("module header crc"), false;
	if (m.format != FORMAT || m.header_size != sizeof(ModuleHeader)) return why.s("module format ").u(m.format).s(", the host reads ").u(FORMAT), false;
	if (!terminated(m.arch, sizeof m.arch) || !terminated(m.fpu, sizeof m.fpu) || !terminated(m.float_abi, sizeof m.float_abi) ||
	    !terminated(m.toolchain, sizeof m.toolchain) || !terminated(m.id, sizeof m.id) || !terminated(m.uid, sizeof m.uid) ||
	    !terminated(m.version, sizeof m.version) || m.id[0] == 0)
		return why.s("bad module header"), false;
	if (m.reloc_count > MAX_RELOCS) return why.s("relocations ").u(m.reloc_count).s(" > ").u(MAX_RELOCS), false;
	if (size && size != sizeof(ModuleHeader) + 4ull * m.reloc_count + m.image_size) return why.s("image size"), false;
	if (m.image_size == 0 || (m.entry_offset & ~1u) >= m.image_size) return why.s("entry out of range"), false;
	if (m.channels != 1 && m.channels != 2) return why.s("channels ").u(static_cast<uint32_t>(m.channels)), false;
	if (m.abi != NSC_ABI) return why.s("abi ").u(m.abi).s(", the host has ").u(NSC_ABI), false;
	if (!field_is(m.arch, t.arch)) return why.s("arch ").s(m.arch).s(", this is ").s(t.arch), false;
	if (!field_is(m.fpu, t.fpu)) return why.s("fpu ").s(m.fpu[0] ? m.fpu : "none").s(", this has ").s(t.fpu[0] ? t.fpu : "none"), false;
	if (!field_is(m.float_abi, t.float_abi))
		return why.s("float abi ").s(m.float_abi[0] ? m.float_abi : "none").s(", this is ").s(t.float_abi[0] ? t.float_abi : "none"), false;
	if (m.hot_bytes > t.hot_max) return why.s("hot ").kb(m.hot_bytes).s(" > ").kb(t.hot_max), false;
	if (m.stream_bytes > t.stream_max) return why.s("stream ").kb(m.stream_bytes).s(" > ").kb(t.stream_max), false;
	if (m.bulk_bytes > t.bulk_max) return why.s("bulk ").kb(m.bulk_bytes).s(" > ").kb(t.bulk_max), false;
	if (m.image_size > t.image_max) return why.s("image ").u(m.image_size).s(" > ").u(t.image_max), false;
	if (t.stack_max && m.stack_bytes == 0) return why.s("stack not measured"), false;
	if (t.stack_max && m.stack_bytes > t.stack_max) return why.s("stack ").u(m.stack_bytes).s(" > ").u(t.stack_max), false;
	if (m.max_voices < t.voices) return why.s("voices ").u(static_cast<uint32_t>(m.max_voices)).s(" < ").u(static_cast<uint32_t>(t.voices)), false;
	return true;
}

// The relocation list: entries in ascending order of their place in the image, each a word
// whose bits 0..29 are the place's offset and bits 30..31 its kind:
//   RELOC_ABS32  the 32-bit word there holds an address (GCC's -mword-relocations leaves no other
//                kind): the base is added to it. Word-aligned.
//   RELOC_MOVW   a Thumb-2 MOVW (T3) that loads the low half of an address, and
//   RELOC_MOVT   a Thumb-2 MOVT (T1) that loads the high half (LLVM builds addresses so: rustc has
//                no -mword-relocations): the entry's next word is the address as linked (at 0),
//                and the instruction's 16-bit immediate becomes that half of address + base.
//                Halfword-aligned; the instruction may straddle two of the relocator's chunks.
// (A host before the MOVW/MOVT kinds refuses such a list: its offsets are out of range.)
constexpr uint32_t RELOC_ABS32 = 0, RELOC_MOVW = 1, RELOC_MOVT = 2;
constexpr uint32_t RELOC_OFFSET = 0x3fffffffu;
[[nodiscard]] constexpr uint32_t reloc_kind(uint32_t w) { return w >> 30; }
// the words an entry takes
[[nodiscard]] constexpr uint32_t reloc_words(uint32_t w) { return reloc_kind(w) == RELOC_ABS32 ? 1u : 2u; }

// the relocation list: whole entries, ascending, each place (4 bytes, whatever its kind) inside the
// image and clear of the one before, each MOVW/MOVT's address inside the image too
inline bool check_relocs(const uint8_t* relocs, uint32_t count, uint32_t image_size, Reason& why) {
	uint32_t last = 0;
	for (uint32_t i = 0; i < count;) {
		const uint32_t w = rd32(relocs + 4 * i), o = w & RELOC_OFFSET, kind = reloc_kind(w);
		const uint32_t align = kind == RELOC_ABS32 ? 4u : 2u;
		if (kind > RELOC_MOVT || o % align || image_size < 4 || o > image_size - 4 || (i && o < last + 4))
			return why.s("relocation offset out of range"), false;
		if (kind != RELOC_ABS32 && (i + 1 >= count || rd32(relocs + 4 * (i + 1)) > image_size))
			return why.s("relocation address out of range"), false;
		last = o;
		i += reloc_words(w);
	}
	return true;
}

// a Thumb-2 MOVW/MOVT's halfword at its place: its bits of the 16-bit immediate v (imm4:i:imm3:imm8)
// in place of the ones there; h 0 is the first halfword (i, imm4), 1 the second (imm3, imm8)
[[nodiscard]] constexpr uint16_t movw_movt_half(uint16_t x, int h, uint32_t v) {
	return h == 0 ? static_cast<uint16_t>((x & ~0x040fu) | ((v >> 1) & 0x0400u) | ((v >> 12) & 0xfu)) : static_cast<uint16_t>((x & ~0x70ffu) | ((v << 4) & 0x7000u) | (v & 0xffu));
}

// The relocator, streaming: the image's bytes [at, at + n) copied to dst with base added to every
// address among them. Chunks start on a word boundary (a word is never split; a MOVW/MOVT may be:
// each of its halfwords is written in its own chunk); next is the first entry not yet passed (0 at
// the start).
inline void relocate(uint8_t* dst, const uint8_t* src, uint32_t at, uint32_t n, const uint8_t* relocs, uint32_t count, uint32_t& next, uint32_t base) {
	memcpy(dst, src, n);
	while (next < count) {
		const uint32_t w = rd32(relocs + 4 * next), o = w & RELOC_OFFSET, kind = reloc_kind(w);
		if (o >= at + n) break;
		if (kind == RELOC_ABS32) {
			uint32_t x;
			memcpy(&x, dst + (o - at), 4);
			x += base;
			memcpy(dst + (o - at), &x, 4);
		} else {
			const uint32_t a = rd32(relocs + 4 * (next + 1)) + base;
			const uint32_t v = kind == RELOC_MOVW ? a & 0xffffu : a >> 16;
			for (int h = 0; h < 2; h++) {
				const uint32_t p = o + 2u * static_cast<uint32_t>(h);
				if (p < at || p >= at + n) continue; // (that halfword is in another chunk)
				uint8_t* q = dst + (p - at);
				const uint16_t x = movw_movt_half(static_cast<uint16_t>(q[0] | q[1] << 8), h, v);
				q[0] = static_cast<uint8_t>(x);
				q[1] = static_cast<uint8_t>(x >> 8);
			}
			if (o + 4 > at + n) break; // (its second halfword is in the next chunk: the entry stays)
		}
		next += reloc_words(w);
	}
}

} // namespace nscpkg

#endif // NSC_PACKAGE_H_
