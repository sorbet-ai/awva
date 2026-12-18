#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# macOS: the release archive (tools/package.sh's) notarized, each bundle stapled, and the archive
# made again (ci/plugins.sh, when SIGNING=true). From the environment: MACOS_NOTARY_APPLE_ID,
# MACOS_NOTARY_TEAM_ID, MACOS_NOTARY_PASSWORD (an app-specific password).
# Usage: tools/notarize.sh <archive.zip>
set -euo pipefail
zip="${1:?usage: tools/notarize.sh <archive.zip>}"
xcrun notarytool submit "$zip" --apple-id "$MACOS_NOTARY_APPLE_ID" --team-id "$MACOS_NOTARY_TEAM_ID" \
  --password "$MACOS_NOTARY_PASSWORD" --wait
d="$(dirname "$zip")/$(basename "$zip" .zip)"
for b in "$d"/CLAP/*.clap "$d"/VST3/*.vst3 "$d"/AU/*.component; do xcrun stapler staple "$b"; done
rm -f "$zip"
(cd "$(dirname "$zip")" && ditto -c -k --keepParent "$(basename "$d")" "$(basename "$d").zip")
