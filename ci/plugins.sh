#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "plugins" (Windows x64, macOS universal, Linux x64): the plugins (plugins/) and the app (app/)
# on this commit's engines.
#   1. The dependencies and the validators (plugins/fetch_deps.sh --validators: the submodules, the
#      SDKs, clap-validator built from its fork's source, pluginval).
#   2. Every engine as CLAP, VST3 and (macOS) AU, and the app's core (plugins/build.sh build).
#   3. The bit-identity proofs (ctest -L plugin), the CPU load and latency table with its check
#      (awva_bench), and the app's core checks (ctest -L app: app.<engine>.equals_plugin, every
#      engine's output against its CLAP's, bit for bit).
#   4. clap-validator and pluginval (strictness 10) on the plugins, on macOS auval -strict.
#   5. With SIGNING=true the plugins signed (plugins/tools/sign.sh), the release archive
#      (plugins/tools/package.sh: dist/awva-plugins-<version>-<platform>.zip), on macOS notarized.
#   6. The app: the Flutter tests, the app built (macOS: universal, checked; it needs Xcode, not only
#      its command line tools), a smoke run with no audio device, no MIDI and no window (an engine
#      fault or an early exit fails it), on Windows the CLI in the bundle, and its archive
#      (dist/awva-app-<version>-<platform>.*).
# Outputs: plugins/build/{bench,validate,editor_shots}/, app/test/goldens/, dist/.
# Linux runs the tests that open windows under one Xvfb.
# Usage: ci/plugins.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
FLUTTER_VERSION=3.50.3 # (as the workflow's flutter-action and ci/plugins-linux.Dockerfile)
root="$PWD"
xvfb=()
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
  need cmake ctest ninja clang git python cargo flutter
  platform=windows-x64 flutter_os=windows
  ;;
Darwin)
  need cmake ctest ninja git python3 cargo flutter lipo ditto codesign
  platform=macos-universal flutter_os=macos
  ;;
*)
  need cmake ctest ninja clang clang++ git python3 cargo flutter xvfb-run pkg-config
  platform=linux-x64 flutter_os=linux
  export CC=clang CXX=clang++
  # one Xvfb for the parallel tests. -noreset: by default Xvfb resets when its last client leaves
  # and refuses connections while it does, so a test that ends could fail one that's starting.
  xvfb=(xvfb-run -a -s "-noreset -screen 0 1280x1024x24")
  ;;
esac
fv="$(flutter --version 2> /dev/null || true)"
case $'\n'"$fv" in
*$'\n'"Flutter $FLUTTER_VERSION "*) echo "Flutter $FLUTTER_VERSION" ;;
*) echo "ci/plugins.sh: Flutter $FLUTTER_VERSION wanted, this is: $fv" >&2; exit 1 ;;
esac
cmake --version | sed -n 1p
echo "ninja $(ninja --version)"
cargo --version
tmp="$root/plugins/build/ci"
mkdir -p "$root/dist"

echo "::group::dependencies"
plugins/fetch_deps.sh --validators
echo "::endgroup::"

echo "::group::build"
JOBS="$jobs" plugins/build.sh build
echo "::endgroup::"
rm -rf "$tmp"
mkdir -p "$tmp"

echo "::group::bit-identity proofs (ctest -L plugin)"
"${xvfb[@]+"${xvfb[@]}"}" plugins/build.sh test -j 4
echo "::endgroup::"
echo "::group::CPU load and latency (the table and its regression check)"
plugins/build.sh bench
echo "::endgroup::"
echo "::group::the app's core (ctest -L app)"
ctest --test-dir plugins/build -L app --output-on-failure -j 4
echo "::endgroup::"

# --- the validators, signing, the release archive ----------------------------------------------------
cd "$root/plugins" || exit
echo "::group::validators"
# (macOS: auval directly in a runner's session; from an SSH session, as ci/local.sh runs it on a Mac,
# through a launchd job in the user's GUI session: tests/auval_mac.sh)
if [ -n "${SSH_CONNECTION:-}" ]; then auval_direct=0; else auval_direct=1; fi
AUVAL_DIRECT="${AUVAL_DIRECT:-$auval_direct}" "${xvfb[@]+"${xvfb[@]}"}" tools/validate.sh
echo "::endgroup::"
if [ "${SIGNING:-false}" = true ]; then tools/sign.sh; fi
zip="$root/$(tools/package.sh "$platform")"
if [ "${SIGNING:-false}" = true ] && [ "$platform" = macos-universal ]; then tools/notarize.sh "$zip"; fi
echo "plugins archive: dist/$(basename "$zip")"

