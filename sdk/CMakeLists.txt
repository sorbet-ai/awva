# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
# The build of awva's engines on the PC and of every check on them (docs/README.md): the engines in
# Rust (rust/), each as its component library (component/), awva's programs (rust/awva-sdk), and the
# tests: the goldens, the contract suite and the conformance on every engine, the C++ host kit's
# own (dsp/, the C++ shim). No OS, no device. Built as part of an including project (an embedded
# host's own engine in C++ is one more engine here: AWVA_ENGINES, its traits), or on its own:
#   cmake -S sdk -B build/sdk -G Ninja && cmake --build build/sdk && ctest --test-dir build/sdk
# (GCC or Clang; on Windows clang, -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++: README.md)
#
#   awva_cpp_options          awva's C++ flags (-O2, no FMA contraction): a C++ engine's component,
#                               the tests
#   awva_programs             awva's programs (rust/awva-sdk: awva_render, awva_controls,
#                               awva_contract, awva_conformance, nsc_manifest, awva_docs, awva_presets:
#                               AWVA_RENDER, ...)
#   awva_performance_files    the scripted performances as controls files (AWVA_PERFORMANCE_DIR)
#   tests: contract.<name>.*  the contract suite on each engine (awva_contract, docs/conformance.md;
#                               contract16.<name>.* at 16 voices; contract.<name>.soak: the label
#                               soak, not run by default)
#          conformance.*      the component ABI's checks on each library (component/)
#          sdk.*              the C++ host kit (dsp/: ump.h, voice_allocator.h, mono.h, the
#                               helpers) and the C++ shim
#          preset.*           the preset format (awva/preset.h) on its own
#          awva_render.*      the renderer's log names its engine, preset and input; bad inputs fail;
#                               the measuring options (--params, the controls round trip)
#          golden.*           every engine's renders against their hashes (tests/goldens/renders.txt)
#                               and levels (tests/goldens/levels.txt)
if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  cmake_minimum_required(VERSION 3.25)
  project(awva_sdk DESCRIPTION "awva sound engine SDK" LANGUAGES CXX)
  set(CMAKE_CXX_STANDARD 20)
  set(CMAKE_CXX_STANDARD_REQUIRED ON)
  set(CMAKE_CXX_EXTENSIONS OFF)
  add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../dsp" "${CMAKE_BINARY_DIR}/dsp")
  # awva_host_options: what every C++ program of this build takes (an including project gives its
  # own). AWVA_SANITIZE: those programs (the C++ kit's tests and the shim's, the C++ shim compiled
  # in) under AddressSanitizer and UndefinedBehaviorSanitizer, the first error fatal (CI's
  # sanitizers job); float-divide-by-zero is not in 'undefined': a C++ engine's x / 0 is an inf or a
  # NaN in its output, found here. Not a component library: awva's programs, which load them, are
  # Rust, and a sanitized library loads only into a sanitized program.
  option(AWVA_SANITIZE "build the C++ programs with -fsanitize=address,undefined,float-divide-by-zero" OFF)
  add_library(awva_host_options INTERFACE)
  target_compile_options(awva_host_options INTERFACE -Wall -Wextra)
  if(AWVA_SANITIZE)
    set(san -fsanitize=address,undefined,float-divide-by-zero -fno-sanitize-recover=all -fno-omit-frame-pointer)
    target_compile_options(awva_host_options INTERFACE ${san} -g)
    target_link_options(awva_host_options INTERFACE ${san})
  endif()
  enable_testing()
endif()
# AWVA_HARNESS_DIR, AWVA_DOCTEST_DIR: this repository's unless given (-D, or by the including
# project). Not cached: a build directory configured from another checkout or before a move
# can't keep a stale path. One given that doesn't exist stops the configure.
foreach(_v HARNESS_DIR:tools/harness DOCTEST_DIR:third_party/doctest)
  string(REPLACE ":" ";" _p "${_v}")
  list(GET _p 0 _name)
  list(GET _p 1 _rel)
  if(NOT AWVA_${_name})
    set(AWVA_${_name} "${CMAKE_CURRENT_SOURCE_DIR}/../${_rel}")
  elseif(NOT EXISTS "${AWVA_${_name}}")
    message(FATAL_ERROR "AWVA_${_name}=${AWVA_${_name}} doesn't exist (a stale cache? configure the build directory again, or drop -DAWVA_${_name})")
  endif()
