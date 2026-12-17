#!/bin/bash
set -euo pipefail

source_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
app="${1:?Usage: bash build-prototype.sh /path/to/TsuzukiLab.app}"
ffi="${TSUZUKI_FFI_DIR:-$source_dir/../../target/macos-ffi}"
# Refresh Cargo's incremental build so the app embeds the current core and setup UI.
if [ -z "${TSUZUKI_FFI_DIR:-}" ] || [ ! -f "$ffi/libtsuzuki_ffi.a" ]; then
  bash "$source_dir/build-ffi.sh" "$ffi"
fi
mkdir -p "$app/Contents/MacOS"
swift_flags=(-swift-version 5)
if [ -n "${MACOSX_DEPLOYMENT_TARGET:-}" ]; then
  swift_flags+=(-target "$(uname -m)-apple-macos$MACOSX_DEPLOYMENT_TARGET")
fi
if [ "${TSUZUKI_DEMO_INPUT:-0}" = 1 ] || [ "${TSUZUKI_DEMO_TAB_INPUT:-0}" = 1 ]; then
  swift_flags+=(-D TSUZUKI_DEMO_INPUT)
fi
if [ "${TSUZUKI_TRACE_SCREEN_PERMISSION:-0}" = 1 ]; then
  swift_flags+=(-D TSUZUKI_TRACE_SCREEN_PERMISSION)
fi
# main.swift is the only file with top-level code; the generated bindings come in as a module.
/usr/bin/swiftc "${swift_flags[@]}" -o "$app/Contents/MacOS/TsuzukiLab" \
  -Xcc -fmodule-map-file="$ffi/tsuzuki_ffiFFI.modulemap" \
  "$source_dir/main.swift" "$source_dir/WindowCapture.swift" "$source_dir/PendingDots.swift" "$source_dir/NoticeCardView.swift" "$source_dir/StatusIcon.swift" "$source_dir/GuideWindow.swift" "$source_dir/Logic/ShellLogic.swift" "$source_dir/Logic/NoticeCardLogic.swift" "$source_dir/Logic/TextRecognition.swift" "$source_dir/Logic/StateLog.swift" "$ffi/tsuzuki_ffi.swift" \
  "$ffi/libtsuzuki_ffi.a" \
  -framework SystemConfiguration -framework Security -framework CoreFoundation \
  -framework ScreenCaptureKit -framework Vision -framework WebKit -framework ServiceManagement
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>org.tsuzuki.lab</string>
  <key>CFBundleExecutable</key>
  <string>TsuzukiLab</string>
  <key>CFBundleName</key>
  <string>Tsuzuki</string>
  <key>CFBundleDisplayName</key>
  <string>Tsuzuki</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSUIElement</key>
  <true/>
</dict>
</plist>
PLIST
# The menu shows this number. It is the version the release workflow checks the tag against.
version="$(/usr/bin/sed -n 's/^version = "\(.*\)"$/\1/p' "$source_dir/../windows/Cargo.toml" | /usr/bin/head -n 1)"
[ -n "$version" ] || { echo "Could not read the version from platforms/windows/Cargo.toml." >&2; exit 1; }
/usr/bin/plutil -insert CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
# アイコン(点3つ)。scripts/make-art.swiftが描く。
art="$(mktemp -d)"
trap 'rm -rf "$art"' EXIT
/usr/bin/swift "$source_dir/scripts/make-art.swift" "$art"
mkdir -p "$app/Contents/Resources"
/usr/bin/iconutil -c icns "$art/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
/usr/bin/plutil -lint "$app/Contents/Info.plist"
# Sign with an Apple Development certificate when there is one (Xcode > Settings > Accounts >
# Manage Certificates), or with the identity in TSUZUKI_CODESIGN_IDENTITY ("-" for ad hoc). A
# certificate carries a Team ID, so the Keychain's "Always Allow" survives a rebuild; an ad-hoc
# signature changes the Keychain's view of the app on every build. The ad-hoc signature declares
# the bundle identifier as its designated requirement so that the Accessibility grant, at least,
# survives a rebuild. This is for development builds only.
identity="${TSUZUKI_CODESIGN_IDENTITY:-$(/usr/bin/security find-identity -v -p codesigning \
  | /usr/bin/sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Apple Development: .*"$/\1/p' | /usr/bin/head -n 1)}"
if [ -n "$identity" ] && [ "$identity" != "-" ]; then
  /usr/bin/codesign --force --sign "$identity" "$app"
else
  /usr/bin/codesign --force --sign - --requirements '=designated => identifier "org.tsuzuki.lab"' "$app"
fi
/usr/bin/codesign --verify "$app"
