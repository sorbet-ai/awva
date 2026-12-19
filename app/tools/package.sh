#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The app as people get it: its bundle (the app, the CLI, the built-in engines beside them) and the
# bundle's archive, from the app's build (app/target: the app and awva_app_cli, the core inside each)
# and the built-in engines (plugins/build/app/engines: plugins/build.sh app).
#   windows-x64      app/build/awva/: awva.exe, awva_app_cli.exe, the Windows MIDI Services SDK's DLL
#                    and .pri (MIDI 2.0: ioquay-sys puts them beside the executables), engines/*.dll
#                    -> dist/awva-app-<version>-windows-x64.zip
#   macos-universal  app/build/awva.app: Contents/MacOS/awva and awva_app_cli,
#                    Contents/Resources/engines/*.dylib and awva.icns; every binary arm64 + x86_64
#                    (checked); ad-hoc signed (no identity yet)
#                    -> dist/awva-app-<version>-macos-universal.zip
#   linux-x64        app/build/awva/: awva, awva_app_cli, engines/*.so
#                    -> dist/awva-app-<version>-linux-x64.tar.gz
# The app finds the engines beside it (macOS: ../Resources/engines), and so does the CLI.
# Usage: app/tools/package.sh <platform> [ui]   ui: the app's executable (default app/target/release/awva,
#        macOS app/target/universal/awva; the CLI beside it). Prints the archive's path (from the
#        repository's root).
set -euo pipefail
platform="$1"
root="$(cd "$(dirname "$0")/../.." && pwd)"
engines="$root/plugins/build/app/engines"
out="$root/app/build"
version="$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' "$root/app/Cargo.toml" | head -1)"
mkdir -p "$out" "$root/dist"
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
  z="dist/awva-app-$version-$platform.zip"
  rm -f "$root/$z"
  "$(command -v python3 || command -v python)" -I -c 'import shutil, sys; shutil.make_archive(sys.argv[1][:-4], "zip", sys.argv[2])' "$root/$z" "$b"
  ;;
macos-universal)
  ui="${2:-$root/app/target/universal/awva}"
  b="$out/awva.app"
  rm -rf "$b"
  mkdir -p "$b/Contents/MacOS" "$b/Contents/Resources/engines"
  cp "$ui" "$(dirname "$ui")/awva_app_cli" "$b/Contents/MacOS/"
  cp "$engines"/*.dylib "$b/Contents/Resources/engines/"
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
  codesign --force --sign - "$b"/Contents/Resources/engines/*.dylib "$b/Contents/MacOS/awva_app_cli"
  codesign --force --sign - "$b"
  z="dist/awva-app-$version-$platform.zip"
  rm -f "$root/$z"
  ditto -c -k --keepParent "$b" "$root/$z"
  ;;
linux-x64)
  ui="${2:-$root/app/target/release/awva}"
  b="$out/awva"
  rm -rf "$b"
  mkdir -p "$b/engines"
  cp "$ui" "$(dirname "$ui")/awva_app_cli" "$b/"
  cp "$engines"/*.so "$b/engines/"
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
