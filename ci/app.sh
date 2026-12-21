#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "app" (Windows x64, macOS universal, Linux x64): the standalone app (app/), in Rust: its core
# (app/core, awva-core) and its UI on GPUI, on this commit's engines.
#   1. The built-in engines and the core's awva_app_cli (fetch_deps.sh, plugins/build.sh app),
#      and a smoke run of the live path (ctest app.smoke). The app's sound against the plugins'
#      (app.<engine>.equals_plugin, bit for bit) is the job "plugins"' (ci/plugins.sh): it needs them.
#   2. The app (app/, in the hosts' workspace: the pinned Rust of rust-toolchain.toml): rustfmt,
#      clippy, the tests: the
#      core's own checks (awva-core: the safety chain, packages, MIDI, ioquay's self-test, the audio
#      policy on fake endpoints); the design tokens and icons generated from their one source are
#      current (awva-gen); the icons drawn (awva-icons); the UI's side of the core (tests/core.rs: the null sink, no MIDI); the screen
#      against a fixed core (tests/screens.rs): the screenshots against their goldens
#      (app/awva-app/tests/goldens/<os>/; all of them into target/screens/<os>/), every window size
#      and state, the keys, the pointer. awva-host builds without ioquay (cargo tree), and its
#      example catalog_render plays every built-in engine offline.
#   3. The third-party licences (tools/notices.sh app: cargo-about over the app's crates in
#      Cargo.lock): every crate's licence known and accepted (tools/licences/about.toml), the notices
#      for the bundle.
#   4. The app and its CLI built (macOS: arm64 and x86_64, joined), bundled, archived and its
#      installer made (app/tools/package.sh: dist/awva-app-<version>-<platform>.*: Windows .zip and
#      .msi, macOS .zip and .dmg, Linux .tar.gz; signed with SIGNING=true: tools/sign.sh); the
#      installer opened as the OS would (Windows: the .msi's administrative install; macOS: the .dmg
#      attached, the app's signature checked) and its files against the bundle's; then a smoke run
#      of the bundle: no audio device, no MIDI, no window (an engine fault or an early exit fails
#      it); the CLI in the bundle lists the built-in engines.
# Outputs: target/screens/, dist/.
# Usage: ci/app.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
root="$PWD"
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
  need cmake ctest ninja clang git python cargo rustup curl msiexec cygpath
  platform=windows-x64 exe=app/build/awva/awva.exe cli=app/build/awva/awva_app_cli.exe
  ;;
Darwin)
  export PATH="/opt/homebrew/bin:$PATH"
  need cmake ctest ninja git python3 cargo rustup lipo ditto codesign sips iconutil hdiutil curl file
  platform=macos-universal exe=app/build/awva.app/Contents/MacOS/awva
  cli=app/build/awva.app/Contents/MacOS/awva_app_cli
  export MACOSX_DEPLOYMENT_TARGET=11.0 # (as the engines': plugins/CMakeLists.txt)
  ;;
*)
  need cmake ctest ninja clang clang++ git python3 cargo rustup pkg-config curl
  platform=linux-x64 exe=app/build/awva/awva cli=app/build/awva/awva_app_cli
  export CC=clang CXX=clang++
  ;;
esac
cmake --version | sed -n 1p
tmp="$root/app/build/ci"

echo "::group::the built-in engines and the core's CLI (plugins/build.sh app), a smoke run"
./fetch_deps.sh
JOBS="$jobs" plugins/build.sh app
ctest --test-dir plugins/build -R '^app\.smoke$' --output-on-failure
echo "::endgroup::"

rustup toolchain install # (the pinned one, rust-toolchain.toml)
cargo --version
export AWVA_BUILTIN="$root/plugins/build/app/engines"
app=(-p awva-app -p awva-core -p ioquay-sys -p awva-desktop -p awva-icons -p awva-gen)
echo "::group::rustfmt, clippy"
cargo fmt --all --check
cargo clippy "${app[@]}" --all-targets --locked -j "$jobs" -- -D warnings
echo "::endgroup::"
echo "::group::tests (the core's checks, the generated files, the UI's side of the core, the screen and its screenshots)"
cargo test "${app[@]}" --release --locked -j "$jobs"
echo "::endgroup::"

