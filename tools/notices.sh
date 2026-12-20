#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The third-party notices of what awva ships, for its archives:
#   app       app/build/THIRD-PARTY-NOTICES.txt        (the app's binary: awva-app's crates)
#   plugins   plugins/build/THIRD-PARTY-NOTICES.txt    (every plugin's binary: awva-plugin's crates)
# (the crates of the hosts' workspace, Cargo.lock)
# Each has every Rust crate the binary links on any platform awva ships for, with its licence's text
# (cargo-about), then the typeface's licence (DM Sans, in both), after what tools/licences/<what>.hbs
# says of the parts that are not Rust. It fails, naming the crate, when a crate's licence cannot be
# read or is not one tools/licences/about.toml accepts: the jobs "app" and "plugins" run it, so an
# unknown licence fails CI.
# The configuration is tools/licences/about.toml (the policy: the licences accepted, the targets),
# then tools/licences/<what>.toml when there is one (that dependency tree's own clarifications).
# cargo-about is its release binary, pinned (version and sha256: tools/pinned.sh).
# Usage: tools/notices.sh app|plugins      (prints the file's path, from the repository's root)
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=tools/pinned.sh
. tools/pinned.sh
what="${1:?usage: tools/notices.sh app|plugins}"
case "$what" in
app) crate=app/awva-app out=app/build/THIRD-PARTY-NOTICES.txt ;;
plugins) crate=plugins/awva-plugin out=plugins/build/THIRD-PARTY-NOTICES.txt ;;
*)
  echo "notices.sh: no $what (app, plugins)" >&2
  exit 2
  ;;
esac
v=0.9.3
case "$(uname -s)-$(uname -m)" in
MINGW*-x86_64 | MSYS*-x86_64 | CYGWIN*-x86_64)
  t=x86_64-pc-windows-msvc sum=9e2942533ef1c592c4a70bdb384cae1550a3f5fc9ae40379b6662e3d2f16fe02 exe=cargo-about.exe
  ;;
Darwin-arm64) t=aarch64-apple-darwin sum=45520df8680978a6e7c4023ace0e3f311c73efc208cd68e5a7f4ed4822fa0349 exe=cargo-about ;;
Linux-x86_64) t=x86_64-unknown-linux-musl sum=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 exe=cargo-about ;;
*)
  echo "notices.sh: no cargo-about $v release binary for $(uname -s) $(uname -m)" >&2
  exit 2
  ;;
esac
about="$(pinned "cargo-about-$v-$t" "https://github.com/EmbarkStudios/cargo-about/releases/download/$v/cargo-about-$v-$t.tar.gz" \
  "$sum" "cargo-about-$v-$t/$exe")"
mkdir -p "$(dirname "$out")"
config="$(mktemp)"
trap 'rm -f "$config"' EXIT
cat tools/licences/about.toml > "$config"
if [ -f "tools/licences/$what.toml" ]; then cat "tools/licences/$what.toml" >> "$config"; fi
# in the workspace (its pinned Rust): the crates of every target, then the notices of the binary's
# crates alone (no network: the same text each run)
cargo fetch --locked --quiet
"$about" generate --fail --frozen -m "$crate/Cargo.toml" -c "$config" "tools/licences/$what.hbs" -o "$out"
# the typeface's licence, which goes with every copy of the font (the app's UI and the plugins'
# editor have it in their binaries)
{
  printf '%s\n%s\n\n' -------------------------------------------------------------------------------- \
    "DM Sans (the typeface, compiled into the binaries): SIL Open Font License 1.1"
  tr -d '\r' < app/assets/fonts/DMSans-OFL.txt
} >> "$out"
echo "$out"
