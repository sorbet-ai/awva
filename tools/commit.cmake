# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
# Which awva commit a build is: the one place it is read. git of this repository's own checkout (a
# submodule's too), never of an enclosing one: an export without its .git is "unknown".
#   awva_commit(<commit> <version>)   (included: rust/awva_rust.cmake, so every awva build and an
#                                     embedded host's that builds awva's engines)
#       <commit>   HEAD, 40 hex digits ("" without git): the commit packages are pinned to
#       <version>  what the components report (nsc_desc.version) and packages are stamped with:
#                  AWVA_VERSION when the build gives it (-DAWVA_VERSION=..., e.g. a container that
#                  can't read the .git), else git describe --always --dirty, else "unknown"
#   cmake -P tools/commit.cmake       prints "commit <commit>", "version <version>" and "reflog
#                                     <HEAD's reflog>" (app/core/build.rs: the app's pin;
#                                     rust/awva-component/build.rs: the components' version under
#                                     plain cargo; both built again after a commit)
set(AWVA_ROOT_DIR "${CMAKE_CURRENT_LIST_DIR}/.." CACHE INTERNAL "awva's checkout (tools/commit.cmake)")
cmake_path(NORMAL_PATH AWVA_ROOT_DIR)

function(_awva_git out)
  set(r "")
  if(EXISTS "${AWVA_ROOT_DIR}/.git")
    find_package(Git QUIET)
    if(GIT_FOUND)
      execute_process(COMMAND "${GIT_EXECUTABLE}" -C "${AWVA_ROOT_DIR}" ${ARGN} OUTPUT_VARIABLE r
        OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET RESULT_VARIABLE rc)
      if(NOT rc EQUAL 0) # (a .git that git can't read: a copied worktree, a container)
        set(r "")
      endif()
    endif()
  endif()
  set(${out} "${r}" PARENT_SCOPE)
endfunction()

function(awva_commit commit version)
  _awva_git(c rev-parse HEAD)
  if(NOT c MATCHES "^[0-9a-f]+$")
    set(c "")
  endif()
  set(v "${AWVA_VERSION}")
  if(NOT v)
    _awva_git(v describe --always --dirty)
  endif()
  if(NOT v)
    set(v unknown)
  endif()
  set(${commit} "${c}" PARENT_SCOPE)
  set(${version} "${v}" PARENT_SCOPE)
endfunction()

if(CMAKE_SCRIPT_MODE_FILE STREQUAL CMAKE_CURRENT_LIST_FILE)
  awva_commit(c v)
  _awva_git(log rev-parse --path-format=absolute --git-path logs/HEAD)
  execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "commit ${c}")
  execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "version ${v}")
  execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "reflog ${log}")
endif()
