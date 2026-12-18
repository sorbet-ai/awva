# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The awva app's core (awva_app.h), built by the plugins' build (the same toolchain and awva), so the
# app plays what the plugins play:
#   awva_app_core          the shared library the app's UI loads (app/awva-app: its C ABI)
#   app/engines/<id>.*     the built-in engines: awva's package libraries (package_lib_<id>: the board's
#                          MIDI table sizes, the PC image a package carries), beside the core
#   awva_app_cli           the core without the UI: list, smoke (the null sink), render
#   ctest -L app           the core's checks, the smoke run, and the app's output against each plugin's
# audio and MIDI: ioquay (third_party/ioquay, Sorbet AI's native audio and MIDI library, a submodule
# pinned by commit; IOQ_DIR another checkout of it), static, inside the core
set(IOQ_DIR "${CMAKE_CURRENT_SOURCE_DIR}/third_party/ioquay" CACHE PATH "ioquay's source")
set(IOQ_SHARED OFF CACHE BOOL "" FORCE)
set(IOQ_CHECK OFF CACHE BOOL "" FORCE)
add_subdirectory("${IOQ_DIR}" ioquay EXCLUDE_FROM_ALL)
set(_src src/app.cpp src/catalog.cpp src/platform.cpp src/audio_ioquay.cpp src/midi_ioquay.cpp src/audio_query.cpp)
list(APPEND _src src/app_sound.cpp src/app_io.cpp src/app_render.cpp src/offline.cpp) # (the core's parts: app_core.h)
add_library(awva_app_objects OBJECT ${_src})
target_include_directories(awva_app_objects PUBLIC include src "${AWVA_DIR}/component/include")
target_link_libraries(awva_app_objects PUBLIC ioquay_static)
# (C++17: std::filesystem's u8path/u8string as std::string)
set_target_properties(awva_app_objects PROPERTIES CXX_STANDARD 17 CXX_VISIBILITY_PRESET hidden POSITION_INDEPENDENT_CODE ON)
target_compile_options(awva_app_objects PRIVATE -Wall -Wextra -ffp-contract=off)
target_compile_definitions(awva_app_objects PUBLIC "AWVA_APP_AWVA_COMMIT=\"${AWVA_COMMIT_FULL}\""
  $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS UNICODE _UNICODE>)
if(WIN32)
  set(_libs ioquay_static shell32)
elseif(APPLE)
  set(_libs ioquay_static "-framework CoreFoundation" ${CMAKE_DL_LIBS})
else()
  find_package(Threads REQUIRED)
  set(_libs ioquay_static Threads::Threads ${CMAKE_DL_LIBS})
endif()

set(AWVA_APP_OUT "${CMAKE_BINARY_DIR}/app")
add_library(awva_app_core SHARED $<TARGET_OBJECTS:awva_app_objects>)
target_link_libraries(awva_app_core PRIVATE ${_libs})
set_target_properties(awva_app_core PROPERTIES PREFIX "" OUTPUT_NAME awva_app_core
  RUNTIME_OUTPUT_DIRECTORY "${AWVA_APP_OUT}" LIBRARY_OUTPUT_DIRECTORY "${AWVA_APP_OUT}")
if(APPLE)
  set_target_properties(awva_app_core PROPERTIES PREFIX "lib" INSTALL_NAME_DIR "@rpath" BUILD_WITH_INSTALL_NAME_DIR TRUE)
elseif(NOT WIN32)
  set_target_properties(awva_app_core PROPERTIES PREFIX "lib")
endif()
if(IOQ_MIDI2_FILES) # (MIDI 2.0 on Windows: the SDK's DLL and .pri beside the core, for the app and the tests)
  add_custom_command(TARGET awva_app_core POST_BUILD COMMAND "${CMAKE_COMMAND}" -E copy_if_different ${IOQ_MIDI2_FILES} "${AWVA_APP_OUT}/")
endif()
add_library(awva_app_static STATIC $<TARGET_OBJECTS:awva_app_objects>)
target_include_directories(awva_app_static PUBLIC include src "${AWVA_DIR}/component/include")
target_link_libraries(awva_app_static PUBLIC ${_libs})
target_compile_definitions(awva_app_static PUBLIC "AWVA_APP_AWVA_COMMIT=\"${AWVA_COMMIT_FULL}\"")

# the built-in engines: every awva engine's package library (awva's awva_add_package_library: the
# board's MIDI table sizes, the one PC image every host loads, as in a package), beside the core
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
add_custom_target(awva_app ALL DEPENDS awva_app_core awva_app_engines)

add_executable(awva_app_cli tools/awva_app_cli.cpp)
target_link_libraries(awva_app_cli PRIVATE awva_app_static)
set_target_properties(awva_app_cli PROPERTIES CXX_STANDARD 17 RUNTIME_OUTPUT_DIRECTORY "${AWVA_APP_OUT}")
add_dependencies(awva_app_cli awva_app_engines)

add_executable(app_tests tests/app_tests.cpp)
target_link_libraries(app_tests PRIVATE awva_app_static)
set_target_properties(app_tests PROPERTIES CXX_STANDARD 17)
target_compile_definitions(app_tests PRIVATE $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS>)
add_dependencies(app_tests awva_app_engines)

add_executable(render_equal tests/render_equal.cpp)
target_include_directories(render_equal PRIVATE "${CLAP_SDK_ROOT}/include")
target_link_libraries(render_equal PRIVATE awva_app_static)
set_target_properties(render_equal PROPERTIES CXX_STANDARD 17)
target_compile_definitions(render_equal PRIVATE $<$<PLATFORM_ID:Windows>:_CRT_SECURE_NO_WARNINGS>)

add_test(NAME app.core COMMAND app_tests "${AWVA_APP_OUT}/engines" "${CMAKE_CURRENT_BINARY_DIR}/scratch")
add_test(NAME app.smoke COMMAND awva_app_cli smoke --engine builtin:va --seconds 3 --probe "${CMAKE_CURRENT_BINARY_DIR}/smoke.wav"
  --builtin "${AWVA_APP_OUT}/engines" --engines "${CMAKE_CURRENT_BINARY_DIR}/no-packages")
set_tests_properties(app.core app.smoke PROPERTIES LABELS app)
foreach(v IN LISTS AWVA_ENGINES)
  add_dependencies(render_equal awva_${v}_clap)
  if(APPLE)
    set(_clap "$<TARGET_BUNDLE_DIR:awva_${v}_clap>")
  else()
    set(_clap "$<TARGET_FILE:awva_${v}_clap>")
  endif()
  add_test(NAME app.${v}.equals_plugin COMMAND render_equal "${_clap}" "$<TARGET_FILE:package_lib_${v}>")
  set_tests_properties(app.${v}.equals_plugin PROPERTIES LABELS app)
endforeach()
