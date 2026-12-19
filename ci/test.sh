#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "test" (Linux: GCC; macOS: universal, arm64 + x86_64; Windows: clang): the SDK and the
# components built, their tests (not the soak: ctest -L soak), the examples (-V: their hashes in
# the log, to compare across OSes), then the factory presets and the parameters' text (the engines'
# presets.rs and param_text.rs, the component's .inc, docs/icons.md) written again on this OS: the
# same bytes as in the repository.
# Usage: ci/test.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
extra=()
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
  need cmake ctest ninja clang clang++ python git
  vs_libs
  extra=(-DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++)
  ;;
Darwin)
  need cmake ctest ninja clang clang++ python3 git lipo
  extra=("-DCMAKE_OSX_ARCHITECTURES=arm64;x86_64")
  ;;
*) need cmake ctest ninja cc c++ python3 git ;;
esac
cmake --version | head -n 1
echo "ninja $(ninja --version)"
cmake -S sdk -B build/sdk -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo "${extra[@]+"${extra[@]}"}"
cmake --build build/sdk -j "$jobs"
ctest --test-dir build/sdk --output-on-failure -j 4 -LE "example|soak"
ctest --test-dir build/sdk --output-on-failure -L example -V
cmake -P tools/presets_inc.cmake
cmake -P tools/param_text.cmake
git diff --exit-code -- dsp/include/awva/param_text docs/icons.md rust/engines
