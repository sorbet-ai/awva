# shellcheck shell=bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Sourced by the release tools (tools/notices.sh, tools/sign.sh, app/tools/package.sh): the tools
# they download, each pinned by its URL and sha256, kept in ${XDG_CACHE_HOME:-~/.cache}/awva-tools.
#   pinned <name> <url> <sha256> <file>   prints the path of <file> (a path in the archive: a .tar.gz,
#                                         or a .zip or .nupkg) in the tool's folder there, after
#                                         fetching, checking and unpacking it when it is not there
# The archive is unpacked beside its place and moved there whole, so a run that stops half-way, or
# another run fetching the same tool at once, never leaves a part of it in place.
pinned() {
  local name="$1" url="$2" sum="$3" file="$4" cache d t got
  cache="${XDG_CACHE_HOME:-$HOME/.cache}/awva-tools"
  d="$cache/$name"
  if [ ! -f "$d/$file" ]; then
    mkdir -p "$cache"
    t="$(mktemp -d "$cache/.$name.XXXXXX")"
    curl -fsSL --retry 3 -o "$t/archive" "$url"
    got="$( (sha256sum "$t/archive" 2> /dev/null || shasum -a 256 "$t/archive") | cut -d' ' -f1)"
    if [ "$got" != "$sum" ]; then
      rm -rf "$t"
      echo "pinned: $name ($url): sha256 $got, expected $sum" >&2
      return 1
    fi
    mkdir "$t/x"
    case "$url" in
    *.tar.gz) tar -xzf "$t/archive" -C "$t/x" ;;
    *) "$(command -v python3 || command -v python)" -I -m zipfile -e "$t/archive" "$t/x" ;; # (no unzip on GitHub's Windows runners)
    esac
    [ -f "$t/x/$file" ] || { rm -rf "$t"; echo "pinned: $name has no $file" >&2; return 1; }
    # (another run may have put it in place meanwhile: then that one stays)
    if [ ! -f "$d/$file" ]; then
      rm -rf "$d"
      mv "$t/x" "$d"
    fi
    rm -rf "$t"
  fi
  echo "$d/$file"
}
