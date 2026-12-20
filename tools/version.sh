#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# awva's version, the one source of it: the hosts' workspace's (Cargo.toml, [workspace.package]),
# which the plugins (plugins/CMakeLists.txt, the CLAP descriptor) and the app take. The archives'
# names and the release's tag (v<version>) are made from it.
# Usage: tools/version.sh      (prints it; fails when Cargo.toml has none)
set -euo pipefail
v="$(sed -n 's/^version = "\([0-9][0-9.]*\)"$/\1/p' "$(dirname "$0")/../Cargo.toml" | head -1)"
[ -n "$v" ] || { echo "version.sh: no version in Cargo.toml" >&2; exit 1; }
echo "$v"