endforeach()
cmake_path(NORMAL_PATH AWVA_HARNESS_DIR)
cmake_path(NORMAL_PATH AWVA_DOCTEST_DIR)

# GCC or Clang only: MSVC's cl ignores -ffp-contract=off (warning D9002), and the goldens need it
if(CMAKE_CXX_COMPILER_ID STREQUAL "MSVC")
  message(FATAL_ERROR "awva's C++ builds with GCC or Clang, not MSVC's cl (${CMAKE_CXX_COMPILER}): the golden renders need -ffp-contract=off, which cl ignores. On Windows: -G Ninja -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ (README.md)")
endif()

# awva's C++: the renderers' flags (-O2, no FMA contraction: a C++ engine's samples are the same on
# every machine and the golden checksums hold), a component library's and the tests' (a test adds
# awva_host_options, a program's)
add_library(awva_cpp_options INTERFACE)
target_compile_options(awva_cpp_options INTERFACE -O2 -ffp-contract=off -Wall -Wextra)
target_include_directories(awva_cpp_options INTERFACE "${CMAKE_CURRENT_SOURCE_DIR}/../component/include") # (nsc/, awva_fx.h)
target_link_libraries(awva_cpp_options INTERFACE awva::dsp)
target_compile_definitions(awva_cpp_options INTERFACE _USE_MATH_DEFINES) # (M_PI with the MSVC libraries)

# awva's programs (rust/awva-sdk: awva_render, awva_controls, awva_contract, ...; AWVA_RENDER, ...)
# and the scripted performances as controls files (tools/harness/performances.cmake:
# AWVA_PERFORMANCE_DIR)
awva_programs()
include("${AWVA_HARNESS_DIR}/performances.cmake")
awva_performance_files()

# --- tests ------------------------------------------------------------------------------------------
if(NOT EXISTS "${AWVA_DOCTEST_DIR}/doctest/doctest.h")
  message(WARNING "no doctest at ${AWVA_DOCTEST_DIR}: the SDK's tests are not built")
  return()
endif()
include("${AWVA_DOCTEST_DIR}/cmake/doctest.cmake")

# the contract suite on every engine (docs/conformance.md): awva_contract (rust/awva-sdk), one test
# per engine and check, contract.<name>.<check> at 10 voices and contract16.<name>.<check> at 16,
# with the engine's known failures (tests/known_failures.cmake: AWVA_KNOWN_<engine>, and at 16 voices
# AWVA_KNOWN16_<engine> too); the soak, contract.<name>.soak, only with the label soak. An engine in
# Rust is linked into awva_contract; a project's own engine in C++ is played as its embedded
# component library (component/CMakeLists.txt: nsc_embedded_<name>)
include("${CMAKE_CURRENT_SOURCE_DIR}/tests/known_failures.cmake")
set(_presets --presets "${CMAKE_CURRENT_SOURCE_DIR}/../presets")
foreach(v IN LISTS AWVA_ENGINES)
  if(AWVA_ENGINE_${v}_RUST)
    set(_e ${v})
  else()
    set(_e "$<TARGET_FILE:nsc_embedded_${v}>")
  endif()
  awva_contract_tests(contract.${v}. "${_e}" KNOWN ${AWVA_KNOWN_${v}} ARGS ${_presets} LABELS "contract;unit" SOAK)
  awva_contract_tests(contract16.${v}. "${_e}" VOICES 16 KNOWN ${AWVA_KNOWN_${v}} ${AWVA_KNOWN16_${v}} ARGS ${_presets} LABELS "contract;unit")
endforeach()

add_executable(awva_sdk_tests tests/main.cpp tests/test_helpers.cpp tests/test_ump.cpp tests/test_voice_allocator.cpp tests/test_mono.cpp
  tests/test_shim.cpp)
