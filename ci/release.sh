#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "release" (a tag v<version>): what the jobs "plugins" and "app" made for each platform (in
# dist/: the plugins' archives, the app's archives and installers) with SHA256SUMS, published as a
# GitHub release. The tag must be both the plugins' version (plugins/CMakeLists.txt) and the app's
# (app/Cargo.toml), and dist/ must have every platform's files.
# Usage: ci/release.sh        GITHUB_REF_NAME: the tag; GH_TOKEN: gh's token
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
need gh sha256sum sed
tag="${GITHUB_REF_NAME:?}"
plugins="$(sed -n 's/^project(awva_plugins VERSION \([0-9.]*\).*/\1/p' plugins/CMakeLists.txt)"
app="$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' app/Cargo.toml | head -1)"
[ "$tag" = "v$plugins" ] && [ "$tag" = "v$app" ] ||
  { echo "tag $tag, but the plugins are $plugins (plugins/CMakeLists.txt) and the app $app (app/Cargo.toml)" >&2; exit 1; }
v="${tag#v}"
files=("awva-plugins-$v-"{windows-x64,macos-universal,linux-x64}.zip
  "awva-app-$v-windows-x64".{zip,msi} "awva-app-$v-macos-universal".{zip,dmg} "awva-app-$v-linux-x64.tar.gz")
missing=()
for f in "${files[@]}"; do [ -s "dist/$f" ] || missing+=("$f"); done
[ ${#missing[@]} -eq 0 ] || { echo "dist/ has no ${missing[*]}" >&2; exit 1; }
(cd dist && sha256sum -- "${files[@]}" > SHA256SUMS && cat SHA256SUMS)
gh release create "$tag" "${files[@]/#/dist/}" dist/SHA256SUMS --title "awva $tag" --notes-file plugins/NOTICE
