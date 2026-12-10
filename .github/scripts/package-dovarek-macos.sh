#!/usr/bin/env bash
set -euo pipefail

app="flutter/build/macos/Build/Products/Release/$APP_ID.app"
contents="$app/Contents"
plist="$contents/Info.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")" = com.dovarek.remote-support
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist")" = "$APP_ID"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleURLTypes:0:CFBundleURLSchemes:0' "$plist")" = dovarek-remote-support
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' "$plist")" = "Dovarek Remote Support"
copyright=$(/usr/libexec/PlistBuddy -c 'Print :NSHumanReadableCopyright' "$plist")
[[ "$copyright" == *"Dovarek Technologies LLC"* && "$copyright" == *"RustDesk"* ]]
test -s "$contents/Resources/AppIcon.icns"
lipo "$contents/MacOS/$APP_ID" -verify_arch "$ARCH"
lipo "$contents/MacOS/service" -verify_arch "$ARCH"
cp LICENCE "$contents/Resources/LICENCE"

# Refresh the ad hoc seal after adding the service and license to the Xcode bundle.
codesign --force --sign - "$contents/MacOS/service"
codesign --force --options runtime --sign - --entitlements flutter/macos/Runner/Release.entitlements "$app"
codesign --verify --deep --strict "$app"

version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")
artifact="dovarek-remote-support-${version}-macos-${ARCH}"
mkdir -p dist
ditto -c -k --keepParent "$app" "dist/$artifact-app.zip"

staging=$(mktemp -d "$RUNNER_TEMP/dovarek-dmg.XXXXXX")
ditto "$app" "$staging/$APP_ID.app"
ln -s /Applications "$staging/Applications"
hdiutil create -volname "Dovarek Remote Support" -srcfolder "$staging" \
  -format UDZO "dist/$artifact.dmg"
hdiutil verify "dist/$artifact.dmg"
