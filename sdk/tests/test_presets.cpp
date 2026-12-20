// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
//
// The preset format (awva/preset.h) on its own, as an embedded host has it (no SDK, no engine):
// floats written and read back bit for bit, what the reader takes and refuses. Survival by name
// across an engine's versions, on an engine's component: rust/awva-sdk presets.rs.
#include <cmath>
#include <cstdint>
#include <cstring>
#include <ios>
#include <memory>
#include <string>

#include "doctest/doctest.h"
#include "awva/preset.h"

namespace {

namespace preset = awva::preset;

// preset.h's writer and reader on std::string
std::string to_json(const preset::Preset& p) {
	std::string out(32768, '\0');
	out.resize(preset::write(p, out.data(), out.size()));
	return out;
}
bool from_json(const std::string& json, preset::Preset& p, preset::Error* err) {
	*err = preset::read(json.data(), json.size(), p);
	return *err == preset::Error::none;
}

uint32_t bits(float f) {
	uint32_t u;
	std::memcpy(&u, &f, sizeof u);
	return u;
}
float from_bits(uint32_t u) {
	float f;
	std::memcpy(&f, &u, sizeof f);
	return f;
}

// a one-parameter preset of engine id with the value v, written and read back
float round_trip(float v) {
	auto p = std::make_unique<preset::Preset>();
	p->engine.set("x");
	REQUIRE(p->add_param("v", v));
	const std::string json = to_json(*p);
	auto q = std::make_unique<preset::Preset>();
	preset::Error err = preset::Error::none;
	REQUIRE_MESSAGE(from_json(json, *q, &err), preset::error_name(err) << ": " << json);
	REQUIRE(q->num_params == 1);
	return q->params[0].value;
}

std::unique_ptr<preset::Preset> read_ok(const std::string& json) {
	auto p = std::make_unique<preset::Preset>();
	preset::Error err = preset::Error::none;
	REQUIRE_MESSAGE(from_json(json, *p, &err), preset::error_name(err) << ": " << json);
	return p;
}

preset::Error read_err(const std::string& json) {
	auto p = std::make_unique<preset::Preset>();
	preset::Error err = preset::Error::none;
	CHECK_FALSE(from_json(json, *p, &err));
	return err;
}

const std::string HEAD = R"({"format": "awva-preset/1", "engine": {"id": "modal"}, )";

} // namespace

TEST_CASE("preset floats: written with the fewest digits, read back bit for bit") {
	// every exponent, both signs, the subnormals, the largest and smallest normals, and a
	// pseudo-random sweep of mantissas
	uint32_t x = 0x9e3779b9u;
	int checked = 0;
	for (int k = 0; k < 200000; k++) {
		x ^= x << 13;
		x ^= x >> 17;
		x ^= x << 5;
		const float f = from_bits(x);
		if (!std::isfinite(f)) continue;
		REQUIRE_MESSAGE(bits(round_trip(f)) == bits(f), "0x" << std::hex << x);
		checked++;
	}
	CHECK(checked > 190000);
	for (const uint32_t u : {0x00000000u, 0x80000000u, 0x00000001u, 0x007fffffu, 0x00800000u, 0x7f7fffffu, 0xff7fffffu, 0x3f800000u,
	         0x3dcccccdu, 0x4b7fffffu, 0x4b800001u})
		CHECK(bits(round_trip(from_bits(u))) == u);
	// the short forms the factory files have
	auto p = std::make_unique<preset::Preset>();
	p->engine.set("x");
	REQUIRE(p->add_param("a", 0.1f));
	REQUIRE(p->add_param("b", 5.0f));
	REQUIRE(p->add_param("c", -0.025f));
	REQUIRE(p->add_param("d", 16000.0f));
	const std::string json = to_json(*p);
	CHECK(json.find("\"a\": 0.1") != std::string::npos);
	CHECK(json.find("\"b\": 5") != std::string::npos);
	CHECK(json.find("\"c\": -0.025") != std::string::npos);
	CHECK(json.find("\"d\": 16000") != std::string::npos);
}

