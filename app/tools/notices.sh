#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The app's third-party notices: every crate the app's binary links on any platform it ships for
# (tools/licences/about.toml), with its licence's text, from app/Cargo.lock (cargo-about), and the
# parts that are not Rust (tools/licences/notices.hbs) -> app/target/THIRD-PARTY-NOTICES.txt, which
# tools/package.sh puts in the bundle. It fails, naming the crate, when a crate's licence cannot be
# read or is not one about.toml accepts: the job "app"'s licence check (ci/app.sh).
# cargo-about is its release binary, pinned (version and sha256), kept in ~/.cache/awva-tools.
# Usage: app/tools/notices.sh      (prints the file's path)
set -euo pipefail
app="$(cd "$(dirname "$0")/.." && pwd)"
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
dir="${XDG_CACHE_HOME:-$HOME/.cache}/awva-tools/cargo-about-$v-$t"
about="$dir/$exe"
if [ ! -x "$about" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL --retry 3 -o "$tmp/a.tar.gz" "https://github.com/EmbarkStudios/cargo-about/releases/download/$v/cargo-about-$v-$t.tar.gz"
  got="$( (sha256sum "$tmp/a.tar.gz" 2> /dev/null || shasum -a 256 "$tmp/a.tar.gz") | cut -d' ' -f1)"
  [ "$got" = "$sum" ] || { echo "notices.sh: cargo-about $v ($t): sha256 $got, expected $sum" >&2; exit 1; }
  tar -xzf "$tmp/a.tar.gz" -C "$tmp"
  mkdir -p "$(dirname "$dir")"
  rm -rf "$dir"
  mv "$tmp/cargo-about-$v-$t" "$dir"
fi
cd "$app"
mkdir -p target
out=target/THIRD-PARTY-NOTICES.txt
# (the crates of every target, then the notices from them alone: no network, the same text each run)
cargo fetch --locked --quiet
"$about" generate --fail --frozen -m awva-app/Cargo.toml -c tools/licences/about.toml tools/licences/notices.hbs -o "$out"
# the typeface's licence, which goes with every copy of the font
{
  printf '%s\n%s\n\n' -------------------------------------------------------------------------------- \
    "DM Sans (the typeface, compiled into the app): SIL Open Font License 1.1"
  tr -d '\r' < assets/fonts/DMSans-OFL.txt
} >> "$out"
echo "app/$out"
