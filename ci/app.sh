#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "app" (Windows x64, macOS universal, Linux x64): the standalone app (app/), in Rust: its core
# (app/core, awva-core) and its UI on GPUI, on this commit's engines.
#   1. The built-in engines and the core's awva_app_cli (plugins/fetch_deps.sh, plugins/build.sh app),
#      and a smoke run of the live path (ctest app.smoke). The app's sound against the plugins'
#      (app.<engine>.equals_plugin, bit for bit) is the job "plugins"' (ci/plugins.sh): it needs them.
#   2. The app (app/, the pinned Rust of app/rust-toolchain.toml): rustfmt, clippy, the tests: the
#      core's own checks (awva-core: the safety chain, packages, MIDI, ioquay's self-test, the audio
#      policy on fake endpoints); the design tokens and icons generated from their one source are
#      current (awva-gen); the UI's side of the core (tests/core.rs: the null sink, no MIDI); the screen
#      against a fixed core (tests/screens.rs): the screenshots against their goldens
#      (app/awva-app/tests/goldens/<os>/; all of them into app/target/screens/<os>/), every window size
#      and state, the keys, the pointer.
#   3. The app and its CLI built (macOS: arm64 and x86_64, joined), bundled and archived (app/tools/package.sh:
#      dist/awva-app-<version>-<platform>.*), then a smoke run of the bundle: no audio device, no MIDI,
#      no window (an engine fault or an early exit fails it); the CLI in the bundle lists the
#      built-in engines.
# Outputs: app/target/screens/, dist/.
# Usage: ci/app.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
root="$PWD"
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
  need cmake ctest ninja clang git python cargo rustup
  platform=windows-x64 exe=app/build/awva/awva.exe cli=app/build/awva/awva_app_cli.exe
  ;;
Darwin)
  export PATH="/opt/homebrew/bin:$PATH"
  need cmake ctest ninja git python3 cargo rustup lipo ditto codesign sips iconutil
  platform=macos-universal exe=app/build/awva.app/Contents/MacOS/awva
  cli=app/build/awva.app/Contents/MacOS/awva_app_cli
  export MACOSX_DEPLOYMENT_TARGET=11.0 # (as the engines': plugins/CMakeLists.txt)
  ;;
*)
  need cmake ctest ninja clang clang++ git python3 cargo rustup pkg-config
  platform=linux-x64 exe=app/build/awva/awva cli=app/build/awva/awva_app_cli
  export CC=clang CXX=clang++
  ;;
esac
cmake --version | sed -n 1p
tmp="$root/app/build/ci"

echo "::group::the built-in engines and the core's CLI (plugins/build.sh app), a smoke run"
plugins/fetch_deps.sh
JOBS="$jobs" plugins/build.sh app
ctest --test-dir plugins/build -R '^app\.smoke$' --output-on-failure
echo "::endgroup::"

cd "$root/app"
rustup toolchain install # (the pinned one, app/rust-toolchain.toml)
cargo --version
export AWVA_BUILTIN="$root/plugins/build/app/engines"
echo "::group::rustfmt, clippy"
cargo fmt --check
cargo clippy --workspace --all-targets --locked -j "$jobs" -- -D warnings
echo "::endgroup::"
echo "::group::tests (the core's checks, the generated files, the UI's side of the core, the screen and its screenshots)"
cargo test --workspace --release --locked -j "$jobs"
echo "::endgroup::"

echo "::group::the app"
case "$platform" in
macos-universal)
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  for t in aarch64-apple-darwin x86_64-apple-darwin; do cargo build --release --locked -j "$jobs" -p awva-app -p awva-core --bin awva --bin awva_app_cli --target "$t"; done
  mkdir -p target/universal
  for b in awva awva_app_cli; do lipo -create -output "target/universal/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b"; done
  ;;
*) cargo build --release --locked -j "$jobs" -p awva-app -p awva-core --bin awva --bin awva_app_cli ;;
esac
cd "$root"
z="$(app/tools/package.sh "$platform")"
ls -l "$z"
echo "::endgroup::"

echo "::group::smoke run of the bundle (no audio device, no MIDI, no window)"
rm -rf "$tmp"
mkdir -p "$tmp/none"
"$exe" --no-audio --no-midi --hidden --exit-after 3 --probe-wav "$tmp/probe.wav" --engines-dir "$tmp/none" | tee "$tmp/smoke.txt"
test -s "$tmp/probe.wav"
# the line it prints at --exit-after: it ran the whole time, and no engine faulted
grep -q ', 0 faults,' "$tmp/smoke.txt" || { echo "no '0 faults' status line: it quit early, or an engine faulted" >&2; exit 1; }
# the CLI in the bundle finds the built-in engines beside it
"$cli" list --engines "$tmp/none" | tee "$tmp/cli_list.txt"
grep -q '"key":"builtin:va"' "$tmp/cli_list.txt" || { echo "awva_app_cli in the bundle lists no built-in engines" >&2; exit 1; }
echo "::endgroup::"
echo "app archive: $z"