echo "::group::the engines without the devices: awva-host alone (no ioquay), its example catalog_render"
# rendering engines offline builds awva-host only: no ioquay (miniaudio, the Windows MIDI SDK)
deps="$(cargo tree -p awva-host -e normal --locked)"
if grep -q ioquay-sys <<< "$deps"; then echo "awva-host depends on ioquay-sys: $deps" >&2; exit 1; fi
# every built-in engine, from its library, played offline through awva-host's public API: a line
# each with its peak, as many lines as libraries in the folder, each one sounding
out="$(cargo run -q -p awva-host --example catalog_render --locked -j "$jobs" -- "$AWVA_BUILTIN")"
echo "$out"
case "$platform" in windows-x64) lib=dll ;; macos-universal) lib=dylib ;; *) lib=so ;; esac
n="$(find "$AWVA_BUILTIN" -maxdepth 1 -name "*.$lib" | wc -l)"
awk -v n="$n" '/ peak [0-9.]+$/ && $NF + 0 > 0 { ok++ } END { exit !(n > 0 && NR == n && ok == n) }' <<< "$out" ||
  { echo "catalog_render: not one sounding line for each of the $n engine libraries" >&2; exit 1; }
echo "::endgroup::"

echo "::group::the third-party licences (cargo about: every crate's licence known and accepted)"
tools/notices.sh app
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
made_out="$(app/tools/package.sh "$platform")" # (its archives, a line each; macOS' bash 3.2 has no mapfile)
made=()
while IFS= read -r l; do made+=("$l"); done <<< "$made_out"
ls -l "${made[@]}"
echo "::endgroup::"

# the files a bundle has, one relative path a line, sorted
files_of() { (cd "$1" && find . -type f | sort); }
case "$platform" in
windows-x64)
  echo "::group::the installer: the .msi's administrative install has the bundle's files"
  msi="$(printf '%s\n' "${made[@]}" | grep '\.msi$')"
  rm -rf "$tmp/msi"
  mkdir -p "$tmp/msi"
  MSYS_NO_PATHCONV=1 msiexec /a "$(cygpath -w "$root/$msi")" /qn TARGETDIR="$(cygpath -w "$tmp/msi")" /l*v "$(cygpath -w "$tmp/msi.log")" ||
    { tail -40 "$tmp/msi.log" >&2; exit 1; }
  diff <(files_of app/build/awva) <(files_of "$tmp/msi/PFiles64/awva")
  echo "::endgroup::"
  ;;
macos-universal)
  echo "::group::the installer: the .dmg attached has the signed bundle"
  dmg="$(printf '%s\n' "${made[@]}" | grep '\.dmg$')"
  mnt="$(mktemp -d)"
  hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mnt" "$dmg"
  ok=0
  codesign --verify --strict --deep "$mnt/awva.app" && diff <(files_of app/build/awva.app) <(files_of "$mnt/awva.app") &&
    [ "$(readlink "$mnt/Applications")" = /Applications ] && ok=1
  hdiutil detach -quiet "$mnt"
  [ "$ok" = 1 ] || { echo "the .dmg's app is not the bundle, or not signed" >&2; exit 1; }
  echo "::endgroup::"
  ;;
esac

echo "::group::smoke run of the bundle (no audio device, no MIDI, no window)"
rm -rf "$tmp"
mkdir -p "$tmp/none"
"$exe" --no-audio --no-midi --hidden --exit-after 3 --probe-wav "$tmp/probe.wav" --engines-dir "$tmp/none" --images-dir "$tmp/images" | tee "$tmp/smoke.txt"
test -s "$tmp/probe.wav"
# the line it prints at --exit-after: it ran the whole time, and no engine faulted
grep -q ', 0 faults,' "$tmp/smoke.txt" || { echo "no '0 faults' status line: it quit early, or an engine faulted" >&2; exit 1; }
# the CLI in the bundle finds the built-in engines beside it
"$cli" list --engines "$tmp/none" --images "$tmp/images" | tee "$tmp/cli_list.txt"
grep -q '"key":"builtin:va"' "$tmp/cli_list.txt" || { echo "awva_app_cli in the bundle lists no built-in engines" >&2; exit 1; }
echo "::endgroup::"
echo "app archives: ${made[*]}"
