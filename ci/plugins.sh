#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "plugins" (Windows x64, macOS universal, Linux x64): the plugins (plugins/) on this commit's
# engines, and the app's core against them (the app's UI, bundle and archive: job "app", ci/app.sh).
#   1. The dependencies and the validators (fetch_deps.sh --validators: the submodules, the
#      SDKs, clap-validator built from its fork's source, pluginval).
#   2. The plugin in Rust (plugins/awva-plugin and awva-host, host/: the hosts' workspace, its pinned
#      Rust: rust-toolchain.toml): rustfmt, clippy, their tests; the plugins' third-party licences
#      (tools/notices.sh plugins: cargo-about over the plugin's crates in Cargo.lock): every crate's
#      licence known and accepted (tools/licences/about.toml), the notices for the archive.
#   3. Every engine as CLAP, VST3 and (macOS) AU, and the app's core (plugins/build.sh build).
#   4. The bit-identity proofs (ctest -L plugin; the editor's screenshots and host test among them),
#      the CPU load and latency table with its check (awva_bench), and the app's core checks (ctest
#      -L app: app.<engine>.equals_plugin, every engine's output against its CLAP's, bit for bit).
#   5. clap-validator and pluginval (strictness 10) on the plugins, on macOS auval -strict.
#   6. The release archive (plugins/tools/package.sh: dist/awva-plugins-<version>-<platform>.zip), its
#      bundles signed (tools/sign.sh; with SIGNING=true: Authenticode, or Developer ID and notarized).
# Outputs: plugins/build/{bench,validate,editor_shots}/, dist/.
# Linux runs the tests that open windows under one Xvfb.
# Usage: ci/plugins.sh        JOBS: the build's parallel jobs (default: the CPU count)
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
root="$PWD"
xvfb=()
case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*)
  need cmake ctest ninja clang git python cargo rustup curl cygpath
  platform=windows-x64
  ;;
Darwin)
  need cmake ctest ninja git python3 cargo rustup curl lipo ditto codesign
  platform=macos-universal
  ;;
*)
  need cmake ctest ninja clang clang++ git python3 cargo rustup curl xvfb-run pkg-config
  platform=linux-x64
  export CC=clang CXX=clang++
  # one Xvfb for the parallel tests. -noreset: by default Xvfb resets when its last client leaves
  # and refuses connections while it does, so a test that ends could fail one that's starting.
  xvfb=(xvfb-run -a -s "-noreset -screen 0 1280x1024x24")
  ;;
esac
cmake --version | sed -n 1p
echo "ninja $(ninja --version)"
cargo --version
tmp="$root/plugins/build/ci"
mkdir -p "$root/dist"

echo "::group::dependencies"
./fetch_deps.sh --validators
echo "::endgroup::"

echo "::group::the plugin in Rust (rustfmt, clippy, its tests and awva-host's and awva-param's)"
(
  cd plugins # (its .cargo/config.toml: the static C runtime on Windows, as CMakeLists.txt builds it)
  rustup toolchain install # (the pinned one, rust-toolchain.toml)
  cargo --version
  cargo fmt --all --check
  cargo clippy -p awva-param -p awva-host -p awva-plugin --all-targets --locked -j "$jobs" -- -D warnings
  cargo test -p awva-param -p awva-host -p awva-plugin --locked -j "$jobs"
  # awva-param stands alone (a host that only shows parameters builds nothing else)
  deps="$(cargo tree -p awva-param -e normal --locked --prefix none)"
  [ "$(grep -c . <<< "$deps")" = 1 ] || { echo "awva-param has dependencies: $deps" >&2; exit 1; }
  # awva-host's examples, run as a stranger runs them (only the public API): a note to a WAV file;
  # the effects, the reverb's tail louder with more of its mix
  wav="$(mktemp -d)/note.wav"
  out="$(cargo run -q -p awva-host --example render_note --locked -j "$jobs" -- "$wav")"
  echo "$out"
  grep -Eq "^wrote .*: 48000 frames, peak 0\.[1-9][0-9]*$" <<< "$out"
  [ -s "$wav" ]
  out="$(cargo run -q -p awva-host --example effects --locked -j "$jobs")"
  echo "$out"
  awk '/^defaults: tail rms/ { d = $4 + 0 } /^reverb mix 0.8: tail rms/ { m = $6 + 0 } END { exit !(d > 0 && m > 2 * d) }' <<< "$out"
)
echo "::endgroup::"
echo "::group::the third-party licences (cargo about: every crate's licence known and accepted)"
tools/notices.sh plugins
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
zip="$(tools/package.sh "$platform")"
echo "plugins archive: $zip"
