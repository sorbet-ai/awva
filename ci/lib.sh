# shellcheck shell=bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Sourced by the ci/ scripts (each one is a job of .github/workflows/ci.yml, run the same way on
# GitHub and on a PC by ci/local.sh). Moves to the checkout's root and gives:
#   need <tool...>   stops (exit 127) with one clear message naming every tool not on the PATH
#   jobs             the parallel jobs for builds: $JOBS, else the CPU count
#   vs_libs          Windows: Visual Studio's x64 INCLUDE, LIB and LIBPATH (vcvars64) in the
#                    environment, unless they are there, for clang and lld-link
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
need() {
  local t missing=()
  for t in "$@"; do command -v "$t" > /dev/null 2>&1 || missing+=("$t"); done
  [ ${#missing[@]} -eq 0 ] && return 0
  echo "ci: missing tool(s) on the PATH: ${missing[*]} (a runner image update may have dropped them: install them in the workflow's setup)" >&2
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::error::missing tool(s): ${missing[*]}"; fi
  exit 127
}
# shellcheck disable=SC2034 # for the sourcing scripts
jobs="${JOBS:-$( (nproc || sysctl -n hw.ncpu) 2> /dev/null || echo 4)}"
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
