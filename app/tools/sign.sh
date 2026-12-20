#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The app's code signing (app/tools/package.sh runs it). With SIGNING=true it signs with the release
# identities: Windows Authenticode through Azure Artifact Signing, macOS Developer ID with the hardened
# runtime, notarized and stapled. SIGNING is off until the certificates exist (app/README.md,
# "Signing"); then Windows is not signed and macOS is signed ad hoc, the hardened runtime and the
# entitlements included, so every build runs as a signed one would.
# The credentials come from the environment: ci/local.sh takes them from fnox (`git config
# ci.fnox-profile`, default "signing"), GitHub's workflow from the repository's secrets, both by these
# names (none is ever printed or written to a file but the temporary keychain's certificate):
#   Windows  AZURE_TENANT_ID, AZURE_CLIENT_ID, AZURE_CLIENT_SECRET (an app registration with the
#            "Artifact Signing Certificate Profile Signer" role), WINDOWS_SIGNING_ENDPOINT (the
#            account's region, e.g. https://eus.codesigning.azure.net), WINDOWS_SIGNING_ACCOUNT,
#            WINDOWS_SIGNING_PROFILE (the certificate profile)
#   macOS    MACOS_CERTIFICATE_P12_BASE64, MACOS_CERTIFICATE_PASSWORD (the "Developer ID
#            Application" certificate and key, .p12), MACOS_SIGNING_IDENTITY ("Developer ID
#            Application: <name> (<team>)"), MACOS_NOTARY_APPLE_ID, MACOS_NOTARY_TEAM_ID,
#            MACOS_NOTARY_PASSWORD (an app-specific password)
# Usage: app/tools/sign.sh check                     with SIGNING=true: every credential is there
#        app/tools/sign.sh windows <file>...         Authenticode (SIGNING=true; else nothing)
#        app/tools/sign.sh macos-bundle <app> <entitlements>   every binary inside, then the bundle
#        app/tools/sign.sh macos-file <file>         a disk image (SIGNING=true; else nothing)
#        app/tools/sign.sh notarize <file> [<staple>...]   notarized, stapled (SIGNING=true)
set -euo pipefail
signing="${SIGNING:-false}"
cmd="${1:?usage: app/tools/sign.sh check | windows | macos-bundle | macos-file | notarize ...}"
shift
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) os=windows ;; Darwin) os=macos ;; *) os=linux ;; esac

