#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# One iteration of an engine for the awva app: an engine change (in this checkout's working tree,
# or committed after the app's commit) as a package (<engine>-iter<n>.awvapkg, awva-package/2) the
# running app lists within two seconds, next to the built-in engine it changes.
#
#   app/tools/iterate.sh ENGINE [options]
#     ENGINE           any engine of the app's awva commit (its rust/engines/<ENGINE>): the
#                      commit the check's CLI is built on (as the app it stands for); this
#                      checkout must be on it or after it, with that commit's nsc.h (the package
#                      format's pin)
#   options
#     --presets-only   the change is in presets/<ENGINE>/ only: a presets-only package, no build
#     --label TEXT     the name the app lists ("<engine> iter <n>" by default)
#     --engines DIR    the packages folder (default: the app's: %APPDATA%\awva\engines,
#                      ~/Library/Application Support/awva/engines)
#     --cli PATH       awva_app_cli, for the check, built on the app's commit (default: this
#                      checkout's plugins/build/app/awva_app_cli; when it isn't built, it is built
#                      here first if the checkout has no uncommitted change: fetch_deps.sh,
#                      plugins/build.sh app)
#
# What it does: builds awva's own package_<ENGINE> target from this checkout (its sdk, in build/
# iterate, incremental: the first build compiles every engine once): the engine's package library
# (the board's MIDI table sizes, as every host's), its presets, the label and the awva commit, as
# <ENGINE>-iter<n>.awvapkg (the next free n); moves it in as .tmp, then renamed, so the app never sees
# half of one; then checks it as the app would play it (every preset rendered offline: finite,
# sounding) and compares it with the built-in engine, preset by preset.
# Nothing opens an audio device.
set -euo pipefail
HERE="$(cd "$(dirname "$0")/../.." && pwd)"
t0=$(date +%s)
die() {
  echo "iterate: $*" >&2
  exit 1
}

[ $# -ge 1 ] || die "usage: app/tools/iterate.sh ENGINE [--presets-only] [--label TEXT] [--engines DIR] [--cli PATH]"
engine="$1"
awva="$HERE"
shift
presets_only=0 label="" engines="" cli=""
while [ $# -gt 0 ]; do
  case "$1" in
  --presets-only) presets_only=1 ;;
  --label) label="$2"; shift ;;
  --engines) engines="$2"; shift ;;
  --cli) cli="$2"; shift ;;
  *) die "unknown option $1" ;;
  esac
  shift
done
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*) os=windows suffix=.dll exe=.exe ;;
Darwin) os=macos suffix=.dylib exe= ;;
*) os=linux suffix=.so exe= ;;
esac
native() { if [ "$os" = windows ]; then cygpath -w "$1"; else echo "$1"; fi; }
if [ -z "$engines" ]; then
  if [ "$os" = windows ]; then engines="$(cygpath -u "$APPDATA")/awva/engines"; else engines="$HOME/Library/Application Support/awva/engines"; fi
fi
mkdir -p "$engines"
# the packager (rust/awva-package), built from this checkout
packer() { cargo run --quiet --release --locked --manifest-path "$(native "$awva/rust/Cargo.toml")" -p awva-package -- "$@"; }
# whether the checkout has uncommitted changes to what it builds (any tracked file: the engines in
# rust/, the hosts' workspace, the component, the build files; an untracked file is built only
# through a tracked one that changed)
dirty() { [ -n "$(git -C "$awva" status --porcelain --untracked-files=no)" ]; }

# the check's CLI: this checkout's (built here when it isn't, from a checkout with no uncommitted
# change), or the one given
if [ -z "$cli" ]; then
  cli="$HERE/plugins/build/app/awva_app_cli$exe"
  if [ ! -x "$cli" ]; then
    ! dirty || die "no $cli, and the checkout has uncommitted changes: build it on the app's commit (plugins/build.sh app), or give --cli"
    echo "iterate: building the app's CLI (plugins/build.sh app)"
    "$HERE/fetch_deps.sh" > /dev/null
    "$HERE/plugins/build.sh" app > /dev/null || die "the app's CLI didn't build (plugins/build.sh app)"
  fi
fi
[ -x "$cli" ] || die "no $cli"