# --- the app ---------------------------------------------------------------------------------------
cd "$root/app" || exit
echo "::group::app tests"
flutter test
echo "::endgroup::"
echo "::group::app build"
if [ "$platform" = macos-universal ] && ! xcodebuild -version > /dev/null 2>&1; then
  echo "ci/plugins.sh: the app's macOS build needs Xcode, not only its command line tools ($(xcode-select -p 2> /dev/null))" >&2
  exit 127
fi
flutter build "$flutter_os" --release
echo "::endgroup::"
case "$platform" in
windows-*) bundle=build/windows/x64/runner/Release exe=build/windows/x64/runner/Release/awva.exe ;;
macos-*)
  bundle=build/macos/Build/Products/Release/awva.app
  exe="$bundle/Contents/MacOS/awva"
  for b in "$exe" "$bundle/Contents/Frameworks/libawva_app_core.dylib" "$bundle"/Contents/Resources/engines/*.dylib; do
    archs="$(lipo -archs "$b")"
    echo "$b: $archs"
    case "$archs" in *arm64*x86_64* | *x86_64*arm64*) ;; *) echo "not universal: $b" >&2; exit 1 ;; esac
  done
  ;;
*) bundle=build/linux/x64/release/bundle exe=build/linux/x64/release/bundle/awva ;;
esac

echo "::group::app smoke run (no audio device, no MIDI, no window)"
smoke() {
  "${xvfb[@]+"${xvfb[@]}"}" "$exe" --no-audio --no-midi "$@" --exit-after 3 --probe-wav "$tmp/probe.wav" --engines-dir "$tmp/none" |
    tee "$tmp/smoke.txt"
}
if ! smoke --hidden; then
  if [ "$platform" = macos-universal ]; then # (where it stopped, for the log)
    lldb --batch -o run -k "thread backtrace all" -k quit -- "$exe" --no-audio --no-midi --hidden --exit-after 3 \
      --probe-wav "$tmp/probe.wav" --engines-dir "$tmp/none" 2>&1 | tail -150 || true
    echo "--- without --hidden:"
    if smoke; then echo "(passes without --hidden)"; fi
  fi
  exit 1
fi
test -s "$tmp/probe.wav"
# the line it prints at --exit-after: it ran the whole time, and no engine faulted
grep -q ', 0 faults,' "$tmp/smoke.txt" || { echo "no '0 faults' status line: it quit early, or an engine faulted" >&2; exit 1; }
echo "::endgroup::"
if [ "$platform" = windows-x64 ]; then # the CLI in the bundle finds the built-in engines beside it
  "$bundle/awva_app_cli.exe" list --engines "$tmp/none" | tee "$tmp/cli_list.txt"
  grep -q '"key":"builtin:va"' "$tmp/cli_list.txt" || { echo "awva_app_cli in the bundle lists no built-in engines" >&2; exit 1; }
fi

v="$(sed -n 's/^version: \([0-9.]*\).*/\1/p' pubspec.yaml)"
case "$platform" in
windows-*)
  z="$root/dist/awva-app-$v-$platform.zip"
  rm -f "$z"
  "$(command -v python3 || command -v python)" -I -c 'import shutil, sys; shutil.make_archive(sys.argv[1][:-4], "zip", sys.argv[2])' "$z" "$bundle"
  ;;
macos-*)
  z="$root/dist/awva-app-$v-$platform.zip"
  rm -f "$z"
  ditto -c -k --keepParent "$bundle" "$z"
  ;;
*)
  z="$root/dist/awva-app-$v-$platform.tar.gz"
  tar -czf "$z" -C "$(dirname "$bundle")" bundle
  ;;
esac
echo "app archive: dist/$(basename "$z")"
