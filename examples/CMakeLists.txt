# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Using an engine in your own program (README.md, "Use an engine in your own program"):
#   c_host     plain C: an engine's component library loaded at run time, a MIDI 2.0 phrase, a WAV
#   mpe_file   Rust, a crate of its own on awva-host and awva-sdk: a standard (MPE) MIDI file
#              through an engine in an audio loop, a WAV
# Built with the SDK (sdk/CMakeLists.txt adds this directory). Tests: example.* run each, twice
# (non-silent, the same hash both times and the pinned one, on every OS; c_host hears every note
# end), and the MPE render against awva_render's.
enable_language(C)

add_executable(c_host c_host/c_host.c)
set_target_properties(c_host PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
target_include_directories(c_host PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../component/include")
# awva_host_options as every host target: an including project's sanitizer build (e.g. an
# ASan host build) loads sanitized component libraries, which need the runtime in the program too
target_link_libraries(c_host PRIVATE awva_host_options ${CMAKE_DL_LIBS})
if(UNIX)
  target_link_libraries(c_host PRIVATE m)
endif()
add_dependencies(c_host nsc_components)

_awva_rust_programs(mpe_file mpe_file "the example mpe_file" mpe_file MANIFEST "${CMAKE_CURRENT_SOURCE_DIR}/mpe_file/Cargo.toml")

set(_run "${CMAKE_CURRENT_SOURCE_DIR}/run_example.cmake")
set(_out "${CMAKE_CURRENT_BINARY_DIR}/out")
add_test(NAME example.c_host COMMAND "${CMAKE_COMMAND}" -DMODE=twice -DHASH=a41a4e1ae0bb32de "-DOUT=${_out}" "-DEXPECT=note 1 ended.*note 2 ended.*note 3 ended"
  "-DCMD=$<TARGET_FILE:c_host>;${AWVA_COMPONENT_DIR};va;${_out}/c_host_va.wav" -P "${_run}")
add_test(NAME example.mpe_file COMMAND "${CMAKE_COMMAND}" -DMODE=renderer -DHASH=a8835246c0ed2029 "-DOUT=${_out}"
  "-DMPE=${AWVA_mpe_file_DIR}/mpe_file${AWVA_EXE_SUFFIX}" "-DRENDER=${AWVA_RENDER}" -P "${_run}")
set_tests_properties(example.c_host example.mpe_file PROPERTIES LABELS "example;unit")
