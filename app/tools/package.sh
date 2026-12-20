#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The app as people get it: its bundle (the app, the CLI, the built-in engines beside them, LICENSE,
# NOTICE and THIRD-PARTY-NOTICES.txt) and the bundle's archive and installer, from the app's build
# (app/target: the app and awva_app_cli, the core inside each), the built-in engines
# (plugins/build/app/engines: plugins/build.sh app) and the third-party notices
# (app/target/THIRD-PARTY-NOTICES.txt: app/tools/notices.sh).
#   windows-x64      app/build/awva/: awva.exe, awva_app_cli.exe, the Windows MIDI Services SDK's DLL
#                    and .pri (MIDI 2.0: ioquay-sys puts them beside the executables), engines/*.dll,
#                    the Microsoft C++ runtime app-local (msvcp140, vcruntime140, vcruntime140_1:
#                    the app and the MIDI SDK need them on a PC without the Redistributable)
#                    -> dist/awva-app-<version>-windows-x64.zip and .msi (WiX 5: per user, no
#                    administrator; app/tools/installer/awva.wxs)
#   macos-universal  app/build/awva.app: Contents/MacOS/awva and awva_app_cli,
#                    Contents/Resources/engines/*.dylib, awva.icns and the licences; every binary arm64 + x86_64 (checked); signed with the hardened
#                    runtime (app/tools/awva.entitlements)
#                    -> dist/awva-app-<version>-macos-universal.zip and .dmg
#   linux-x64        app/build/awva/: awva, awva_app_cli, engines/*.so
#                    -> dist/awva-app-<version>-linux-x64.tar.gz
# Signing (app/tools/sign.sh): with SIGNING=true, Authenticode (the binaries, then the .msi) and
# Developer ID (the bundle, then the .dmg, notarized, both stapled); else macOS ad hoc.
# The app finds the engines beside it (macOS: ../Resources/engines), and so does the CLI.
# Usage: app/tools/package.sh <platform> [ui]   ui: the app's executable (default app/target/release/awva,
#        macOS app/target/universal/awva; the CLI beside it). Prints the archives' paths (from the
#        repository's root).
set -euo pipefail
platform="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
engines="$root/plugins/build/app/engines"
out="$root/app/build"
version="$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' "$root/app/Cargo.toml" | head -1)"
notices="$root/app/target/THIRD-PARTY-NOTICES.txt"
[ -s "$notices" ] || { echo "package.sh: no $notices (app/tools/notices.sh makes it)" >&2; exit 1; }
sign="$root/app/tools/sign.sh"
"$sign" check >&2
mkdir -p "$out" "$root/dist"
licences() { cp "$root/LICENSE" "$root/NOTICE" "$notices" "$1/"; } # <dir>
# WiX 5.0.2 (MS-RL; WiX 6 and later carry the Open Source Maintenance Fee), the NuGet package pinned
# (version, sha256), in ~/.cache/awva-tools; it runs on .NET 6 or later
wix() {
  local v=5.0.2 sum=f30ef0c74e2a986126539c5780be93ac24e8136eaf723b1937b26272703ae173 d t got
  d="${XDG_CACHE_HOME:-$HOME/.cache}/awva-tools/wix-$v"
  if [ ! -x "$d/tools/net6.0/any/wix.exe" ]; then
    t="$(mktemp -d)"
    curl -fsSL --retry 3 -o "$t/wix.zip" "https://api.nuget.org/v3-flatcontainer/wix/$v/wix.$v.nupkg"
    got="$(sha256sum "$t/wix.zip" | cut -d' ' -f1)"
    [ "$got" = "$sum" ] || { echo "package.sh: WiX $v: sha256 $got, expected $sum" >&2; exit 1; }
    mkdir -p "$t/x" && (cd "$t/x" && unzip -q ../wix.zip)
    mkdir -p "$(dirname "$d")" && rm -rf "$d" && mv "$t/x" "$d" && rm -rf "$t"
  fi
  echo "$d/tools/net6.0/any/wix.exe"
}
case "$platform" in
windows-x64)
  ui="${2:-$root/app/target/release/awva.exe}"
  bin="$(dirname "$ui")"
  b="$out/awva"
  rm -rf "$b"
  mkdir -p "$b/engines"
  cp "$ui" "$bin/awva_app_cli.exe" "$b/"
  for f in Windows.Devices.Midi2.dll Windows.Devices.Midi2.pri; do [ ! -f "$bin/$f" ] || cp "$bin/$f" "$b/"; done
  cp "$engines"/*.dll "$b/engines/"
  # the C++ runtime, from this machine's Visual Studio (its Microsoft.VC14x.CRT redistributable)
  vswhere="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
  [ -x "$vswhere" ] || { echo "package.sh: no vswhere.exe (Visual Studio's C++ tools are needed)" >&2; exit 1; }
  for dll in msvcp140.dll vcruntime140.dll vcruntime140_1.dll; do
    # (every Visual Studio installed: Build Tools often come without the redistributable)
    f="$("$vswhere" -all -products '*' -find "VC/Redist/MSVC/*/x64/Microsoft.VC14*.CRT/$dll" | tr -d '\r' | sort | tail -1)"
    [ -n "$f" ] || { echo "package.sh: the C++ runtime's $dll was not found (Visual Studio's redistributable)" >&2; exit 1; }
    cp "$(cygpath -u "$f")" "$b/"
  done
  licences "$b"
  "$sign" windows "$b/awva.exe" "$b/awva_app_cli.exe" "$b"/engines/*.dll >&2
  z="dist/awva-app-$version-$platform.zip"
  rm -f "$root/$z"
  "$(command -v python3 || command -v python)" -I -c 'import shutil, sys; shutil.make_archive(sys.argv[1][:-4], "zip", sys.argv[2])' "$root/$z" "$b"
  m="dist/awva-app-$version-$platform.msi"
  rm -f "$root/$m"
  "$(wix)" build -nologo -arch x64 -d "Version=$version" -d "Bundle=$(cygpath -w "$b")" \
    -d "Icon=$(cygpath -w "$root/app/assets/icon/awva.ico")" -o "$(cygpath -w "$root/$m")" \
    "$(cygpath -w "$root/app/tools/installer/awva.wxs")" >&2
  rm -f "$root/${m%.msi}.wixpdb"
  "$sign" windows "$root/$m" >&2
  echo "$m"
  ;;
macos-universal)
  ui="${2:-$root/app/target/universal/awva}"
  b="$out/awva.app"
  rm -rf "$b"
  mkdir -p "$b/Contents/MacOS" "$b/Contents/Resources/engines"
  cp "$ui" "$(dirname "$ui")/awva_app_cli" "$b/Contents/MacOS/"
  cp "$engines"/*.dylib "$b/Contents/Resources/engines/"
  licences "$b/Contents/Resources"
  # the icon: every size iconutil wants, from the 1024 px one
  set_dir="$(mktemp -d)/awva.iconset"
  mkdir -p "$set_dir"
  for s in 16 32 128 256 512; do
    sips -z $s $s "$root/app/assets/icon/awva.png" --out "$set_dir/icon_${s}x${s}.png" > /dev/null
    sips -z $((2 * s)) $((2 * s)) "$root/app/assets/icon/awva.png" --out "$set_dir/icon_${s}x${s}@2x.png" > /dev/null
  done
  iconutil -c icns "$set_dir" -o "$b/Contents/Resources/awva.icns"
  rm -rf "$(dirname "$set_dir")"
  cat > "$b/Contents/Info.plist" << END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleExecutable</key><string>awva</string>
	<key>CFBundleIconFile</key><string>awva</string>
	<key>CFBundleIdentifier</key><string>com.sorbet-ai.awva.app</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>awva</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$version</string>
	<key>CFBundleVersion</key><string>$version</string>
	<key>LSApplicationCategoryType</key><string>public.app-category.music</string>
	<key>LSMinimumSystemVersion</key><string>11.0</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>NSHumanReadableCopyright</key><string>Copyright 2026 Sorbet AI</string>
	<key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
END
  for f in "$b/Contents/MacOS/awva" "$b/Contents/MacOS/awva_app_cli" "$b"/Contents/Resources/engines/*.dylib; do
    archs="$(lipo -archs "$f")"
    case "$archs" in *arm64*x86_64* | *x86_64*arm64*) ;; *) echo "package.sh: not universal ($archs): $f" >&2; exit 1 ;; esac
  done
  "$sign" macos-bundle "$b" "$root/app/tools/awva.entitlements" >&2
  # the disk image: the app and a link to /Applications (signed, notarized and stapled with
  # SIGNING=true, and the app stapled with it), then the zip of the app as it is now
  d="dist/awva-app-$version-$platform.dmg"
  rm -f "$root/$d"
  stage="$(mktemp -d)"
  ditto "$b" "$stage/awva.app"
  ln -s /Applications "$stage/Applications"
  # (hdiutil now and then fails with "Resource busy": again, up to 4 times)
  n=0
  until hdiutil create -quiet -volname awva -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$root/$d"; do
    n=$((n + 1))
    [ "$n" -lt 4 ] || { echo "package.sh: hdiutil create failed" >&2; exit 1; }
    sleep 5
  done
  rm -rf "$stage"
  hdiutil verify -quiet "$root/$d"
  "$sign" macos-file "$root/$d" >&2
  "$sign" notarize "$root/$d" "$b" >&2
  z="dist/awva-app-$version-$platform.zip"
  rm -f "$root/$z"
  ditto -c -k --keepParent "$b" "$root/$z"
  echo "$d"
  ;;
linux-x64)
  ui="${2:-$root/app/target/release/awva}"
  b="$out/awva"
  rm -rf "$b"
  mkdir -p "$b/engines"
  cp "$ui" "$(dirname "$ui")/awva_app_cli" "$b/"
  cp "$engines"/*.so "$b/engines/"
  licences "$b"
  z="dist/awva-app-$version-$platform.tar.gz"
  rm -f "$root/$z"
  tar -czf "$root/$z" -C "$out" awva
  ;;
*)
  echo "package.sh: no platform $platform (windows-x64, macos-universal, linux-x64)" >&2
  exit 2
  ;;
esac
echo "$z"