target_include_directories(awva_sdk_tests PRIVATE "${AWVA_DOCTEST_DIR}" "${CMAKE_CURRENT_SOURCE_DIR}/../component/include")
target_link_libraries(awva_sdk_tests PRIVATE awva_cpp_options awva_host_options)
# the kit's headers fill every field of the structs they return (a field added to NoteControls and
# left out, as ump.h's starts was, is an error here, not a 0 nobody chose)
target_compile_options(awva_sdk_tests PRIVATE -Werror=missing-field-initializers)
doctest_discover_tests(awva_sdk_tests TEST_PREFIX "sdk." PROPERTIES LABELS unit)
add_test(NAME sdk.names_without_semicolons COMMAND awva_sdk_tests --list-test-cases) # (a ';' splits a name in ctest)
set_tests_properties(sdk.names_without_semicolons PROPERTIES LABELS unit FAIL_REGULAR_EXPRESSION "\;")

# the preset format (awva/preset.h) on its own, as an embedded host has it: no SDK
add_executable(awva_preset_tests tests/main.cpp tests/test_presets.cpp)
target_include_directories(awva_preset_tests PRIVATE "${AWVA_DOCTEST_DIR}")
target_link_libraries(awva_preset_tests PRIVATE awva_dsp awva_host_options)
doctest_discover_tests(awva_preset_tests TEST_PREFIX "preset." PROPERTIES LABELS unit)

# the parameters' text compiled in is the files: dsp/include/awva/param_text/*.inc and docs/icons.md
# up to date (tools/param_text.cmake: every parameter's text and icon checked), and a build without
# the text (AWVA_PARAM_TEXT 0) has the same tables, their text NULL
add_test(NAME param_text COMMAND "${CMAKE_COMMAND}" -DCHECK=ON -P "${CMAKE_CURRENT_SOURCE_DIR}/../tools/param_text.cmake")
set_tests_properties(param_text PROPERTIES LABELS unit)
add_executable(awva_param_text_off tests/main.cpp tests/test_param_text_off.cpp)
target_include_directories(awva_param_text_off PRIVATE "${AWVA_DOCTEST_DIR}")
target_link_libraries(awva_param_text_off PRIVATE awva_dsp awva_host_options)
doctest_discover_tests(awva_param_text_off TEST_PREFIX "param_text_off." PROPERTIES LABELS unit)

# the factory presets compiled in are the files: rust/engines/*/src/presets.rs up to date
add_test(NAME presets_inc COMMAND "${CMAKE_COMMAND}" -DCHECK=ON -P "${CMAKE_CURRENT_SOURCE_DIR}/../tools/presets_inc.cmake")
set_tests_properties(presets_inc PROPERTIES LABELS unit)

# the renderer says what it played, and refuses what it can't find
set(_default "${AWVA_PERFORMANCE_DIR}/default.ctl")
add_test(NAME awva_render.log_names_engine_preset_input
  COMMAND "${AWVA_RENDER}" --engine va --preset pad --ctl "${_default}" --seconds 0.5)
set_tests_properties(awva_render.log_names_engine_preset_input PROPERTIES LABELS unit
  PASS_REGULAR_EXPRESSION "engine va \\(rust/engines/va\\), preset [0-9]+ \"pad\".*input controls file [^\n]*default.ctl \\([0-9]+ bytes, fnv [0-9a-f]+\\): 26250 blocks")
