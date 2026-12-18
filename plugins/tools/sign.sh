#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# Signs the built plugins with the release certificates (ci/plugins.sh, when SIGNING=true; off until
# the secrets exist: README, "Signing"). From the environment:
#   macOS:   MACOS_CERTIFICATE_P12_BASE64, MACOS_CERTIFICATE_PASSWORD, MACOS_SIGNING_IDENTITY
#            ("Developer ID Application: ...")
#   Windows: WINDOWS_CERTIFICATE_PFX_BASE64, WINDOWS_CERTIFICATE_PASSWORD
# The certificate goes into a temporary keychain or file, removed after.
# Usage: tools/sign.sh
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
B="$HERE/build"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
case "$(uname -s)" in
Darwin)
  kc="$tmp/signing.keychain-db"
  kcpw="$(uuidgen)"
  security create-keychain -p "$kcpw" "$kc"
  security set-keychain-settings -lut 3600 "$kc"
  security unlock-keychain -p "$kcpw" "$kc"
  echo "$MACOS_CERTIFICATE_P12_BASE64" | base64 --decode > "$tmp/cert.p12"
  security import "$tmp/cert.p12" -k "$kc" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
  rm -f "$tmp/cert.p12"
  security set-key-partition-list -S apple-tool:,apple: -s -k "$kcpw" "$kc"
  # shellcheck disable=SC2046 # the keychain list, word by word
  security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')
  for b in "$B"/awva_*.clap "$B"/awva_*.vst3 "$B"/awva_*.component; do
    codesign --force --deep --options runtime --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$b"
  done
  ;;
MINGW* | MSYS* | CYGWIN*)
  echo "$WINDOWS_CERTIFICATE_PFX_BASE64" | base64 --decode > "$tmp/cert.pfx"
  signtool="$(ls "/c/Program Files (x86)/Windows Kits/10/bin/"*/x64/signtool.exe | tail -n 1)"
  for f in "$B"/awva_*.clap $(find "$B" -path '*awva_*.vst3' -type f); do
    "$signtool" sign //f "$(cygpath -w "$tmp/cert.pfx")" //p "$WINDOWS_CERTIFICATE_PASSWORD" //fd sha256 \
      //tr http://timestamp.digicert.com //td sha256 "$(cygpath -w "$f")"
  done
  ;;
*) echo "sign.sh: no signing on $(uname -s)" ;;
esac
