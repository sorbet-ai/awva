#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The release archive of this platform's build: dist/awva-plugins-<version>-<platform>.zip (dist/ at
# the repository's root), with
#   CLAP/awva_<engine>.clap   VST3/awva_<engine>.vst3   AU/awva_<engine>.component (macOS)
#   LICENSE NOTICE README.md THIRD-PARTY-NOTICES.txt (the Rust crates and DM Sans:
#   build/THIRD-PARTY-NOTICES.txt, which tools/notices.sh plugins makes), and licenses/: the licence
#   texts of the rest (NOTICE says which applies to what)
# The bundles are signed here (../tools/sign.sh): with SIGNING=true Authenticode (Windows: each
# binary) or Developer ID (macOS: each bundle, then the archive notarized, each bundle stapled and the
# archive made again); else macOS ad hoc and Windows not at all. (macOS: ditto, which keeps the
# bundles' signatures as they are.) Prints the archive's path, from the repository's root.
# Usage: tools/package.sh PLATFORM      (e.g. windows-x64, macos-universal)
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ROOT="$(cd "$HERE/.." && pwd)" # (awva: the engines' LICENSE, NOTICE, PROVENANCE.md)
B="$HERE/build"
platform="${1:?usage: tools/package.sh PLATFORM}"
notices="$B/THIRD-PARTY-NOTICES.txt"
[ -s "$notices" ] || { echo "package.sh: no $notices (tools/notices.sh plugins makes it)" >&2; exit 1; }
sign="$ROOT/tools/sign.sh"
"$sign" check >&2
version="$(sed -n 's/^project(awva_plugins VERSION \([0-9.]*\).*/\1/p' "$HERE/CMakeLists.txt")"
name="awva-plugins-$version-$platform"
out="$ROOT/dist/$name"
rm -rf "$out" "$out.zip"
mkdir -p "$out/CLAP" "$out/VST3"
cp -R "$B"/awva_*.clap "$out/CLAP/"
cp -R "$B"/awva_*.vst3 "$out/VST3/"
if [ "$(uname -s)" = Darwin ]; then
  mkdir -p "$out/AU"
  cp -R "$B"/awva_*.component "$out/AU/"
fi
cp "$ROOT/LICENSE" "$HERE/NOTICE" "$HERE/README.md" "$notices" "$out/"
# the licence texts of what is not Rust (NOTICE says which applies to what)
L="$out/licenses"
D="$HERE/deps"
W="$HERE/third_party/clap-wrapper"
mkdir -p "$L"
cp "$ROOT/LICENSE" "$L/awva-LICENSE.txt"
cp "$ROOT/NOTICE" "$L/awva-NOTICE.txt"
cp "$ROOT/PROVENANCE.md" "$L/awva-PROVENANCE.md" # (the fastapprox BSD-3-Clause notice)
cp "$D/clap-1.2.10/LICENSE" "$L/clap-LICENSE.txt"
cp "$W/LICENSE" "$L/clap-wrapper-LICENSE.txt"
sed -n '1,/\*\//p' "$W/libs/fmt/fmt/format.h" > "$L/fmt-LICENSE.txt"
cp "$D/vst3sdk-3.8.0/LICENSE.txt" "$L/vst3sdk-LICENSE.txt"
cp "$W/libs/psl/README.md" "$L/presonus-plugin-extensions-README.md" # (public domain)
if [ "$(uname -s)" = Darwin ]; then cp "$D/AudioUnitSDK-1.1.0/LICENSE.txt" "$L/AudioUnitSDK-LICENSE.txt"; fi
bundles=("$out"/CLAP/*.clap "$out"/VST3/*.vst3)
zip_it() {
  rm -f "$out.zip"
  if [ "$(uname -s)" = Darwin ]; then
    (cd "$ROOT/dist" && ditto -c -k --keepParent "$name" "$name.zip")
  else
    (cd "$ROOT/dist" && "$(command -v python3 || command -v python)" -I -m zipfile -c "$name.zip" "$name")
  fi
}
case "$(uname -s)" in
Darwin)
  bundles+=("$out"/AU/*.component)
  "$sign" macos-bundle "${bundles[@]}" >&2
  zip_it
  "$sign" notarize "$out.zip" "${bundles[@]}" >&2
  zip_it # (again: the bundles as notarize left them, stapled with SIGNING=true)
  ;;
MINGW* | MSYS* | CYGWIN*)
  # the binaries: a CLAP is one, a VST3 bundle has one
  bins=("$out"/CLAP/*.clap)
  while IFS= read -r -d '' f; do bins+=("$f"); done < <(find "$out/VST3" -name '*.vst3' -type f -print0)
  "$sign" windows "${bins[@]}" >&2
  zip_it
  ;;
*) zip_it ;;
esac
echo "dist/$name.zip"
