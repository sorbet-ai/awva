#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "sanitizers" (Linux): the SDK and the components under AddressSanitizer and
# UndefinedBehaviorSanitizer (AWVA_SANITIZE), every test, the soak and the examples too; the first
# sanitizer error fails its test.
# Usage: ci/sanitizers.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
need cmake ctest ninja cc c++ python3 git
cmake --version | head -n 1
echo "ninja $(ninja --version)"
cmake -S sdk -B build/san -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DAWVA_SANITIZE=ON
cmake --build build/san -j "$jobs"
export ASAN_OPTIONS=detect_leaks=1:strict_string_checks=1:detect_stack_use_after_return=1
export UBSAN_OPTIONS=print_stacktrace=1
ctest --test-dir build/san --output-on-failure -j 4
