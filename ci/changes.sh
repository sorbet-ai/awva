#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "changes": whether the commits since BASE touch the plugins, the app, or what they are built
# from (the engines, C++ and Rust, the SDK, the component, the presets, the icons, the harness, the
# release tools: notices and signing, the submodules,
# CI). Prints "plugins=true" or "plugins=false" (GitHub: into $GITHUB_OUTPUT too), which gates the
# jobs "plugins" and "app". With no usable BASE (a new branch's first push, a tag, a rewritten history), it is
# the merge base with origin/main; on main itself with none, true.
# Usage: ci/changes.sh [BASE]
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
need git
paths=(plugins app host param Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml dsp sdk component presets assets rust
  tools/harness tools/licences tools/notices.sh tools/pinned.sh tools/sign.sh tools/version.sh third_party .gitmodules ci/lib.sh
  ci/common.sh ci/changes.sh ci/plugins.sh ci/app.sh ci/plugins-linux.Dockerfile .github/workflows)
base="${1:-}"
case "$base" in "" | 0000000000000000000000000000000000000000) base="" ;; esac
if [ -n "$base" ] && ! git cat-file -e "$base^{commit}" 2> /dev/null; then base=""; fi
if [ -z "$base" ] && git rev-parse -q --verify origin/main > /dev/null; then
  base="$(git merge-base HEAD origin/main 2> /dev/null || true)"
  [ "$base" != "$(git rev-parse HEAD)" ] || base="" # (main itself: no base)
fi
if [ -z "$base" ]; then
  r=true
  echo "no base to compare with: every job runs" >&2
elif git diff --quiet "$base" HEAD -- "${paths[@]}"; then
  r=false
else
  r=true
  git diff --stat "$base" HEAD -- "${paths[@]}" | tail -n 1 >&2
fi
echo "plugins=$r"
if [ -n "${GITHUB_OUTPUT:-}" ]; then echo "plugins=$r" >> "$GITHUB_OUTPUT"; fi
