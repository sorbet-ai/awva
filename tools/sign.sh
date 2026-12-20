#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The code signing of what awva ships, the app's (app/tools/package.sh) and the plugins'
# (plugins/tools/package.sh). With SIGNING=true it signs with the release identities: Windows
# Authenticode through Azure Artifact Signing, macOS Developer ID with the hardened runtime, notarized
# and stapled. SIGNING is off until the certificates exist (app/README.md, "Signing"); then Windows is
# not signed and macOS is signed ad hoc, the hardened runtime and the entitlements included, so every
# build runs as a signed one would and this script's macOS path runs in every build.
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
# Usage: tools/sign.sh check                  with SIGNING=true: every credential is there
#        tools/sign.sh windows <file>...      Authenticode (SIGNING=true; else nothing)
#        tools/sign.sh macos-bundle [--entitlements <file>] <bundle>...
#                                             every Mach-O inside each bundle (with the entitlements
#                                             when given: those in Contents/MacOS), then the bundle
#        tools/sign.sh macos-file <file>      a disk image (SIGNING=true; else nothing)
#        tools/sign.sh notarize <file> [<bundle>...]
#                                             <file> (a .dmg, or a .zip of the bundles) notarized,
#                                             the .dmg and each bundle stapled and checked (SIGNING=true)
set -euo pipefail
signing="${SIGNING:-false}"
cmd="${1:?usage: tools/sign.sh check | windows | macos-bundle | macos-file | notarize ...}"
shift
# shellcheck source=tools/pinned.sh
. "$(dirname "$0")/pinned.sh"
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

