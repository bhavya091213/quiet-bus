#!/bin/bash
# Checks that verify-app.sh rejects damaged copies of the app from build-app.sh.
# The copies are signed ad hoc and never run.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

[[ -d "$app" ]] || fail "run build-app.sh first"
work="$(new_work_dir verify-test)"
scanner_path="Contents/Helpers/$scanner"
readonly work scanner_path
failures=0

sign_copy() {
  codesign --force --options runtime --entitlements "$2" --sign - "$1" 2>/dev/null
}

# Damages a copy, signs it again and expects verify-app.sh to say why it fails:
#   expect <text the output must contain> <case name> <command> [argument ...]
# The command runs inside the copy.
expect() {
  local wanted="$1" name="$2" copy output
  shift 2
  copy="$(mktemp -d "$work/copy-XXXXXX")/Quietbus.app"
  ditto "$app" "$copy"
  app_entitlements="$here/Quietbus.entitlements"
  (cd "$copy" && "$@")
  [[ ! -f "$copy/../entitlements" ]] || app_entitlements="$copy/../entitlements"
  sign_copy "$copy" "$app_entitlements"
  if output="$("$here/verify-app.sh" "$copy" 2>&1)"; then
    echo "FAILED: $name: it was accepted"
    failures=$((failures + 1))
  elif [[ "$output" != *"$wanted"* ]]; then
    echo "FAILED: $name"
    echo "  wanted: $wanted"
    echo "  got:    $output"
    failures=$((failures + 1))
  else
    echo "ok: $name"
  fi
}

retire() { mv "$1" "$(mktemp -d "$work/retired-XXXXXX")/"; }
strengthen_app() {
  cp "$here/Quietbus.entitlements" ../entitlements
  plutil -insert 'com\.apple\.security\.cs\.allow-dyld-environment-variables' -bool true ../entitlements
}
swap_app_entitlements() { cp "$here/PluginScan.entitlements" ../entitlements; }
strengthen_scanner() { sign_copy "$scanner_path" "$here/Quietbus.entitlements"; }
unprotect_scanner() {
  codesign --force --entitlements "$here/PluginScan.entitlements" --sign - "$scanner_path" 2>/dev/null
}
age_scanner() {
  vtool -set-build-version macos 13.0 14.4 -replace -output ../scanner "$scanner_path" 2>/dev/null
  cp ../scanner "$scanner_path"
  sign_copy "$scanner_path" "$here/PluginScan.entitlements"
}
empty() { : >"$1"; }

"$here/verify-app.sh" "$app" >/dev/null 2>&1 || fail "the undamaged app was rejected"
echo "ok: the undamaged app"

expect "$binary has other entitlements" "app with one permission more" strengthen_app
expect "$binary has other entitlements" "app without the microphone" swap_app_entitlements
expect "$scanner is not a program" "no scanner" retire "$scanner_path"
expect "$scanner has other entitlements" "scanner with the microphone" strengthen_scanner
expect "$scanner lacks the hardened runtime" "unprotected scanner" unprotect_scanner
expect "$scanner is built for macOS 13.0" "scanner for another macOS" age_scanner
for notice in "${notices[@]}"; do
  expect "$notice is missing" "no $notice" retire "Contents/Resources/$notice"
done
expect "RUST-CRATES.txt is missing" "empty crate licences" empty Contents/Resources/RUST-CRATES.txt

# With no driver installed, the shipped uninstaller says so and stops. With one
# installed it would ask first, so it is not run.
uninstall="$app/Contents/Resources/uninstall-mic/uninstall.sh"
if [[ -e /Library/Audio/Plug-Ins/HAL/QuietbusMic.driver ]]; then
  echo "skipped: the uninstaller, because Quietbus Mic is installed"
elif [[ "$(bash "$uninstall" </dev/null 2>&1)" == "Quietbus Mic is not installed." ]]; then
  echo "ok: the uninstaller in the app"
else
  echo "FAILED: the uninstaller in the app does not start"
  failures=$((failures + 1))
fi

[[ "$failures" == 0 ]] || { echo "$failures failed" >&2; exit 1; }
