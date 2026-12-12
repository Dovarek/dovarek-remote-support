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

entitlements="flutter/macos/Runner/Release.entitlements"

# Sign the whole bundle in one consistent ad hoc pass, inside-out, so every
# nested framework, dylib and helper carries the same ad hoc signature as the app.
# 1. Every nested Mach-O file except the main executable.
while IFS= read -r -d '' item; do
  [[ "$item" == "$contents/MacOS/$APP_ID" ]] && continue
  if file -b "$item" | grep -q 'Mach-O'; then
    codesign --force --sign - "$item"
  fi
done < <(find "$contents" -type f -print0)

# 2. Nested bundles (frameworks and resource bundles), deepest first.
while IFS= read -r -d '' bundle; do
  # Resource-only bundles (for example privacy manifests) hold no code and are not signed.
  if [[ "$bundle" == *.framework ]] || find "$bundle" -type f -exec file -b {} + | grep -q 'Mach-O'; then
    codesign --force --sign - "$bundle"
  fi
done < <(find "$contents" -depth -type d \( -name '*.framework' -o -name '*.bundle' -o -name '*.xpc' -o -name '*.appex' \) -print0)

# 3. The outer app last, ad hoc, with the hardened runtime and the Release entitlements.
codesign --force --options runtime --sign - --entitlements "$entitlements" "$app"

# Checks after signing.
codesign --verify --deep --strict --verbose=2 "$app"

echo "Code signatures in the bundle:"
signature_failed=0
checked=0
while IFS= read -r -d '' item; do
  file -b "$item" | grep -q 'Mach-O' || continue
  checked=$((checked + 1))
  details=$(codesign -dv --verbose=4 "$item" 2>&1)
  team=$(printf '%s\n' "$details" | sed -n 's/^TeamIdentifier=//p')
  signature=$(printf '%s\n' "$details" | sed -n 's/^Signature=//p')
  flags=$(printf '%s\n' "$details" | sed -n 's/^CodeDirectory .*flags=\([^ ]*\).*/\1/p')
  printf '  %s: signature=%s team=%s flags=%s\n' "${item#"$app"/}" "${signature:-unknown}" "${team:-unknown}" "${flags:-unknown}"
  if [[ "$signature" != adhoc || ( "$team" != "not set" && -n "$team" ) ]]; then
    echo "  ERROR: expected an ad hoc signature with no Team ID" >&2
    signature_failed=1
  fi
done < <(find "$contents" -type f -print0)
test "$checked" -gt 0
test "$signature_failed" -eq 0

main_details=$(codesign -dv --verbose=4 "$contents/MacOS/$APP_ID" 2>&1)
printf '%s\n' "$main_details" | grep -q 'flags=.*runtime' || { echo "ERROR: hardened runtime is not set on the main binary" >&2; exit 1; }
main_entitlements=$(codesign -d --entitlements - --xml "$contents/MacOS/$APP_ID" 2>/dev/null || true)
printf '%s' "$main_entitlements" | grep -q 'com.apple.security.cs.allow-jit' || { echo "ERROR: Release entitlements are missing from the main binary" >&2; exit 1; }
if grep -q 'com.apple.security.cs.disable-library-validation' <<<"$main_entitlements"; then
  echo "Library validation is disabled on the main binary (ad hoc signatures have no Team ID)."
fi

# Smoke launch: start the app binary and confirm code signing does not kill it.
smoke_log="${RUNNER_TEMP:-/tmp}/dovarek-smoke-launch.log"
"$contents/MacOS/$APP_ID" >"$smoke_log" 2>&1 &
smoke_pid=$!
sleep 10
if kill -0 "$smoke_pid" 2>/dev/null; then
  echo "Smoke launch: the app was still running after 10 seconds."
  kill "$smoke_pid" 2>/dev/null || true
  wait "$smoke_pid" 2>/dev/null || true
else
  smoke_status=0
  wait "$smoke_pid" || smoke_status=$?
  echo "Smoke launch: the app exited with status $smoke_status."
fi
echo "Smoke launch output:"
cat "$smoke_log" || true
if grep -Eiq 'different Team IDs|not valid for use in process|code signature|CODE SIGNING|Library not loaded' "$smoke_log"; then
  echo "ERROR: the smoke launch hit a code signing failure" >&2
  exit 1
fi
if [[ "${smoke_status:-0}" -ge 128 ]]; then
  echo "ERROR: the smoke launch was killed by a signal (status $smoke_status)" >&2
  exit 1
fi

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

# Record checksums of the packaged files in the job log.
(cd dist && shasum -a 256 "$artifact-app.zip" "$artifact.dmg")
