#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! "$1" =~ ^[0-9]+$ ]]; then
  printf 'Usage: bash %s <GitHub Actions run ID with the ARM64 bridge>\n' "$0" >&2
  exit 2
fi

: "${FLUTTER_ROOT:?Set FLUTTER_ROOT to the Flutter 3.44.9 SDK}"
: "${VCPKG_ROOT:?Set VCPKG_ROOT to the pinned vcpkg checkout}"
test "$(uname -m)" = arm64
xcodebuild -version
xcrun --sdk macosx --show-sdk-version
for tool in brew cargo cmake gh gsed nasm ninja pkg-config pod python3 rustc; do
  command -v "$tool" >/dev/null || { printf 'Missing build dependency: %s\n' "$tool" >&2; exit 1; }
done

cd "$(git rev-parse --show-toplevel)"
export PATH="$FLUTTER_ROOT/bin:$PATH"
export RUSTUP_TOOLCHAIN=1.81.0
export MACOSX_DEPLOYMENT_TARGET=12.3
export VCPKG_DEFAULT_HOST_TRIPLET=arm64-osx
export LIBCLANG_PATH="$(brew --prefix llvm)/lib"
test -r "$LIBCLANG_PATH/libclang.dylib"
test "$(git -C "$VCPKG_ROOT" rev-parse HEAD)" = 9e593bb18ea69cc5095e012465dcd675a822ed0d
flutter --version --machine | python3 -c '
import json
import sys
version = json.load(sys.stdin)
if version["frameworkVersion"] != "3.44.9" or version["channel"] != "stable":
    sys.exit("Expected Flutter 3.44.9 stable")
'
rustc --version
bash .github/scripts/validate-dovarek-config.sh

repo=Dovarek/dovarek-remote-support
revision=$(git rev-parse HEAD)
if [[ "$(gh run view "$1" --repo "$repo" --json headSha --jq .headSha)" != "$revision" ]]; then
  printf 'The bridge must come from an Actions run for checkout %s\n' "$revision" >&2
  exit 1
fi
gh run download "$1" --repo "$repo" --name bridge-artifact-flutter-3.44 --dir .

flutter config --no-enable-swift-package-manager
PATH="$(brew --prefix gnu-sed)/libexec/gnubin:$PATH" bash .github/patches/apply_flutter_3.44_source_patches.sh
sed -i '' "s/platform :osx, '.*'/platform :osx, '$MACOSX_DEPLOYMENT_TARGET'/" flutter/macos/Podfile
sed -i '' "s/osx_minimum_system_version = \"10.14\"/osx_minimum_system_version = \"$MACOSX_DEPLOYMENT_TARGET\"/" Cargo.toml
sed -i '' "s/MACOSX_DEPLOYMENT_TARGET = 10.14;/MACOSX_DEPLOYMENT_TARGET = $MACOSX_DEPLOYMENT_TARGET;/" \
  flutter/macos/Runner.xcodeproj/project.pbxproj
sed -i '' 's/^\([[:space:]]*\)_setFramesEnabledState(false);/\1\/\/_setFramesEnabledState(false);/' \
  "$FLUTTER_ROOT/packages/flutter/lib/src/scheduler/binding.dart"

(cd flutter && flutter pub get --enforce-lockfile)
VCPKG_BINARY_SOURCES=clear "$VCPKG_ROOT/vcpkg" install --triplet "$VCPKG_DEFAULT_HOST_TRIPLET" \
  --x-install-root="$VCPKG_ROOT/installed"
python3 build.py --flutter --hwcodec --unix-file-copy-paste --screencapturekit

export APP_ID=Dovarek-Remote-Support ARCH=arm64
RUNNER_TEMP=$(mktemp -d)
export RUNNER_TEMP
trap 'rm -rf -- "$RUNNER_TEMP"' EXIT
bash .github/scripts/package-dovarek-macos.sh
