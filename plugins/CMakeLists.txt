# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The awva plugins: every awva engine component (awva/component, nsc.h) as a CLAP, and through
# clap-wrapper (Sorbet AI's fork, the submodule third_party/clap-wrapper: docs/forked_dependencies.md)
# as a VST3 (Windows, macOS, Linux) and an AUv2 (macOS), all from the one generic plugin in Rust
# (awva-plugin/, in the hosts' Cargo workspace, ../Cargo.toml: clack for CLAP, its editor on baseview
# and tiny-skia), on the engines of this repository (its rust/, sdk/, component/ and presets/): an engine
# change is in the plugins' next build.
#
#   awva_plugin_cargo      cargo: each engine's plugin as a static library with its clap_entry
#                          (awva-plugin's example awva_plugin_<engine>, the profile "plugin" of the
#                          hosts' workspace: ../Cargo.toml), and editor_shot
#   awva_<engine>_clap     awva_<engine>.clap
#   awva_<engine>_vst3     awva_<engine>.vst3
#   awva_<engine>_auv2     awva_<engine>.component (macOS)
#   clap_host_test         the CLI CLAP host the proofs run (tests/clap_host_test.cpp)
#   vst3_host_test         the CLI VST3 host (tests/vst3_host_test.cpp); au_host_test the AU's (macOS)
#   ctest -L plugin        per engine: info, the default scripted performance (its controls file)
#                          bit for bit against awva_render --ctl,
#                          UMP and MIDI 1.0 bit for bit against the engine's component library, CLAP notes,
#                          20 overlapping CLAP notes (one NOTE_END each, per-note brightness), a MIDI
#                          file bit for bit against awva_render --midi, the expressive performances
#                          through each format's own events bit for bit against awva_render --ump;
#                          awva-plugin's own tests (cargo test); the editor's screenshots and its
#                          host test
#   awva_bench             the CPU load and latency table of every engine and format (tools/bench.sh)
cmake_minimum_required(VERSION 3.25)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>") # one runtime with clap-wrapper's
set(CMAKE_OSX_ARCHITECTURES "arm64;x86_64" CACHE STRING "universal")
set(CMAKE_OSX_DEPLOYMENT_TARGET 11.0 CACHE STRING "")
# the version: awva's one (the hosts' workspace, ../Cargo.toml: the plugins', the app's, the release tag's)
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml" _v REGEX "^version = \"[0-9.]+\"$" LIMIT_COUNT 1)
string(REGEX REPLACE "^version = \"([0-9.]+)\"$" "\\1" AWVA_HOSTS_VERSION "${_v}")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml")
project(awva_plugins VERSION ${AWVA_HOSTS_VERSION} LANGUAGES C CXX)
if(APPLE)
  enable_language(OBJC OBJCXX)
