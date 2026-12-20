// SPDX-FileCopyrightText: 2026 Sorbet AI
// SPDX-License-Identifier: Apache-2.0
// The declared defaults of the tests' own engines with parameters (test_engines.h: test_plain's
// gain and tone after init), as awva_defaults writes an engine's: included after nsc/shim.h by
// test_shim.cpp and by the test engines' component libraries (sdk/CMakeLists.txt, awva_add_component
// DEFAULTS).
#ifndef AWVA_SDK_TESTS_TEST_ENGINES_DEFAULTS_H_
#define AWVA_SDK_TESTS_TEST_ENGINES_DEFAULTS_H_

namespace nsc {
namespace declared_defaults {
inline constexpr float test_plain[] = {1.0f, 0.5f};
}
template <> inline constexpr const float* defaults_v<awva::engines::test_plain> = declared_defaults::test_plain;
template <> inline constexpr int defaults_count_v<awva::engines::test_plain> = 2;
} // namespace nsc

#endif // AWVA_SDK_TESTS_TEST_ENGINES_DEFAULTS_H_