check() {
  local v missing=() names=()
  case "$os" in
  windows) names=(AZURE_TENANT_ID AZURE_CLIENT_ID AZURE_CLIENT_SECRET WINDOWS_SIGNING_ENDPOINT WINDOWS_SIGNING_ACCOUNT WINDOWS_SIGNING_PROFILE) ;;
  macos) names=(MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD MACOS_SIGNING_IDENTITY MACOS_NOTARY_APPLE_ID MACOS_NOTARY_TEAM_ID MACOS_NOTARY_PASSWORD) ;;
  *) return 0 ;;
  esac
  for v in "${names[@]}"; do [ -n "${!v:-}" ] || missing+=("$v"); done
  if [ ${#missing[@]} -gt 0 ]; then
    echo "sign.sh: SIGNING=true, but the environment has no ${missing[*]} (app/README.md, \"Signing\")" >&2
    exit 1
  fi
}

# the Artifact Signing client (signtool's dlib), pinned (version, sha256), in ~/.cache/awva-tools
artifact_signing_dlib() {
  local v=1.0.151 sum=35375a4bc4e1102da729fc3d8d9925f774c3baae6b8b7ff6398d948ca9ab0d8a d t got
  d="${XDG_CACHE_HOME:-$HOME/.cache}/awva-tools/artifactsigning-$v"
  if [ ! -f "$d/bin/x64/Azure.CodeSigning.Dlib.dll" ]; then
    t="$(mktemp -d)"
    curl -fsSL --retry 3 -o "$t/p.zip" "https://api.nuget.org/v3-flatcontainer/microsoft.artifactsigning.client/$v/microsoft.artifactsigning.client.$v.nupkg"
    got="$(sha256sum "$t/p.zip" | cut -d' ' -f1)"
    [ "$got" = "$sum" ] || { echo "sign.sh: Microsoft.ArtifactSigning.Client $v: sha256 $got, expected $sum" >&2; exit 1; }
    mkdir -p "$t/x" && (cd "$t/x" && unzip -q ../p.zip)
    mkdir -p "$(dirname "$d")" && rm -rf "$d" && mv "$t/x" "$d" && rm -rf "$t"
  fi
  echo "$d/bin/x64/Azure.CodeSigning.Dlib.dll"
}

sign_windows() {
  [ "$signing" = true ] || return 0
  check
  local signtool dlib meta f files=()
  signtool="$(find "/c/Program Files (x86)/Windows Kits/10/bin" -path '*/x64/signtool.exe' | sort -V | tail -1)"
  [ -n "$signtool" ] || { echo "sign.sh: no signtool.exe (the Windows SDK)" >&2; exit 127; }
  dlib="$(artifact_signing_dlib)"
  meta="$(mktemp -d)/metadata.json"
  # (the credentials from the environment only: AZURE_TENANT_ID, AZURE_CLIENT_ID, AZURE_CLIENT_SECRET)
  cat > "$meta" << END
{
  "Endpoint": "$WINDOWS_SIGNING_ENDPOINT",
  "CodeSigningAccountName": "$WINDOWS_SIGNING_ACCOUNT",
  "CertificateProfileName": "$WINDOWS_SIGNING_PROFILE",
  "ExcludeCredentials": ["ManagedIdentityCredential", "WorkloadIdentityCredential", "SharedTokenCacheCredential",
    "VisualStudioCredential", "VisualStudioCodeCredential", "AzureCliCredential", "AzurePowerShellCredential",
    "AzureDeveloperCliCredential", "InteractiveBrowserCredential"]
}
END
  for f in "$@"; do files+=("$(cygpath -w "$f")"); done
  MSYS_NO_PATHCONV=1 "$signtool" sign /v /fd SHA256 /tr http://timestamp.acs.microsoft.com /td SHA256 \
    /dlib "$(cygpath -w "$dlib")" /dmdf "$(cygpath -w "$meta")" "${files[@]}"
  rm -rf "$(dirname "$meta")"
  MSYS_NO_PATHCONV=1 "$signtool" verify /pa /q "${files[@]}"
}

# the Developer ID certificate in a keychain of its own, for this run only (MACOS_KEYCHAIN)
keychain_open() {
  kc_dir="$(mktemp -d)"
  MACOS_KEYCHAIN="$kc_dir/signing.keychain-db"
  local kcpw
  kcpw="$(uuidgen)"
  security create-keychain -p "$kcpw" "$MACOS_KEYCHAIN"
  security set-keychain-settings -lut 3600 "$MACOS_KEYCHAIN"
  security unlock-keychain -p "$kcpw" "$MACOS_KEYCHAIN"
  printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 --decode > "$kc_dir/cert.p12"
  security import "$kc_dir/cert.p12" -k "$MACOS_KEYCHAIN" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign > /dev/null
  rm -f "$kc_dir/cert.p12"
  security set-key-partition-list -S apple-tool:,apple: -s -k "$kcpw" "$MACOS_KEYCHAIN" > /dev/null
  # shellcheck disable=SC2046 # the keychain list, word by word
  security list-keychains -d user -s "$MACOS_KEYCHAIN" $(security list-keychains -d user | tr -d '"')
  trap keychain_close EXIT
}
keychain_close() {
  # shellcheck disable=SC2046 # the keychain list, word by word
  security list-keychains -d user -s $(security list-keychains -d user | tr -d '"' | grep -vF "$MACOS_KEYCHAIN")
  security delete-keychain "$MACOS_KEYCHAIN" 2> /dev/null || true
  rm -rf "$kc_dir"
}

# every Mach-O in the bundle but the main executable (the libraries, the engines; the other
# executables, the CLI, with the entitlements too: it loads engines as the app does), then the
# bundle: the hardened runtime, the entitlements; ad hoc unless SIGNING=true
sign_macos_bundle() {
  local app="$1" ent="$2" id=- ts=() f main e
  if [ "$signing" = true ]; then
    check
    keychain_open
    id="$MACOS_SIGNING_IDENTITY" ts=(--timestamp --keychain "$MACOS_KEYCHAIN")
  fi
  main="$app/Contents/MacOS/$(defaults read "$app/Contents/Info.plist" CFBundleExecutable)"
  while IFS= read -r -d '' f; do
    [ "$f" != "$main" ] || continue
    file -b "$f" | grep -q Mach-O || continue
    e=()
    case "$f" in "$app/Contents/MacOS/"*) e=(--entitlements "$ent") ;; esac
    codesign --force --options runtime "${ts[@]+"${ts[@]}"}" "${e[@]+"${e[@]}"}" --sign "$id" "$f"
  done < <(find "$app/Contents" -type f -print0)
  codesign --force --options runtime "${ts[@]+"${ts[@]}"}" --entitlements "$ent" --sign "$id" "$app"
  codesign --verify --strict --deep "$app"
}

sign_macos_file() {
  [ "$signing" = true ] || return 0
  check
  keychain_open
  codesign --force --timestamp --keychain "$MACOS_KEYCHAIN" --sign "$MACOS_SIGNING_IDENTITY" "$1"
  codesign --verify --strict "$1"
}

notarize() {
  [ "$signing" = true ] || return 0
  check
  local f="$1" s
  shift
  xcrun notarytool submit "$f" --apple-id "$MACOS_NOTARY_APPLE_ID" --team-id "$MACOS_NOTARY_TEAM_ID" \
    --password "$MACOS_NOTARY_PASSWORD" --wait --timeout 30m
  xcrun stapler staple "$f"
  for s in "$@"; do xcrun stapler staple "$s"; done
  # Gatekeeper's verdict, as on a Mac that downloaded it
  case "$f" in
  *.dmg) spctl --assess --type open --context context:primary-signature -v "$f" ;;
  *) spctl --assess --type execute -v "$f" ;;
  esac
  for s in "$@"; do spctl --assess --type execute -v "$s"; done
}

case "$cmd" in
check) if [ "$signing" = true ]; then check; fi ;;
windows) sign_windows "$@" ;;
macos-bundle) sign_macos_bundle "$@" ;;
macos-file) sign_macos_file "$@" ;;
notarize) notarize "$@" ;;
*)
  echo "sign.sh: no command $cmd (check, windows, macos-bundle, macos-file, notarize)" >&2
  exit 2
  ;;
esac
