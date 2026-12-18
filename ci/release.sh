#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Job "release" (a tag v<version>): the plugins' release archives the "plugins" jobs made (in dist/)
# with SHA256SUMS, published as a GitHub release. The tag must be plugins/CMakeLists.txt's version.
# Usage: ci/release.sh        GITHUB_REF_NAME: the tag; GH_TOKEN: gh's token
# shellcheck source=ci/lib.sh
. "$(dirname "$0")/lib.sh"
need gh sha256sum sed
v="$(sed -n 's/^project(awva_plugins VERSION \([0-9.]*\).*/\1/p' plugins/CMakeLists.txt)"
[ "${GITHUB_REF_NAME:?}" = "v$v" ] || { echo "tag $GITHUB_REF_NAME but plugins/CMakeLists.txt says $v" >&2; exit 1; }
# shellcheck disable=SC2035 # (the names as they are, for sha256sum -c)
(cd dist && sha256sum -- *.zip > SHA256SUMS && cat SHA256SUMS)
gh release create "$GITHUB_REF_NAME" dist/*.zip dist/SHA256SUMS --title "awva plugins $GITHUB_REF_NAME" --notes-file plugins/NOTICE
