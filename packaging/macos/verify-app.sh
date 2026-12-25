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

for notice in "${notices[@]}"; do
  [[ -s "$bundle/Contents/Resources/$notice" ]] || fail "$notice is missing"
done
for script in uninstall.sh common.sh; do
  [[ -s "$bundle/Contents/Resources/uninstall-mic/$script" ]] ||
    fail "uninstall-mic/$script is missing"
done

# Checks one program: check_program <path> <file with its only entitlements>
check_program() {
  local program="$1" name wanted actual signature
  name="$(basename "$program")"
  [[ -f "$program" && -x "$program" ]] || fail "$name is not a program"
  [[ "$(lipo -archs "$program")" == arm64 ]] || fail "$name is not arm64 only"
  wanted="$(plist_value "$plist" LSMinimumSystemVersion)"
  actual="$(vtool -show-build "$program" | awk '$1 == "minos" { print $2 }')"
  [[ "$actual" == "$wanted" ]] ||
    fail "$name is built for macOS $actual, Info.plist says $wanted"

  codesign --verify --strict --verbose=2 "$program"
  # Captured first: with pipefail, `grep -q` closing the pipe early would fail.
  signature="$(codesign --display --verbose=2 "$program" 2>&1)"
  grep -Eq 'flags=0x[0-9a-f]+\(.*runtime.*\)' <<<"$signature" ||
    fail "$name lacks the hardened runtime"
  wanted="$(plutil -convert xml1 -o - "$2")"
  actual="$(codesign --display --entitlements - --xml "$program" 2>/dev/null |
    plutil -convert xml1 -o - -)" || fail "$name has no entitlements"
  [[ "$actual" == "$wanted" ]] || fail "$name has other entitlements than $(basename "$2")"
}

codesign --verify --strict --verbose=2 "$bundle"
check_program "$bundle/Contents/MacOS/$(plist_value "$plist" CFBundleExecutable)" \
  "$here/Quietbus.entitlements"
check_program "$bundle/Contents/Helpers/$scanner" "$here/PluginScan.entitlements"
echo "Verified $bundle"