endif()
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# awva: this repository. The components' version and the packages' awva commit are git's at the
# configure (tools/commit.cmake, awva_commit): configured again at the next build after
# a commit or a checkout (HEAD's reflog changes)
cmake_path(GET CMAKE_CURRENT_SOURCE_DIR PARENT_PATH AWVA_DIR)
find_package(Git QUIET)
if(GIT_FOUND)
  execute_process(COMMAND "${GIT_EXECUTABLE}" -C "${AWVA_DIR}" rev-parse --path-format=absolute --git-path logs/HEAD
    OUTPUT_VARIABLE _log OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
  if(_log AND EXISTS "${_log}")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${_log}")
  endif()
endif()
set(CLAP_SDK_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/deps/clap-1.2.10" CACHE PATH "")
set(VST3_SDK_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/deps/vst3sdk-3.8.0" CACHE PATH "")
set(AUDIOUNIT_SDK_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/deps/AudioUnitSDK-1.1.0" CACHE PATH "")
foreach(_d CLAP_SDK_ROOT VST3_SDK_ROOT)
  if(NOT EXISTS "${${_d}}")
    message(FATAL_ERROR "${_d}=${${_d}} doesn't exist (fetch_deps.sh, at the repository root)")
  endif()
endforeach()

# --- awva: the engines and their component libraries, awva's programs, the scripted performances ------
add_subdirectory("${AWVA_DIR}/dsp" awva/dsp)
add_library(awva_host_options INTERFACE)
target_compile_options(awva_host_options INTERFACE -Wall -Wextra)
enable_testing()
add_subdirectory("${AWVA_DIR}/sdk" awva/sdk EXCLUDE_FROM_ALL) # (only what the plugins and proofs use is built)
# the reference renderer (AWVA_RENDER) and the scripted performances' controls files (AWVA_PERFORMANCE_DIR)
include("${AWVA_DIR}/tools/harness/performances.cmake")
awva_programs()
awva_performance_files()

# --- clap-wrapper (the submodule): its functions only -------------------------------------------------
set(CLAP_WRAPPER_DIR "${CMAKE_CURRENT_SOURCE_DIR}/third_party/clap-wrapper")
if(NOT EXISTS "${CLAP_WRAPPER_DIR}/CMakeLists.txt")
  message(FATAL_ERROR "no ${CLAP_WRAPPER_DIR} (git submodule update --init)")
endif()
set(CLAP_WRAPPER_DONT_ADD_TARGETS TRUE)
set(CLAP_WRAPPER_DOWNLOAD_DEPENDENCIES FALSE)
add_subdirectory("${CLAP_WRAPPER_DIR}" clap-wrapper)

# --- the plugin in Rust (awva-plugin): every engine's static library, built by cargo -----------------------
# (the pinned Rust of ../rust-toolchain.toml; the build's target: this PC's, both of a macOS universal
# build, joined by lipo; the components' version, as awva_rust_library's: AWVA_VERSION)
awva_rust_triples(_triples)
awva_commit(_ _awva_version)
find_program(AWVA_CARGO cargo HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
find_program(AWVA_RUSTUP rustup HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
if(NOT AWVA_CARGO)
  message(FATAL_ERROR "no cargo: the plugins are Rust (rustup.rs)")
endif()
if(AWVA_RUSTUP)
  execute_process(COMMAND "${AWVA_RUSTUP}" toolchain install WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" OUTPUT_QUIET ERROR_QUIET)
  execute_process(COMMAND "${AWVA_RUSTUP}" target add ${_triples} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    RESULT_VARIABLE _rc OUTPUT_QUIET ERROR_VARIABLE _err)
  if(NOT _rc EQUAL 0)
    message(FATAL_ERROR "rustup target add ${_triples}: ${_err}")
  endif()
endif()
# the engines awva-plugin has a plugin for (its examples awva_plugin_<engine>): every engine of awva's
file(STRINGS awva-plugin/Cargo.toml _ex REGEX "^name = \"awva_plugin_")
set(AWVA_PLUGIN_RUST "")
foreach(_l IN LISTS _ex)
  string(REGEX REPLACE "^name = \"awva_plugin_([a-z0-9_]+)\".*" "\\1" _e "${_l}")
  list(APPEND AWVA_PLUGIN_RUST ${_e})
endforeach()
set(_ptdir "${CMAKE_BINARY_DIR}/cargo-plugins")
if(WIN32)
  set(_lib_pre "")
  set(_lib_suf ".lib")
  set(_exe ".exe")
else()
  set(_lib_pre "lib")
  set(_lib_suf ".a")
  set(_exe "")
endif()
set(_env "AWVA_VERSION=${_awva_version}")
if(APPLE AND CMAKE_OSX_DEPLOYMENT_TARGET)
  list(APPEND _env "MACOSX_DEPLOYMENT_TARGET=${CMAKE_OSX_DEPLOYMENT_TARGET}")
endif()
set(AWVA_CARGO_JOBS 4 CACHE STRING "cargo's parallel jobs")
set(_cargo_cmds "")
set(_cargo_out "")
foreach(_t IN LISTS _triples)
  list(APPEND _cargo_cmds COMMAND "${CMAKE_COMMAND}" -E env ${_env} "${AWVA_CARGO}" build --quiet --profile plugin --locked -p awva-plugin
    --examples --target ${_t} --target-dir "${_ptdir}" -j ${AWVA_CARGO_JOBS})
endforeach()
list(GET _triples 0 _t0)
set(AWVA_EDITOR_SHOT "${_ptdir}/${_t0}/plugin/examples/editor_shot${_exe}")
list(APPEND _cargo_out "${AWVA_EDITOR_SHOT}")
foreach(v IN LISTS AWVA_PLUGIN_RUST)
  set(_n "${_lib_pre}awva_plugin_${v}${_lib_suf}")
  set(_libs "")
  foreach(_t IN LISTS _triples)
    list(APPEND _libs "${_ptdir}/${_t}/plugin/examples/${_n}")
  endforeach()
  list(LENGTH _libs _nl)
  if(_nl GREATER 1)
    set(AWVA_PLUGIN_LIB_${v} "${_ptdir}/universal/${_n}")
    list(APPEND _cargo_cmds COMMAND "${CMAKE_COMMAND}" -E make_directory "${_ptdir}/universal"
      COMMAND lipo -create ${_libs} -output "${AWVA_PLUGIN_LIB_${v}}")
  else()
    set(AWVA_PLUGIN_LIB_${v} "${_libs}")
  endif()
  list(APPEND _cargo_out "${AWVA_PLUGIN_LIB_${v}}")
endforeach()
# (every build: cargo knows what changed)
add_custom_target(awva_plugin_cargo ${_cargo_cmds} BYPRODUCTS ${_cargo_out} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
  COMMENT "cargo: the plugins in Rust (awva-plugin, ${_triples})" VERBATIM)
# what a Rust static library links (Rust's std; the editor's window and drawing) and how a module keeps
# and exports its clap_entry (the host's, and clap-wrapper's VST3 and AU find it in their own module)
if(WIN32)
  set(AWVA_PLUGIN_SYSLIBS kernel32 ntdll userenv ws2_32 dbghelp synchronization)
  set(_keep "LINKER:/INCLUDE:clap_entry" "LINKER:/EXPORT:clap_entry")
elseif(APPLE)
  set(AWVA_PLUGIN_SYSLIBS "-framework CoreFoundation" "-framework Foundation" "-framework AppKit" "-framework CoreGraphics"
    "-framework QuartzCore" objc iconv)
  set(_keep "LINKER:-u,_clap_entry")
else()
  find_package(Threads REQUIRED)
  set(AWVA_PLUGIN_SYSLIBS Threads::Threads ${CMAKE_DL_LIBS} m rt)
  set(_keep "LINKER:-u,clap_entry")
endif()
# the generated source of a plugin module (its code is the Rust library's)
set(_module_src "${CMAKE_CURRENT_BINARY_DIR}/plugin_module.c")
file(CONFIGURE OUTPUT "${_module_src}" CONTENT "/* generated by CMakeLists.txt: a plugin module's code is its Rust static library's (awva-plugin) */
typedef int awva_plugin_module; /* (a translation unit has a declaration: ISO C, and clap-wrapper's -Wpedantic) */
")

# --- one plugin per engine -----------------------------------------------------------------------------
set(_codes "")
set(AWVA_PLUGIN_BUNDLES "")
set(_au_targets "")
foreach(v IN LISTS AWVA_ENGINES) # (every engine of awva: a new one is a plugin at the next configure)
  # the AU subtype: the id's first four letters, the first capitalised, "_" filling ("va" -> Va__)
  string(SUBSTRING "${v}____" 0 4 _code)
  string(SUBSTRING "${_code}" 0 1 _c0)
  string(SUBSTRING "${_code}" 1 3 _c1)
  string(TOUPPER "${_c0}" _c0)
  set(_code "${_c0}${_c1}")
  if(_code IN_LIST _codes)
    message(FATAL_ERROR "the AU subtype ${_code} of ${v} is another engine's too: give it one")
  endif()
  list(APPEND _codes ${_code})
  set(AWVA_AU_SUBTYPE_${v} ${_code})

  # the engine's plugin: awva-plugin's static library for it, with its clap_entry
  if(NOT v IN_LIST AWVA_PLUGIN_RUST)
    message(FATAL_ERROR "the engine ${v} has no plugin: add it to awva-plugin/Cargo.toml (an example awva_plugin_${v}, its engine a dev-dependency) and awva-plugin/engines/${v}.rs")
  endif()
  add_library(awva_${v}_impl INTERFACE)
  target_link_libraries(awva_${v}_impl INTERFACE "${AWVA_PLUGIN_LIB_${v}}" ${AWVA_PLUGIN_SYSLIBS})
  target_link_options(awva_${v}_impl INTERFACE ${_keep})

  # the CLAP: the library whole (clap_entry is what the host looks for)
  add_library(awva_${v}_clap MODULE "${_module_src}")
  target_link_libraries(awva_${v}_clap PRIVATE awva_${v}_impl)
  add_dependencies(awva_${v}_clap awva_plugin_cargo)
  if(APPLE)
    set_target_properties(awva_${v}_clap PROPERTIES OUTPUT_NAME awva_${v} BUNDLE TRUE BUNDLE_EXTENSION clap
      MACOSX_BUNDLE_GUI_IDENTIFIER com.sorbet-ai.awva.${v} MACOSX_BUNDLE_BUNDLE_VERSION ${PROJECT_VERSION}
      MACOSX_BUNDLE_SHORT_VERSION_STRING ${PROJECT_VERSION})
    target_link_options(awva_${v}_clap PRIVATE -Wl,-exported_symbol,_clap_entry)
  else()
    set_target_properties(awva_${v}_clap PROPERTIES OUTPUT_NAME awva_${v} PREFIX "" SUFFIX ".clap")
    if(NOT WIN32) # (Linux: clap_entry alone leaves the module)
      target_link_options(awva_${v}_clap PRIVATE "LINKER:--version-script=${CMAKE_CURRENT_SOURCE_DIR}/clap.version")
    endif()
  endif()

  # the VST3 and the AUv2: clap-wrapper around the same implementation, linked in
  add_library(awva_${v}_vst3 MODULE "${_module_src}")
  target_link_libraries(awva_${v}_vst3 PRIVATE awva_${v}_impl)
  add_dependencies(awva_${v}_vst3 awva_plugin_cargo)
  # (in the build directory; on Windows the VST3 folder bundle, awva_<engine>.vst3/Contents/x86_64-win/)
  if(NOT WIN32 AND NOT APPLE)
    target_link_options(awva_${v}_vst3 PRIVATE "LINKER:--version-script=${CMAKE_CURRENT_SOURCE_DIR}/clap.version")
  endif()
  target_add_vst3_wrapper(TARGET awva_${v}_vst3 OUTPUT_NAME "awva_${v}" ASSET_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}"
    SUPPORTS_ALL_NOTE_EXPRESSIONS TRUE BUNDLE_IDENTIFIER com.sorbet-ai.awva.${v}.vst3 BUNDLE_VERSION ${PROJECT_VERSION})
  list(APPEND AWVA_PLUGIN_BUNDLES awva_${v}_clap awva_${v}_vst3)
  if(APPLE)
    add_library(awva_${v}_auv2 MODULE "${_module_src}")
    target_link_libraries(awva_${v}_auv2 PRIVATE awva_${v}_impl)
    add_dependencies(awva_${v}_auv2 awva_plugin_cargo)
    # its description from the built CLAP (the AU's name, description and version are the CLAP
    # descriptor's, so the component's; the codes from awva-plugin's AU info factory); its bundle
    # awva_<engine>.component
    target_add_auv2_wrapper(TARGET awva_${v}_auv2 OUTPUT_NAME "awva_${v}" CLAP_TARGET_FOR_CONFIG awva_${v}_clap
      BUNDLE_IDENTIFIER com.sorbet-ai.awva.${v}.component BUNDLE_VERSION ${PROJECT_VERSION}
      MANUFACTURER_NAME "Sorbet AI" MANUFACTURER_CODE Awva)
    list(APPEND _au_targets awva_${v}_auv2)
  endif()
endforeach()
add_custom_target(awva_plugins DEPENDS ${AWVA_PLUGIN_BUNDLES})
# the AU codes, for tests/auval_mac.sh and the validators
set(_au "")
foreach(v IN LISTS AWVA_ENGINES)
  string(APPEND _au "${v} aumu ${AWVA_AU_SUBTYPE_${v}} Awva\n")
endforeach()
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/au_codes.txt" "${_au}")

# --- the proofs ------------------------------------------------------------------------------------------
# a proof's performance is computed on both of its sides (tests/test_midi.h: make_test_midi and
# clap_host_test; tests/expressive.h: make_expressive and every host test): no FMA contraction, the
# same numbers in each
add_library(awva_plugin_test_options INTERFACE)
target_compile_options(awva_plugin_test_options INTERFACE -ffp-contract=off)
add_executable(make_test_midi tests/make_test_midi.cpp)
target_link_libraries(make_test_midi PRIVATE awva_plugin_test_options awva_host_options)
target_compile_definitions(make_test_midi PRIVATE $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS>)
add_executable(make_expressive tests/make_expressive.cpp)
target_include_directories(make_expressive PRIVATE "${AWVA_DIR}/component/include") # (expressive.h: awva_fx.h)
target_link_libraries(make_expressive PRIVATE awva_plugin_test_options awva_rs)
target_compile_definitions(make_expressive PRIVATE $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS>)
add_executable(clap_host_test tests/clap_host_test.cpp tests/clap_host_proofs.cpp tests/clap_host_notes.cpp tests/clap_host_bench.cpp
  tests/clap_host_info.cpp tests/clap_host_stress.cpp) # (the shared host: tests/clap_host.h)
target_include_directories(clap_host_test PRIVATE "${CLAP_SDK_ROOT}/include" "${AWVA_DIR}/component/include" include)
# (awva_rs: the master effects, tests/expressive.h through_fx)
target_link_libraries(clap_host_test PRIVATE awva_plugin_test_options awva_host_options awva_rs ${CMAKE_DL_LIBS})
target_compile_definitions(clap_host_test PRIVATE $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS>)
add_dependencies(clap_host_test awva_programs awva_performance_files nsc_components make_test_midi make_expressive)

# the component ABI's conformance (awva's awva_conformance, docs/conformance.md) on each engine's
# component as the plugins build it: the same awva_add_component, here as a loadable library. A
# component change that breaks the ABI contract fails this CI too. The engines' known failures are
# awva's own (sdk/tests/known_failures.cmake), reported as warnings as they are there.
include("${AWVA_DIR}/sdk/tests/known_failures.cmake")
add_custom_target(awva_plugin_conformance ALL)
add_dependencies(awva_plugin_conformance awva_programs)
# editor_shot: the editor rendered offscreen, every view in both themes (the screenshots; ctest
# plugin.editor_shot.<engine>: awva-plugin's example, cargo builds it)
file(MAKE_DIRECTORY "${CMAKE_BINARY_DIR}/editor_shots")
foreach(v IN ITEMS bowed va)
  if(v IN_LIST AWVA_ENGINES)
    add_test(NAME plugin.editor_shot.${v} COMMAND "${AWVA_EDITOR_SHOT}" ${v} "${CMAKE_BINARY_DIR}/editor_shots")
    set_tests_properties(plugin.editor_shot.${v} PROPERTIES LABELS plugin)
  endif()
endforeach()

# editor_host_test: the editor through the CLAP gui extension, as a host uses it (Windows: a knob dragged
# in a hidden window must reach the host as a gesture and values)
# (the editor's size and layout: tests/design_tokens.h, generated with the editor's tokens)
add_executable(editor_host_test tests/editor_host_test.cpp)
target_include_directories(editor_host_test PRIVATE "${CLAP_SDK_ROOT}/include" tests)
target_link_libraries(editor_host_test PRIVATE ${CMAKE_DL_LIBS})
if(NOT WIN32 AND NOT APPLE) # Linux: the host's own X connection and window
  find_package(PkgConfig REQUIRED)
  pkg_check_modules(AWVA_X11 REQUIRED IMPORTED_TARGET x11)
  target_link_libraries(editor_host_test PRIVATE PkgConfig::AWVA_X11)
endif()
foreach(v IN ITEMS bowed va)
  if(v IN_LIST AWVA_ENGINES)
    add_dependencies(editor_host_test awva_${v}_clap)
    if(APPLE)
      set(_clap "$<TARGET_BUNDLE_DIR:awva_${v}_clap>")
    else()
      set(_clap "$<TARGET_FILE:awva_${v}_clap>")
    endif()
    add_test(NAME plugin.${v}.editor COMMAND editor_host_test "${_clap}")
    set_tests_properties(plugin.${v}.editor PROPERTIES LABELS plugin)
  endif()
endforeach()

# vst3_host_test: a minimal VST3 host (the VST3 SDK's hosting module): the preset list, the expressive
# proof, the bench
set(_vh "${VST3_SDK_ROOT}/public.sdk/source/vst/hosting")
add_executable(vst3_host_test tests/vst3_host_test.cpp "${_vh}/module.cpp" "${_vh}/hostclasses.cpp" "${_vh}/pluginterfacesupport.cpp"
  "${_vh}/eventlist.cpp" "${_vh}/parameterchanges.cpp"
  "${VST3_SDK_ROOT}/public.sdk/source/vst/utility/stringconvert.cpp" "${VST3_SDK_ROOT}/public.sdk/source/common/commonstringconvert.cpp"
  "${VST3_SDK_ROOT}/public.sdk/source/vst/vstinitiids.cpp" "${VST3_SDK_ROOT}/pluginterfaces/base/funknown.cpp"
  "${VST3_SDK_ROOT}/pluginterfaces/base/coreiids.cpp"
  $<$<PLATFORM_ID:Darwin>:${_vh}/module_mac.mm> $<$<PLATFORM_ID:Windows>:${_vh}/module_win32.cpp> $<$<PLATFORM_ID:Linux>:${_vh}/module_linux.cpp>)
target_include_directories(vst3_host_test PRIVATE "${VST3_SDK_ROOT}" "${AWVA_DIR}/component/include")
target_link_libraries(vst3_host_test PRIVATE awva_plugin_test_options awva_rs) # (awva_rs: the master effects, tests/expressive.h through_fx)
set_target_properties(vst3_host_test PROPERTIES CXX_STANDARD 17)
if(APPLE)
  target_link_libraries(vst3_host_test PRIVATE "-framework CoreFoundation" "-framework Foundation")
  set_source_files_properties("${_vh}/module_mac.mm" PROPERTIES COMPILE_FLAGS "-fobjc-arc")
else()
  target_compile_definitions(vst3_host_test PRIVATE _CRT_SECURE_NO_WARNINGS)
endif()
# au_host_test: a minimal AU host (AudioToolbox; the AU registered in this process only, never installed)
if(APPLE)
  add_executable(au_host_test tests/au_host_test.cpp)
  target_include_directories(au_host_test PRIVATE "${AWVA_DIR}/component/include")
  target_link_libraries(au_host_test PRIVATE awva_plugin_test_options awva_rs)
  target_link_libraries(au_host_test PRIVATE "-framework AudioToolbox" "-framework CoreAudio" "-framework CoreMIDI"
    "-framework CoreFoundation")
endif()
set(_xp -DOUT=${CMAKE_CURRENT_BINARY_DIR}/proof "-DRENDER=${AWVA_RENDER}" "-DMAKE=$<TARGET_FILE:make_expressive>"
  "-DCLAP_HOST=$<TARGET_FILE:clap_host_test>")
set(_bench_cmds "")
foreach(v IN LISTS AWVA_ENGINES)
  add_dependencies(clap_host_test awva_${v}_clap)
  add_dependencies(vst3_host_test awva_${v}_vst3)
  if(APPLE)
    add_dependencies(au_host_test awva_${v}_auv2_signed)
  endif()
  if(APPLE)
    set(_clap "$<TARGET_BUNDLE_DIR:awva_${v}_clap>")
  else()
    set(_clap "$<TARGET_FILE:awva_${v}_clap>")
  endif()
  set(_lib "$<TARGET_FILE:nsc_${v}>")
  add_test(NAME plugin.${v}.info COMMAND clap_host_test info "${_clap}" "${_lib}" "${AWVA_DIR}/presets/${v}")
  add_test(NAME plugin.${v}.perf COMMAND "${CMAKE_COMMAND}" "-DENGINE=${v}" "-DOUT=${CMAKE_CURRENT_BINARY_DIR}/proof"
    "-DRENDER=${AWVA_RENDER}" "-DHOST=$<TARGET_FILE:clap_host_test>" "-DCLAP=${_clap}" "-DCTL=${AWVA_PERFORMANCE_DIR}/default.ctl"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/perf_proof.cmake")
  add_test(NAME plugin.${v}.midi COMMAND "${CMAKE_COMMAND}" "-DENGINE=${v}" "-DOUT=${CMAKE_CURRENT_BINARY_DIR}/proof"
    "-DRENDER=${AWVA_RENDER}" "-DHOST=$<TARGET_FILE:clap_host_test>" "-DCLAP=${_clap}"
    "-DMAKE_MIDI=$<TARGET_FILE:make_test_midi>" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/midi_proof.cmake")
  add_test(NAME plugin.${v}.ump COMMAND clap_host_test ump "${_clap}" "${_lib}")
  add_test(NAME plugin.${v}.notes COMMAND clap_host_test notes "${_clap}")
  add_test(NAME plugin.${v}.stress COMMAND clap_host_test stress "${_clap}" 20)
  awva_add_component(awva_${v}_conformance_lib ${v} MODULE)
  set_target_properties(awva_${v}_conformance_lib PROPERTIES OUTPUT_NAME "conformance_${v}" PREFIX ""
    LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/conformance")
  add_dependencies(awva_plugin_conformance awva_${v}_conformance_lib)
  # (one ctest per check: plugin.<engine>.conformance.<check>)
  awva_conformance_tests("plugin.${v}.conformance." "$<TARGET_FILE:awva_${v}_conformance_lib>" KNOWN ${AWVA_KNOWN_${v}}
    LABELS "plugin;conformance")
  add_test(NAME plugin.${v}.vst3_presets COMMAND vst3_host_test programs "${CMAKE_BINARY_DIR}/awva_${v}.vst3" "${_lib}")
  add_test(NAME plugin.${v}.vst3_rates COMMAND vst3_host_test rates "${CMAKE_BINARY_DIR}/awva_${v}.vst3")
  add_test(NAME plugin.${v}.many COMMAND clap_host_test many "${_clap}" "${_lib}")
  # the expressive performances through each format's own events, against awva_render --ump
  set(_vst3 "${CMAKE_BINARY_DIR}/awva_${v}.vst3")
  add_test(NAME plugin.${v}.expressive.clap COMMAND "${CMAKE_COMMAND}" -DENGINE=${v} -DFORMAT=clap ${_xp} "-DCLAP=${_clap}"
    "-DHOST=$<TARGET_FILE:clap_host_test>" "-DPLUGIN=${_clap}" "-DLIB=${_lib}" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/expressive_proof.cmake")
  add_test(NAME plugin.${v}.expressive.vst3 COMMAND "${CMAKE_COMMAND}" -DENGINE=${v} -DFORMAT=vst3 ${_xp} "-DCLAP=${_clap}"
    "-DHOST=$<TARGET_FILE:vst3_host_test>" "-DPLUGIN=${_vst3}" "-DLIB=${_lib}" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/expressive_proof.cmake")
  set(_expressive plugin.${v}.expressive.clap plugin.${v}.expressive.vst3)
  set(_bench_au "")
  if(APPLE)
    set(_au "$<TARGET_BUNDLE_DIR:awva_${v}_auv2>")
    add_test(NAME plugin.${v}.expressive.au COMMAND "${CMAKE_COMMAND}" -DENGINE=${v} -DFORMAT=au ${_xp} "-DCLAP=${_clap}"
      "-DHOST=$<TARGET_FILE:au_host_test>" "-DPLUGIN=${_au}" "-DLIB=${_lib}" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/expressive_proof.cmake")
    list(APPEND _expressive plugin.${v}.expressive.au)
    set(_bench_au "-DAU_HOST=$<TARGET_FILE:au_host_test>" "-DAU=${_au}")
  endif()
  set_tests_properties(plugin.${v}.info plugin.${v}.perf plugin.${v}.ump plugin.${v}.notes plugin.${v}.many plugin.${v}.midi plugin.${v}.vst3_presets
    ${_expressive} PROPERTIES LABELS plugin)
  list(APPEND _bench_cmds COMMAND "${CMAKE_COMMAND}" -DENGINE=${v} "-DCLAP_HOST=$<TARGET_FILE:clap_host_test>" "-DCLAP=${_clap}" "-DLIB=${_lib}"
    "-DVST3_HOST=$<TARGET_FILE:vst3_host_test>" "-DVST3=${_vst3}" ${_bench_au} "-DOUT=${CMAKE_CURRENT_BINARY_DIR}/bench"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/bench.cmake")
endforeach()
# the CPU load and latency of every engine and format, one at a time (build/bench/<engine>.txt, and
# the table: build/bench/table.md)
string(REPLACE ";" "," _engines "${AWVA_ENGINES}")
add_custom_target(awva_bench ${_bench_cmds}
  COMMAND "${CMAKE_COMMAND}" "-DOUT=${CMAKE_CURRENT_BINARY_DIR}/bench" "-DENGINES=${_engines}" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/bench_table.cmake"
  USES_TERMINAL VERBATIM)
add_dependencies(awva_bench clap_host_test vst3_host_test)
if(APPLE)
  add_dependencies(awva_bench au_host_test)
endif()

# --- the standalone app's core (../app/core: the app's engine, MIDI and audio) ------------------------------
add_subdirectory("${AWVA_DIR}/app/core" app/core)

# clap-wrapper's own libraries are C++17 code (char8_t paths and its fmt break under C++20): every
# target it made in this directory and its own
get_directory_property(_here BUILDSYSTEM_TARGETS)
get_directory_property(_wrap DIRECTORY "${CLAP_WRAPPER_DIR}" BUILDSYSTEM_TARGETS)
foreach(_t IN LISTS _here _wrap)
  if(_t MATCHES "clap-wrapper|base-sdk|build-helper|_auv2|_vst3$|filesystem|^sdk_|^pluginterfaces|^base$|^vst3")
    set_target_properties(${_t} PROPERTIES CXX_STANDARD 17)
  endif()
endforeach()

# macOS: the bundles signed ad hoc as a whole (the linker signs only the binary; the AU registrar
# skips a component whose resources aren't sealed). An AU is signed after clap-wrapper's
# <target>-info-plist has put its Info.plist in (again after a re-configure), whenever that or the
# binary changed.
if(APPLE)
  foreach(_b IN LISTS AWVA_PLUGIN_BUNDLES)
    add_custom_command(TARGET ${_b} POST_BUILD COMMAND codesign --force --deep --sign - "$<TARGET_BUNDLE_DIR:${_b}>" VERBATIM)
  endforeach()
  foreach(_b IN LISTS _au_targets)
    set(_signed "${CMAKE_CURRENT_BINARY_DIR}/${_b}.signed")
    add_custom_command(OUTPUT "${_signed}"
      COMMAND codesign --force --deep --sign - "$<TARGET_BUNDLE_DIR:${_b}>"
      COMMAND "${CMAKE_COMMAND}" -E touch "${_signed}"
      DEPENDS "$<TARGET_FILE:${_b}>" "${CMAKE_CURRENT_BINARY_DIR}/${_b}-build-helper-output/auv2_Info.plist.copied" VERBATIM)
    add_custom_target(${_b}_signed ALL DEPENDS "${_signed}")
    add_dependencies(${_b}_signed ${_b}-info-plist)
    add_dependencies(awva_plugins ${_b}_signed)
  endforeach()
endif()
