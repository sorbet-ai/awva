# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
# awva_dsp: the engine contract in C++ and the DSP shared with C++ (no HAL, no libm calls, no heap,
# no globals): what an embedded host builds its own engine with (the firmware's strisy), the master
# effects, and the MIDI side's headers the SDK and the hosts include. Header only on purpose: an
# engine is static inline and compiles into the one translation unit that runs it.
#   awva/engine.h           the contract: VoiceEngine, Effect, NoteControls, EngineInfo
#   awva/adapter.h          an engine header in the adapter's shape (namespace <name>: Engine, its functions) as a VoiceEngine
#   awva/engine_set.h       a compile-time set of engines (a host that switches between them)
#   awva/effects/fx.h       the master effects as an Effect: awva::dsp::effects::fx
#   awva/{controls,params,dspmath,svf}.h   the shared helpers
# awva's engines are Rust (../rust/engines/<name>, components: awva-rs, rust/awva_rust.cmake).
add_library(awva_dsp INTERFACE)
add_library(awva::dsp ALIAS awva_dsp)
target_include_directories(awva_dsp INTERFACE "${CMAKE_CURRENT_SOURCE_DIR}/include")
target_compile_features(awva_dsp INTERFACE cxx_std_20)

# The engines: every ../rust/engines/<name> (Rust, a component), by name.
#   AWVA_ENGINES                 the names
#   AWVA_RUST_ENGINES            the same (awva's engines are all Rust)
#   AWVA_ENGINE_<name>_RUST      ON
#   AWVA_ENGINE_<name>_HEADER    the engine's crate (rust/engines/<name>)
#   AWVA_ENGINE_<name>_PRESETS   its preset files' count (presets/<name>; empty: no presets)
# A project that adds an engine of its own in C++ (an embedded host's) lists it in AWVA_ENGINES and
# sets its AWVA_ENGINE_<name>_TRAITS (its traits header as included), _HEADER and _PRESETS: the
# SDK's registry, the target renders and the contract suite take it as a C++ engine.
set(_voices "")
include("${CMAKE_CURRENT_SOURCE_DIR}/../rust/awva_rust.cmake")
foreach(v IN LISTS AWVA_RUST_ENGINES)
  file(GLOB _pf "${CMAKE_CURRENT_SOURCE_DIR}/../presets/${v}/*.preset.json")
  list(LENGTH _pf np)
  if(np EQUAL 0)
    set(np "")
  endif()
  set(AWVA_ENGINE_${v}_RUST ON PARENT_SCOPE)
  set(AWVA_ENGINE_${v}_HEADER "rust/engines/${v}" PARENT_SCOPE)
  set(AWVA_ENGINE_${v}_TRAITS "" PARENT_SCOPE)
  set(AWVA_ENGINE_${v}_PRESETS "${np}" PARENT_SCOPE)
  list(APPEND _voices ${v})
endforeach()
list(SORT _voices)
set(AWVA_RUST_ENGINES "${AWVA_RUST_ENGINES}" PARENT_SCOPE)
set(AWVA_ENGINES "${_voices}" PARENT_SCOPE)
# a new engine: configure again
set_property(DIRECTORY "${PROJECT_SOURCE_DIR}" APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/../rust/engines")

# awva_engine_defines(<out-var> <voice>): the defines that select one C++ engine (a project's own,
# with its AWVA_ENGINE_<voice>_TRAITS) where a single one is compiled (an embedded build with one
# engine, the target renders): SYNTH_ENGINE_HEADER, SYNTH_VOICE_NS. An engine in Rust has no traits
# header: it is a component (awva_add_component, a board module).
function(awva_engine_defines out voice)
  set(_t "${AWVA_ENGINE_${voice}_TRAITS}")
  if(NOT _t)
    message(FATAL_ERROR "awva_engine_defines(${voice}): not a C++ engine (no AWVA_ENGINE_${voice}_TRAITS)")
  endif()
  set(${out} "SYNTH_ENGINE_HEADER=\"${_t}\"" "SYNTH_VOICE_NS=${voice}" PARENT_SCOPE)
endfunction()