add_test(NAME awva_render.log_names_ftz COMMAND "${AWVA_RENDER}" --engine accordion --ftz --ctl "${_default}" --seconds 0.5)
set_tests_properties(awva_render.log_names_ftz PROPERTIES LABELS unit PASS_REGULAR_EXPRESSION "48000 Hz, subnormals flushed")
foreach(t IN ITEMS "no_input;--engine va" "unknown_engine;--engine nosuch --ctl ${_default}" "unknown_preset;--engine va --preset nosuch --ctl ${_default}"
                   "missing_library;--engine ./nosuch${CMAKE_SHARED_LIBRARY_SUFFIX} --ctl ${_default}"
                   "missing_midi;--engine va --midi /nonexistent.mid" "two_inputs;--engine va --ctl ${_default} --ump x.ump"
                   "too_many_voices;--engine va --nv 64 --ctl ${_default}" "unknown_parameter;--engine va --set nosuch=1 --ctl ${_default}"
                   "bad_set;--engine va --set cut_base --ctl ${_default}" "missing_controls;--engine va --ctl /nonexistent.ctl"
                   "bad_notes;--engine va --notes 60,x --ctl ${_default}" "missing_ump;--engine va --ump /nonexistent.ump"
                   "mono_with_controls;--engine va --mono --ctl ${_default}" "two_inputs_ump;--engine va --ump x.ump --midi x.mid"
                   "transpose_with_midi;--engine va --transpose 12 --ump ${CMAKE_CURRENT_SOURCE_DIR}/tests/goldens/midi2.ump"
                   "ctl_out_with_midi;--engine va --ctl-out x.ctl --ump ${CMAKE_CURRENT_SOURCE_DIR}/tests/goldens/midi2.ump")
  list(GET t 0 name)
  list(GET t 1 args)
  separate_arguments(args)
  add_test(NAME awva_render.refuses_${name} COMMAND "${AWVA_RENDER}" ${args})
  set_tests_properties(awva_render.refuses_${name} PROPERTIES LABELS unit WILL_FAIL TRUE)
endforeach()
add_test(NAME awva_render.log_names_ump COMMAND "${AWVA_RENDER}" --engine va --ump "${CMAKE_CURRENT_SOURCE_DIR}/tests/goldens/midi2.ump" --mono --seconds 0.5)
set_tests_properties(awva_render.log_names_ump PROPERTIES LABELS unit
  PASS_REGULAR_EXPRESSION "input UMP file [^\n]*midi2.ump \\([0-9]+ bytes, fnv [0-9a-f]+\\): [0-9]+ packets, [0-9.]+ s, mono")
# --compare: a render against an earlier one, the same (nothing differs) and another (by how much)
set(_cmp "${CMAKE_CURRENT_BINARY_DIR}/compare_va.f32")
add_test(NAME awva_render.compare_reference COMMAND "${AWVA_RENDER}" --engine va --ctl "${_default}" --seconds 1 --out "${_cmp}")
add_test(NAME awva_render.compare_same COMMAND "${AWVA_RENDER}" --engine va --ctl "${_default}" --seconds 1 --compare "${_cmp}")
add_test(NAME awva_render.compare_other COMMAND "${AWVA_RENDER}" --engine va --preset 1 --ctl "${_default}" --seconds 1 --compare "${_cmp}")
set_tests_properties(awva_render.compare_reference PROPERTIES LABELS unit FIXTURES_SETUP compare_va)
set_tests_properties(awva_render.compare_same PROPERTIES LABELS unit FIXTURES_REQUIRED compare_va
  PASS_REGULAR_EXPRESSION "compare [^\n]*compare_va.f32: 0 of 48000 samples differ\n")
set_tests_properties(awva_render.compare_other PROPERTIES LABELS unit FIXTURES_REQUIRED compare_va
  PASS_REGULAR_EXPRESSION "compare [^\n]*: [1-9][0-9]* of 48000 samples differ, the first at [0-9.]+ s, max \\|d\\| [^ ]+ \\(-?[0-9.]+ dB re 1.0")