# the base: the commit the CLI is built on (the app's), and its nsc.h (the package format's pin)
base="$("$cli" version 2> /dev/null | sed -n 's/.*"awva":"\([0-9a-f]*\)".*/\1/p')"
[ ${#base} = 40 ] || die "$cli doesn't say its awva commit (built without git?)"
short="${base:0:7}"
git -C "$awva" cat-file -e "$base^{commit}" 2> /dev/null || die "this checkout doesn't have the app's awva commit $short"
git -C "$awva" merge-base --is-ancestor "$base" HEAD || die "this checkout isn't on $short or after it (the app plays packages built on it)"
git -C "$awva" diff --quiet "$base" -- component/include/nsc/nsc.h || die "nsc.h differs from $short's: not a package this app loads"

# the engine: one of the app's awva's (as its dsp/CMakeLists.txt lists them: rust/engines/<name>)
known="$(git -C "$awva" ls-tree --name-only "$base" rust/engines/ | sed -n 's#^rust/engines/\([a-z_0-9]*\)$#\1#p' | tr '\n' ' ')"
case " $known" in
*" $engine "*) ;;
*) die "$engine isn't an engine of awva $short ($known)" ;;
esac

# the next iteration
n=1
for d in "$engines/$engine"-iter*.awvapkg; do
  [ -f "$d" ] || continue
  k="${d##*-iter}"
  k="${k%.awvapkg}"
  case "$k" in '' | *[!0-9]*) continue ;; esac
  [ "$k" -ge "$n" ] && n=$((k + 1))
done
name="$engine-iter$n"
[ -n "$label" ] || label="$engine iter $n"
out="$engines/$name.awvapkg"
tmp="$out.tmp"
work="$(mktemp -d)"
trap 'rm -rf "$tmp" "$work"' EXIT

if [ "$presets_only" = 1 ]; then
  ls "$awva/presets/$engine/"*.preset.json > /dev/null 2>&1 || die "$awva/presets/$engine has no presets"
  packer package "$(native "$work/p.awvapkg")" --engine "$engine" --label "$label" --presets "$(native "$awva/presets/$engine")" > /dev/null
  cp "$work/p.awvapkg" "$tmp"
else
  # the presets into the engine (presets/*.preset.json -> rust/engines/*/src/presets.rs), then the
  # component library: awva's sdk build, with the toolchain the app's built-ins are built with
  run() {
    if [ "$os" = windows ]; then
      local vs bat
      vs="$("/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' \
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | tr -d '\r')"
      bat="$(mktemp -d)/run.bat"
      { echo "@call \"$vs\\VC\\Auxiliary\\Build\\vcvars64.bat\" >nul 2>&1 || exit /b 1"; echo "@cd /d \"$(cygpath -w "$awva")\" || exit /b 1"; echo "@$*"; } > "$bat"
      cmd //c "$(cygpath -w "$bat")"
    else
      (cd "$awva" && eval "$*")
    fi
  }
  gen="-G Ninja -DCMAKE_BUILD_TYPE=Release"
  [ "$os" = windows ] && gen="$gen -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++"
  run "cmake -P tools/presets_inc.cmake" > /dev/null
  # the version the app shows: the checkout's commit, "-dirty" with uncommitted changes
  version="$(git -C "$awva" rev-parse --short=7 HEAD)"
  ! dirty || version="$version-dirty"
  [ -f "$awva/build/iterate/CMakeCache.txt" ] || echo "iterate: configuring $awva/build/iterate (the first build compiles every engine once)"
  run "cmake -S sdk -B build/iterate $gen -DAWVA_VERSION=$version \"-DAWVA_PACKAGE_DIR=$(native "$work")\" \"-DAWVA_PACKAGE_LABEL=$label\" -DAWVA_PACKAGE_AWVA=$short -DAWVA_PACKAGE_SLUG=iter$n" > /dev/null
  echo "iterate: building $engine ($version)"
  run "cmake --build build/iterate --target package_$engine" | grep -E "error|FAILED" || true
  pkg="$work/$engine-iter$n.awvapkg"
  [ -f "$pkg" ] || die "the build gave no $pkg"
  cp "$pkg" "$tmp"
fi

# into place in one step (the app lists it within two seconds)
mv "$tmp" "$out"
trap 'rm -rf "$work"' EXIT
echo "iterate: wrote $(native "$out") \"$label\""

# as the app would play it, and against the built-in engine
"$cli" check --engine "package:$name" --against "builtin:$engine" --engines "$(native "$engines")" || {
  echo "iterate: the package doesn't pass its check; it stays listed with the reason (remove: rm \"$out\")" >&2
  exit 1
}
echo "iterate: $name ready in $(($(date +%s) - t0)) s: in the app, choose \"$label\" under \"your engines\""