TEST_CASE("preset reader: JSON's syntax, flat, and what it refuses") {
	// unknown keys skipped, nested values too; escapes; booleans as modes; whitespace anywhere
	const auto p = read_ok(R"( { "format" : "awva-preset/1", "future": {"a": [1, {"b": null}], "c": "x"},
	    "engine": {"id": "modal", "version": "1.2.3", "params_hash": "77b3f666", "extra": true},
	    "title": "a \"b\" \\ c\/d\n", "tags": ["one", "two"], "heroes": ["level"],
	    "params": {"level": 1.5, "trem": true, "model": 2}, "modes": {"mono": true, "x": 0} } )");
	CHECK(p->engine == "modal");
	CHECK(p->version == "1.2.3");
	CHECK(p->has_hash);
	CHECK(p->params_hash == 0x77b3f666u);
	CHECK(p->title == "a \"b\" \\ c/d\n");
	CHECK(p->num_tags == 2);
	CHECK(p->num_heroes == 1);
	REQUIRE(p->param("level") != nullptr);
	CHECK(*p->param("level") == 1.5f);
	CHECK(*p->param("trem") == 1.0f);
	CHECK(p->param("nothing") == nullptr);
	REQUIRE(p->mode("mono") != nullptr);
	CHECK(*p->mode("mono"));
	CHECK_FALSE(*p->mode("x"));

	// written and read again: the same preset
	const auto q = read_ok(to_json(*p));
	CHECK(q->title == p->title.c_str());
	CHECK(q->num_params == p->num_params);
	CHECK(to_json(*q) == to_json(*p));

	CHECK(read_err(R"({"engine": {"id": "modal"}, "params": {}})") == preset::Error::no_format);
	CHECK(read_err(R"({"format": "awva-preset/2", "engine": {"id": "modal"}})") == preset::Error::no_format);
	CHECK(read_err(R"({"format": "awva-preset/1", "params": {}})") == preset::Error::no_engine);
	CHECK(read_err(HEAD + R"("params": {"level": 1.5,}})") == preset::Error::syntax);
	CHECK(read_err(HEAD + R"("params": {"level": 1.5}} trailing)") == preset::Error::syntax);
	CHECK(read_err(HEAD + R"("params": {"level": "loud"}})") == preset::Error::bad_value);
	CHECK(read_err(R"({"format": "awva-preset/1", "engine": {"id": "modal", "params_hash": "xyz"}})") == preset::Error::bad_hash);
	CHECK(read_err(HEAD + R"("title": ")" + std::string(200, 't') + R"("})") == preset::Error::too_long);
	std::string many = HEAD + R"("params": {)";
	for (int i = 0; i <= preset::MAX_PARAMS; i++) many += (i ? ", \"p" : "\"p") + std::to_string(i) + "\": 1";
	CHECK(read_err(many + "}}") == preset::Error::too_long);
	CHECK(read_err("") == preset::Error::syntax);
	// unknown values nest up to 32 deep, skipped without recursion; deeper is refused
	auto nested = [&](int depth) {
		std::string v;
		for (int i = 0; i < depth; i++) v += i % 2 ? "{\"k\": " : "[1, ";
		v += "2";
		for (int i = depth - 1; i >= 0; i--) v += i % 2 ? "}" : "]";
		return HEAD + "\"future\": " + v + "}";
	};
	read_ok(nested(32));
	CHECK(read_err(nested(33)) == preset::Error::syntax);
	CHECK(read_err(nested(100000)) == preset::Error::syntax);
	CHECK(read_err(R"({"format": "awva-preset/1", "engine": {"id": "modal"})") == preset::Error::syntax);
}

TEST_CASE("preset reader: \\u0000 reads as '?', never a NUL inside a name or a text (it was written back cut short)") {
	const auto p = read_ok(HEAD + R"("title": "a\u0000b", "params": {"level\u0000x": 1.5}})");
	CHECK(p->title == "a?b");
	CHECK(p->param("level") == nullptr); // (was the parameter "level")
	REQUIRE(p->param("level?x") != nullptr);
	const auto q = read_ok(to_json(*p));
	CHECK(to_json(*q) == to_json(*p));
	CHECK(q->title == "a?b");
}