# (the docs are this repository's engines: a project that includes the SDK may
# add engines of its own, so only a build of the SDK itself checks them)
# the musical test performances (tests/performances: MIDI 2.0 phrases made from a CC BY 4.0 dataset's
# note annotations, tests/performances/LICENSES.md): each one's
# dry render against its golden hash, and listening renders that must meet their loudness and refuse
# a level that would clip. (The scripted performances above are stress scripts, not for listening.)
set(_perf_dir "${CMAKE_CURRENT_SOURCE_DIR}/tests/performances")
if(EXISTS "${_perf_dir}/goldens.txt")
  file(STRINGS "${_perf_dir}/goldens.txt" _goldens REGEX "^[^#]")
  foreach(_g IN LISTS _goldens)
    string(REPLACE " " ";" _g "${_g}")
    list(GET _g 0 _file)
    list(GET _g 1 _eng)
    list(GET _g 2 _pre)
    list(GET _g 3 _hash)
    get_filename_component(_name "${_file}" NAME_WE)
    add_test(NAME awva_render.musical.${_name} COMMAND "${AWVA_RENDER}" --engine ${_eng} --preset ${_pre} --ump "${_perf_dir}/${_file}" --expect ${_hash})
    set_tests_properties(awva_render.musical.${_name} PROPERTIES LABELS unit)
  endforeach()
  add_test(NAME awva_render.listen_meets_its_loudness COMMAND "${AWVA_RENDER}" --engine wind --preset 3 --ump "${_perf_dir}/sax/sax_legato.ump"
    --listen --lufs -23 --wav "${CMAKE_CURRENT_BINARY_DIR}/listen_sax.wav")
  set_tests_properties(awva_render.listen_meets_its_loudness PROPERTIES LABELS unit
    PASS_REGULAR_EXPRESSION "listening render -2[23]\.[0-9]+ LUFS" FAIL_REGULAR_EXPRESSION "refused")
  add_test(NAME awva_render.listen_refuses_a_clipping_level COMMAND "${AWVA_RENDER}" --engine wind --preset 3 --ump "${_perf_dir}/sax/sax_legato.ump"
    --listen --lufs 0 --wav "${CMAKE_CURRENT_BINARY_DIR}/listen_loud.wav")
  set_tests_properties(awva_render.listen_refuses_a_clipping_level PROPERTIES LABELS unit WILL_FAIL TRUE)
endif()

