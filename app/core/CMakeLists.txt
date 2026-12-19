# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The awva app's core is Rust: the crate awva-core (this folder; Cargo.toml), in the app's cargo
# workspace (../Cargo.toml). The plugins' build (the same toolchain and awva) makes what the app's
# checks need from it, so the app plays what the plugins play:
#   app/engines/<id>.*     the built-in engines: awva's package libraries (package_lib_<id>: the board's
#                          MIDI table sizes, the PC image a package carries), beside the app
#   app/awva_app_cli, app/render_equal   the core's CLI and the app-against-plugin check (cargo build
#                          -p awva-core, with the app's pinned Rust: ../rust-toolchain.toml; this PC's
#                          processor only)
#   ctest -L app           app.<engine>.equals_plugin: every engine's output in the app's core against
#                          its CLAP's, bit for bit; app.smoke: the live path on the null sink
# Targets: awva_app (all of it), awva_app_cli (the same: the CLI with the engines it lists).
#   AWVA_CARGO        cargo (default: found on the PATH, then ~/.cargo/bin)
#   AWVA_CARGO_JOBS   cargo's parallel jobs (default 4)
set(AWVA_APP_OUT "${CMAKE_BINARY_DIR}/app")

# the built-in engines: every awva engine's package library (awva's awva_add_package_library: the
# board's MIDI table sizes, the one PC image every host loads, as in a package)
set(_copies "")
set(_libs_built "")
foreach(v IN LISTS AWVA_ENGINES)
  if(NOT TARGET package_lib_${v})
    message(FATAL_ERROR "awva's package_lib_${v} is missing: the app's built-ins need Python 3 (awva's packages)")
  endif()
  list(APPEND _copies COMMAND "${CMAKE_COMMAND}" -E copy_if_different "$<TARGET_FILE:package_lib_${v}>" "${AWVA_APP_OUT}/engines/")
  list(APPEND _libs_built package_lib_${v})
endforeach()
add_custom_target(awva_app_engines ALL COMMAND "${CMAKE_COMMAND}" -E make_directory "${AWVA_APP_OUT}/engines" ${_copies} VERBATIM)
add_dependencies(awva_app_engines ${_libs_built})

# the core's executables, by cargo (it skips what is up to date), into app/
if(NOT AWVA_CARGO)
  find_program(AWVA_CARGO cargo HINTS "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
endif()
if(NOT AWVA_CARGO)
  message(FATAL_ERROR "no cargo: the app's core is Rust (rustup.rs; AWVA_CARGO=<path>)")
endif()
set(AWVA_CARGO_JOBS 4 CACHE STRING "cargo's parallel jobs")
set(_cargo_out "${CMAKE_CURRENT_SOURCE_DIR}/../target/release")
set(_exe "${CMAKE_EXECUTABLE_SUFFIX}")
add_custom_target(awva_app_rust ALL
  COMMAND "${AWVA_CARGO}" build --release --locked -p awva-core --bins -j ${AWVA_CARGO_JOBS}
  COMMAND "${CMAKE_COMMAND}" -E make_directory "${AWVA_APP_OUT}"
  COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${_cargo_out}/awva_app_cli${_exe}" "${_cargo_out}/render_equal${_exe}" "${AWVA_APP_OUT}/"
  BYPRODUCTS "${AWVA_APP_OUT}/awva_app_cli${_exe}" "${AWVA_APP_OUT}/render_equal${_exe}"
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/.." USES_TERMINAL VERBATIM)
add_custom_target(awva_app ALL DEPENDS awva_app_engines awva_app_rust)
add_custom_target(awva_app_cli DEPENDS awva_app_engines awva_app_rust)

add_test(NAME app.smoke COMMAND "${AWVA_APP_OUT}/awva_app_cli${_exe}" smoke --engine builtin:va --seconds 3 --probe "${CMAKE_CURRENT_BINARY_DIR}/smoke.wav"
  --builtin "${AWVA_APP_OUT}/engines" --engines "${CMAKE_CURRENT_BINARY_DIR}/no-packages")
set_tests_properties(app.smoke PROPERTIES LABELS app)
foreach(v IN LISTS AWVA_ENGINES)
  if(APPLE)
    set(_clap "$<TARGET_BUNDLE_DIR:awva_${v}_clap>")
  else()
    set(_clap "$<TARGET_FILE:awva_${v}_clap>")
  endif()
  add_test(NAME app.${v}.equals_plugin COMMAND "${AWVA_APP_OUT}/render_equal${_exe}" "${_clap}" "$<TARGET_FILE:package_lib_${v}>")
  set_tests_properties(app.${v}.equals_plugin PROPERTIES LABELS app)
endforeach()
