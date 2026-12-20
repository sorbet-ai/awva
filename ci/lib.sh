# shellcheck shell=bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Sourced by the ci/ scripts (each one is a job of .github/workflows/ci.yml, run the same way on
# GitHub and on a PC by ci/local.sh). ci/common.sh, the start every repository's shares (ioquay's,
# at ci/common.pin): moves to the checkout's root; os, jobs, need. And:
#   setup_tools_linux  the tools the workflow installs (need takes them as the runner's)
#   vs_libs            Windows: Visual Studio's x64 INCLUDE, LIB and LIBPATH (vcvars64) in the
#                      environment, unless they are there, for clang and lld-link
# shellcheck source=ci/common.sh
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
# shellcheck disable=SC2034 # read by need
setup_tools_linux="clang-format-15"
vs_libs() {
  [ -z "${LIB:-}" ] || return 0
  local vswhere="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" vs bat line
  vs="$("$vswhere" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | tr -d '\r')"
  [ -n "$vs" ] || { echo "ci: no Visual Studio with the x64 C++ tools" >&2; exit 127; }
  bat="$(mktemp -d)/vs.bat"
  printf '@call "%s\\VC\\Auxiliary\\Build\\vcvars64.bat" > nul || exit /b 1\r\n@set\r\n' "$vs" > "$bat"
  while IFS= read -r line; do
    line="${line%$'\r'}"
    case "$line" in INCLUDE=* | LIB=* | LIBPATH=*) export "${line%%=*}=${line#*=}" ;; esac
  done < <(cmd //c "$(cygpath -w "$bat")" 2> /dev/null)
  rm -rf "$(dirname "$bat")"
  [ -n "${LIB:-}" ] || { echo "ci: vcvars64.bat gave no LIB" >&2; exit 1; }
}