# the Artifact Signing client (signtool's dlib), pinned (tools/pinned.sh)
artifact_signing_dlib() {
  local v=1.0.151
  pinned "artifactsigning-$v" "https://api.nuget.org/v3-flatcontainer/microsoft.artifactsigning.client/$v/microsoft.artifactsigning.client.$v.nupkg" \
    35375a4bc4e1102da729fc3d8d9925f774c3baae6b8b7ff6398d948ca9ab0d8a bin/x64/Azure.CodeSigning.Dlib.dll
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

# a keychain of this run's own (MACOS_KEYCHAIN), with the Developer ID certificate and its key. No
# credential is ever on a command line: the certificate's password reaches openssl through the
# environment, and the key (in memory only, never in a file) goes on in a .p12 under the keychain's
# one-time password, which security import takes
keychain_open() {
  kc_dir="$(mktemp -d)"
  MACOS_KEYCHAIN="$kc_dir/signing.keychain-db"
  local kcpw pem
  kcpw="$(uuidgen)" # (this keychain's own, made here: no credential)
  security create-keychain -p "$kcpw" "$MACOS_KEYCHAIN"
  trap keychain_close EXIT
  security set-keychain-settings -lut 3600 "$MACOS_KEYCHAIN"
  security unlock-keychain -p "$kcpw" "$MACOS_KEYCHAIN"
  printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 --decode > "$kc_dir/cert.p12"
  pem="$(/usr/bin/openssl pkcs12 -in "$kc_dir/cert.p12" -passin env:MACOS_CERTIFICATE_PASSWORD -nodes 2> /dev/null)" ||
    { echo "sign.sh: MACOS_CERTIFICATE_P12_BASE64 is no .p12 that MACOS_CERTIFICATE_PASSWORD opens" >&2; exit 1; }
  rm -f "$kc_dir/cert.p12"
  # (the key and the certificates each from a pipe of its own: openssl reads them one after the other)
  ONCE="$kcpw" /usr/bin/openssl pkcs12 -export -in <(printf '%s\n' "$pem") -inkey <(printf '%s\n' "$pem") \
    -passout env:ONCE -out "$kc_dir/once.p12"
  security import "$kc_dir/once.p12" -k "$MACOS_KEYCHAIN" -P "$kcpw" -T /usr/bin/codesign > /dev/null
  rm -f "$kc_dir/once.p12"
  security set-key-partition-list -S apple-tool:,apple: -s -k "$kcpw" "$MACOS_KEYCHAIN" > /dev/null
  # shellcheck disable=SC2046 # the keychain list, word by word
  security list-keychains -d user -s "$MACOS_KEYCHAIN" $(security list-keychains -d user | tr -d '"')
}
# the notary service's credentials as notarytool's profile "awva" in this run's keychain: its
# password typed at notarytool's own prompt (expect, from the environment: no command line, no echo)
notary_profile() {
  MACOS_KEYCHAIN="$MACOS_KEYCHAIN" /usr/bin/expect -f - << 'END'
log_user 0
set timeout 120
spawn xcrun notarytool store-credentials awva --apple-id $env(MACOS_NOTARY_APPLE_ID) --team-id $env(MACOS_NOTARY_TEAM_ID) --keychain $env(MACOS_KEYCHAIN) --no-validate
expect {
  "App-specific password for" { send -- "$env(MACOS_NOTARY_PASSWORD)\r" }
  timeout { puts stderr "sign.sh: no password prompt from notarytool store-credentials"; exit 1 }
  eof { puts stderr "sign.sh: notarytool store-credentials ended before its password prompt"; exit 1 }
}
expect eof
exit [lindex [wait] 3]
END
}
keychain_close() {
  # shellcheck disable=SC2046 # the keychain list, word by word
  security list-keychains -d user -s $(security list-keychains -d user | tr -d '"' | grep -vF "$MACOS_KEYCHAIN")
  security delete-keychain "$MACOS_KEYCHAIN" 2> /dev/null || true
  rm -rf "$kc_dir"
}

# each bundle: every Mach-O in it but the main executable (the libraries, the engines; with the
# entitlements, when given, the other executables in Contents/MacOS too: the app's CLI loads engines
# as the app does), then the bundle: the hardened runtime; ad hoc unless SIGNING=true
sign_macos_bundle() {
  local id=- ts=() ent=() b f main e
  if [ "${1:-}" = --entitlements ]; then
    ent=(--entitlements "${2:?macos-bundle: --entitlements <file>}")
    shift 2
  fi
  if [ "$signing" = true ]; then
    check
    keychain_open
    id="$MACOS_SIGNING_IDENTITY" ts=(--timestamp --keychain "$MACOS_KEYCHAIN")
  fi
  for b in "$@"; do
    main="$b/Contents/MacOS/$(/usr/libexec/PlistBuddy -c "Print :CFBundleExecutable" "$b/Contents/Info.plist")"
    while IFS= read -r -d '' f; do
      [ "$f" != "$main" ] || continue
      case "$(file -b "$f")" in *Mach-O*) ;; *) continue ;; esac
      e=()
      case "$f" in "$b/Contents/MacOS/"*) e=("${ent[@]+"${ent[@]}"}") ;; esac
      codesign --force --options runtime "${ts[@]+"${ts[@]}"}" "${e[@]+"${e[@]}"}" --sign "$id" "$f"
    done < <(find "$b/Contents" -type f -print0)
    codesign --force --options runtime "${ts[@]+"${ts[@]}"}" "${ent[@]+"${ent[@]}"}" --sign "$id" "$b"
    codesign --verify --strict --deep "$b"
  done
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
  local f="$1" b
  shift
  keychain_open
  notary_profile
  xcrun notarytool submit "$f" --keychain-profile awva --keychain "$MACOS_KEYCHAIN" --wait --timeout 30m
  # (a .zip carries no ticket: its bundles do)
  case "$f" in
  *.dmg)
    xcrun stapler staple "$f"
    # Gatekeeper's verdict, as on a Mac that downloaded it
    spctl --assess --type open --context context:primary-signature -v "$f"
    ;;
  esac
  for b in "$@"; do
    xcrun stapler staple "$b"
    case "$b" in
    *.app) spctl --assess --type execute -v "$b" ;;
    *) xcrun stapler validate "$b" ;; # (a plugin is no app: Gatekeeper assesses it in its host)
    esac
  done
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
