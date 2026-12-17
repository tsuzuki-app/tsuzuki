#!/bin/bash
# Tsuzukiのdmgを作る。使い方: bash platforms/macos/scripts/make-dmg.sh [出力先のdmg]
# 既定の出力先は target/Tsuzuki.dmg。
# 環境変数:
#   TSUZUKI_DMGBUILD          dmgbuildの実行ファイル。Finderを起動せず背景とアイコン位置を設定する
#   TSUZUKI_HEADLESS_DMG=1     Finderを起動せず、アプリとApplicationsリンク入りのDMGを作る
#   TSUZUKI_SKIP_BUILD=1       既存の target/TsuzukiLab.app をそのまま使う(再ビルドしない)
#   TSUZUKI_CODESIGN_IDENTITY  アプリの署名(build-prototype.shと同じ。未指定なら開発用証明書)
#   TSUZUKI_DMG_SIGN_IDENTITY  dmgの署名に使う証明書。公証時はDeveloper ID Applicationを指定
#   TSUZUKI_NOTARY_PROFILE     設定すると、dmgを notarytool で公証してステープルする
#                              (事前に xcrun notarytool store-credentials で作ったプロファイル名)
#   TSUZUKI_NOTARY_KEYCHAIN    公証プロファイルを保存したキーチェーンのパス。未指定なら既定の検索先
set -euo pipefail

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd -- "$here/../../.." && pwd)"
dmg="${1:-$root/target/Tsuzuki.dmg}"
app="$root/target/TsuzukiLab.app"
volname="Tsuzuki"
dmg_identity="${TSUZUKI_DMG_SIGN_IDENTITY:-}"
notary_profile="${TSUZUKI_NOTARY_PROFILE:-}"

if [ -n "$notary_profile" ] && [ -z "$dmg_identity" ]; then
  echo "Set TSUZUKI_DMG_SIGN_IDENTITY to a Developer ID Application signing identity to notarize the DMG." >&2
  exit 1
fi

if [ "${TSUZUKI_SKIP_BUILD:-}" != "1" ]; then
  bash "$here/../build-prototype.sh" "$app"
fi
[ -d "$app" ] || { echo "app not found: $app" >&2; exit 1; }

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
# アプリはTsuzuki.appの名前で入れる(中の実行ファイルとバンドルIDはそのまま)。
cp -R "$app" "$stage/Tsuzuki.app"
if [ -n "$notary_profile" ]; then
  /usr/bin/codesign --force --options runtime --timestamp --sign "$dmg_identity" "$stage/Tsuzuki.app"
  /usr/bin/codesign --verify --strict --deep "$stage/Tsuzuki.app"
  signing_info="$(/usr/bin/codesign --display --verbose=2 "$stage/Tsuzuki.app" 2>&1)"
  if [[ "$signing_info" != *$'\nAuthority=Developer ID Application: '* ]]; then
    echo "Notarization requires a Developer ID Application signing identity." >&2
    exit 1
  fi
fi
if [ -z "${TSUZUKI_DMGBUILD:-}" ]; then
  ln -s /Applications "$stage/Applications"
fi

mkdir -p "$(dirname "$dmg")"
if [ -n "${TSUZUKI_DMGBUILD:-}" ]; then
  mkdir "$stage/art"
  /usr/bin/swift "$here/make-art.swift" "$stage/art"
  # Finderで背景が2倍の大きさにならないよう、1xのPNGだけを使う。
  "$TSUZUKI_DMGBUILD" --no-hidpi -s "$here/dmg-settings.py" \
    -D "app=$stage/Tsuzuki.app" -D "background=$stage/art/background.png" "$volname" "$dmg"
elif [ "${TSUZUKI_HEADLESS_DMG:-}" = 1 ]; then
  /usr/bin/hdiutil create -quiet -volname "$volname" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg"
else
  rm -f "$dmg"
  # 背景画像。Retina用の2x入りTIFFはFinderが2倍の大きさで表示したので、1xのPNGだけを使う。
  # Finderから見えないよう隠しフォルダに置く。
  art="$(mktemp -d)"
  /usr/bin/swift "$here/make-art.swift" "$art"
  mkdir "$stage/.background"
  cp "$art/background.png" "$stage/.background/background.png"
  rm -rf "$art"

  rw="$(mktemp -u).dmg"
  /usr/bin/hdiutil create -quiet -volname "$volname" -srcfolder "$stage" -fs HFS+ -format UDRW -ov "$rw"
  mnt="$(/usr/bin/hdiutil attach -readwrite -noverify -noautoopen "$rw" | /usr/bin/sed -n 's|.*\(/Volumes/.*\)$|\1|p' | /usr/bin/head -n 1)"
  # ウィンドウの大きさ・アイコンの位置と大きさ・背景をFinderに設定する(.DS_Storeに保存される)。
  /usr/bin/osascript <<OSA
  tell application "Finder"
    tell disk "$volname"
      open
      set current view of container window to icon view
      set toolbar visible of container window to false
      set statusbar visible of container window to false
      set the bounds of container window to {200, 120, 860, 520}
      set opts to the icon view options of container window
      set arrangement of opts to not arranged
      set icon size of opts to 128
      set text size of opts to 13
      set background picture of opts to file ".background:background.png"
      set position of item "Tsuzuki.app" of container window to {170, 190}
      set position of item "Applications" of container window to {490, 190}
      close
      open
      update without registering applications
      delay 2
      close
    end tell
  end tell
OSA
  /bin/sync
  /usr/bin/hdiutil detach -quiet "$mnt"
  /usr/bin/hdiutil convert -quiet "$rw" -format UDZO -ov -o "$dmg"
  rm -f "$rw"
fi

if [ -n "$notary_profile" ]; then
  /usr/bin/codesign --force --timestamp --sign "$dmg_identity" "$dmg"
  /usr/bin/codesign --verify --strict "$dmg"
  notary_command=(xcrun notarytool submit "$dmg" --keychain-profile "$notary_profile" --wait)
  if [ -n "${TSUZUKI_NOTARY_KEYCHAIN:-}" ]; then
    notary_command+=(--keychain "$TSUZUKI_NOTARY_KEYCHAIN")
  fi
  "${notary_command[@]}"
  xcrun stapler staple "$dmg"
  xcrun stapler validate "$dmg"
elif [ -n "$dmg_identity" ]; then
  /usr/bin/codesign --force --sign "$dmg_identity" "$dmg"
fi
echo "$dmg"
