#!/bin/bash
# Checks a built app without running it: verify-app.sh [path/to/Quietbus.app]
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

bundle="${1:-$app}"
plist="$bundle/Contents/Info.plist"
[[ -d "$bundle" ]] || fail "no app at $bundle"

plutil -lint "$plist"
for key in CFBundleIdentifier CFBundleShortVersionString \
  NSMicrophoneUsageDescription NSAudioCaptureUsageDescription; do
  [[ -n "$(plist_value "$plist" "$key")" ]] || fail "$key is empty"
done
[[ -f "$bundle/Contents/Resources/$(plist_value "$plist" CFBundleIconFile).icns" ]] ||
  fail "the icon is missing"

program="$bundle/Contents/MacOS/$(plist_value "$plist" CFBundleExecutable)"
[[ -x "$program" ]] || fail "$program is not a program"
[[ "$(lipo -archs "$program")" == arm64 ]] || fail "the program is not arm64 only"
wanted="$(plist_value "$plist" LSMinimumSystemVersion)"
actual="$(vtool -show-build "$program" | awk '$1 == "minos" { print $2 }')"
[[ "$actual" == "$wanted" ]] || fail "built for macOS $actual, Info.plist says $wanted"

codesign --verify --strict --verbose=2 "$bundle"
# Captured first: with pipefail, `grep -q` closing the pipe early would fail.
signature="$(codesign --display --verbose=2 "$bundle" 2>&1)"
grep -Eq 'flags=0x[0-9a-f]+\(.*runtime.*\)' <<<"$signature" ||
  fail "the hardened runtime is off"
entitlements="$(codesign --display --entitlements - --xml "$bundle" 2>/dev/null)"
microphone="$(plutil -extract 'com\.apple\.security\.device\.audio-input' raw -o - - <<<"$entitlements")" ||
  fail "the microphone entitlement is missing"
[[ "$microphone" == true ]] || fail "the microphone entitlement is off"
plugins="$(plutil -extract 'com\.apple\.security\.cs\.disable-library-validation' raw -o - - <<<"$entitlements")" ||
  fail "the entitlement to load plugins is missing"
[[ "$plugins" == true ]] || fail "the entitlement to load plugins is off"
echo "Verified $bundle"
