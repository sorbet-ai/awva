#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Rewrites sdk/tests/goldens/renders.txt from a build of the SDK (sdk/CMakeLists.txt: the golden
# tests), after an intended change of an engine's output or of the MIDI mapping, and accepts new
# level baselines into sdk/tests/goldens/levels.txt. Say in the commit what changed and by how much
# (awva_render --compare against the old render).
#
# The levels (never louder; rust/awva-sdk/src/levels.rs): a render whose true peak moved more than
# 0.1 dB either way from its baseline, or its RMS more than 0.5 dB, or that has no baseline, needs a
# reason. Without --reason the script lists them and writes nothing; with it, it appends one section
# to levels.txt, "## <today, YYYY-MM-DD>: <reason>", with the new baselines of exactly those renders
# ("<name> <true peak dBTP> <RMS dBFS>"). Moves within the tolerances never rewrite a baseline.
# Usage: tools/goldens/update.sh [--reason "<why the levels moved: one line>"] <build dir> [ctest -j]
set -euo pipefail
cd "$(dirname "$0")/../.."
usage() {
  sed -n 's/^# Usage: /usage: /p' "$0" >&2
  exit 2
}
reason=""
args=()
while [ $# -gt 0 ]; do
  case "$1" in
  --reason)
    [ $# -ge 2 ] || usage
    reason="$2"
    shift 2
    ;;
  -*) usage ;;
  *)
    args+=("$1")
    shift
    ;;
  esac
done
if [ ${#args[@]} -lt 1 ] || [ ${#args[@]} -gt 2 ]; then usage; fi
build="${args[0]}"
jobs="${args[1]:-8}"
case "$reason" in
*$'\n'* | *$'\r'*)
  echo "update.sh: --reason is one line" >&2
  exit 2
  ;;
esac
reason="$(echo "$reason" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
levels=sdk/tests/goldens/levels.txt
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
AWVA_GOLDEN_OUT="$tmp" ctest --test-dir "$build" -L golden -j "$jobs" --output-on-failure > "$tmp/ctest.log" || {
  tail -40 "$tmp/ctest.log"
  echo "update.sh: a golden render failed its other checks (finite, peak, silent after), or $levels is malformed: nothing written" >&2
  exit 1
}
shopt -s nullglob
moved=("$tmp"/*.levels)
if [ ${#moved[@]} -gt 0 ]; then
  grep -h '^#' "${moved[@]}" | LC_ALL=C sort >&2
  if [ -z "$reason" ]; then
    echo "update.sh: the levels of ${#moved[@]} renders moved past the tolerances or have no baseline (above: true peak dBTP, RMS dBFS)" >&2
    echo "update.sh: accept them with --reason \"<why>\" (a new section of $levels): nothing written" >&2
    exit 1
  fi
  {
    printf '\n## %s: %s\n' "$(date +%F)" "$reason"
    grep -hv '^#' "${moved[@]}" | LC_ALL=C sort
  } >> "$levels"
  echo "update.sh: ${#moved[@]} new level baselines in $levels"
elif [ -n "$reason" ]; then
  echo "update.sh: no render's levels moved past the tolerances: no section added (--reason unused)"
fi
{
  echo "# Golden render checksums: <ctest name> <FNV-1a 64 of the render's float bits> (sdk/CMakeLists.txt)."
  echo "# Written by tools/goldens/update.sh after an intended change of the output."
  cat "$tmp"/*.hash | LC_ALL=C sort
} > sdk/tests/goldens/renders.txt
echo "update.sh: $(grep -vc '^#' sdk/tests/goldens/renders.txt) goldens in sdk/tests/goldens/renders.txt"
