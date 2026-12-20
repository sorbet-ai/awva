# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# awva_conformance on its own, for a host's CI (docs/conformance.md): cargo builds awva's programs
# (rust/awva-sdk) for this machine, and with -DAWVA_CONFORMANCE_LIBRARIES=<library>;... each
# library's checks are ctests (one a check):
#   cmake -S component/conformance -B build/conformance -G Ninja && cmake --build build/conformance
#   ctest --test-dir build/conformance
# The program itself is then build/conformance/cargo/release/awva_conformance.
cmake_minimum_required(VERSION 3.25)
project(awva_conformance LANGUAGES NONE)
enable_testing()
include("${CMAKE_CURRENT_SOURCE_DIR}/conformance.cmake")
set(AWVA_CONFORMANCE_LIBRARIES "" CACHE STRING "component libraries to check (ctest)")
foreach(lib IN LISTS AWVA_CONFORMANCE_LIBRARIES)
  get_filename_component(_n "${lib}" NAME_WE)
  awva_conformance_tests("conformance.${_n}." "${lib}")
endforeach()