# the measuring options: the parameters, the controls round trip (a performance's controls as the
# engine got them, played back, transposed), and a MIDI input's controls (awva_controls) played as
# the component's own MIDI side plays them
add_test(NAME awva_render.params COMMAND "${AWVA_RENDER}" --engine va --preset 0 --set cut_base=40.5 --ctl "${_default}" --params)
set_tests_properties(awva_render.params PROPERTIES LABELS unit PASS_REGULAR_EXPRESSION "cut_base filter -20 80 40.5")
add_test(NAME awva_render.ctl_round_trip COMMAND "${CMAKE_COMMAND}" -DRENDER=${AWVA_RENDER} -DCONTROLS=${AWVA_CONTROLS}
  -DCTL=${_default} -DUMP=${CMAKE_CURRENT_SOURCE_DIR}/tests/goldens/midi2.ump -DOUT=${CMAKE_CURRENT_BINARY_DIR}/render_ctl
  -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/render_ctl.cmake")
set_tests_properties(awva_render.ctl_round_trip PROPERTIES LABELS unit)

if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/../docs/README.md")
  add_test(NAME docs.up_to_date COMMAND "${AWVA_DOCS}" "${CMAKE_CURRENT_SOURCE_DIR}/../docs" --check)
  set_tests_properties(docs.up_to_date PROPERTIES LABELS unit)
endif()

# The golden renders (sdk/tests/goldens/renders.txt): every engine and preset on the scripted
# performances and on the MIDI phrases (MPE, MIDI 2.0, a controller's own sensors), and every
# engine on the phrases in mono too, at the default control rate and at 500 Hz, each checked against its FNV-1a 64 hash: a change of any engine's output or of the
# MIDI mapping fails here. Each is held to its levels too (tests/goldens/levels.txt, never louder:
# its true peak at most 0.1 dB over its baseline's, its RMS within 0.5 dB of it; the baselines a log
# of sections, each with the reason it was accepted). Only a build of the SDK itself (a project that
# includes it may add engines of its own). After an intended change: tools/goldens/update.sh <build
# dir>, with --reason "<why>" when a render's levels moved past those (and say so in the commit).
if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  set(_golden_dir "${CMAKE_CURRENT_SOURCE_DIR}/tests/goldens")
  set(_golden_file "${_golden_dir}/renders.txt")
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${_golden_file}")
  if(EXISTS "${_golden_file}")
    file(STRINGS "${_golden_file}" _golden_lines REGEX "^[^#]")
  else()
    set(_golden_lines "")
  endif()
  foreach(l IN LISTS _golden_lines)
    if(l MATCHES "^([^ ]+) ([0-9a-f]+)$")
      set("_golden_${CMAKE_MATCH_1}" "${CMAKE_MATCH_2}")
    endif()
  endforeach()
  function(_golden name)
    if(DEFINED "_golden_${name}")
      set(h "${_golden_${name}}")
    else()
      set(h missing)
    endif()
    add_test(NAME ${name} COMMAND "${AWVA_RENDER}" --nv 10 --check --golden-name ${name} --expect ${h}
      --levels "${_golden_dir}/levels.txt" ${ARGN})
    set_tests_properties(${name} PROPERTIES LABELS golden)
  endfunction()
  foreach(v IN LISTS AWVA_ENGINES)
    set(np "${AWVA_ENGINE_${v}_PRESETS}")
    set(presets none)
    if(np)
      math(EXPR last "${np} - 1")
      set(presets "")
      foreach(p RANGE ${last})
        list(APPEND presets ${p})
      endforeach()
    endif()
    foreach(p IN LISTS presets)
      if(p STREQUAL "none")
        set(tag "${v}")
        set(parg "")
      else()
        set(tag "${v}.p${p}")
        set(parg --preset ${p})
      endif()
      _golden(golden.${tag}.default --engine ${v} ${parg} --ctl "${AWVA_PERFORMANCE_DIR}/default.ctl")
      if(np) # each preset on the MIDI phrases (the default preset's: golden.<engine>.<phrase>, below)
        foreach(ph IN ITEMS mpe midi2 sensor)
          _golden(golden.${tag}.${ph} --engine ${v} ${parg} --ump "${_golden_dir}/${ph}.ump")
        endforeach()
      endif()
    endforeach()
    if(v IN_LIST AWVA_PERFORMANCES) # its own performance, tools/harness/perf_<v>.h
      _golden(golden.${v}.perf --engine ${v} --ctl "${AWVA_PERFORMANCE_DIR}/${v}.ctl")
    endif()
    # the MIDI phrases at the default control rate (every block) and at an embedded host's 500 Hz
    foreach(ph IN ITEMS mpe midi2 sensor)
      _golden(golden.${v}.${ph} --engine ${v} --ump "${_golden_dir}/${ph}.ump")
      _golden(golden.${v}.${ph}.mono --engine ${v} --ump "${_golden_dir}/${ph}.ump" --mono)
      _golden(golden.${v}.${ph}.500hz --engine ${v} --ump "${_golden_dir}/${ph}.ump" --control-hz 500)
      _golden(golden.${v}.${ph}.mono.500hz --engine ${v} --ump "${_golden_dir}/${ph}.ump" --mono --control-hz 500)
    endforeach()
  endforeach()
  _golden(golden.va.p5.fx --engine va --preset 5 --ctl "${AWVA_PERFORMANCE_DIR}/default.ctl" --fx)
endif()

# the engine components (component/: the C ABI, each engine as its own library)
add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../component" "${CMAKE_CURRENT_BINARY_DIR}/component")

# the C++ path: the tests' own engines in C++ (tests/test_engines.h) as component libraries, made by
# awva_add_component as an embedded host makes its own (their declared defaults their tables';
# their conformance tables its export awva_conformance()), the suites on
# each: contract.test_plain.* (parameters and their text), contract.test_both.* (two regions,
# init_writes_memory), conformance.<t>.* (the defaults bit for bit among them)
foreach(t IN ITEMS test_plain test_both)
  set(AWVA_ENGINE_${t}_TRAITS "${CMAKE_CURRENT_SOURCE_DIR}/tests/test_engines.h")
  awva_add_component(nsc_${t} ${t} SHARED)
  set_target_properties(nsc_${t} PROPERTIES OUTPUT_NAME ${t} PREFIX "" LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/test_engines"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/test_engines" ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/test_engines")
  if(APPLE)
    target_link_options(nsc_${t} PRIVATE -Wl,-exported_symbol,_nsc_entry -Wl,-exported_symbol,_awva_conformance)
  endif()
  awva_contract_tests(contract.${t}. "$<TARGET_FILE:nsc_${t}>" KNOWN ${AWVA_KNOWN_${t}} LABELS "contract;unit")
  awva_conformance_tests("conformance.${t}." "$<TARGET_FILE:nsc_${t}>" LABELS "conformance;unit")
endforeach()

# the examples (examples/: a C host of a component library, an MPE file through the SDK)
if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/../examples/CMakeLists.txt")
  add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/../examples" "${CMAKE_CURRENT_BINARY_DIR}/examples")
endif()
