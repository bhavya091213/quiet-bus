#!/bin/bash
# Sends a Developer ID signed app to Apple and staples the ticket to it:
#   notarise.sh [path/to/Quietbus.app]
#
# Credentials come from the environment. Give one of:
#   QUIETBUS_NOTARY_PROFILE  a profile saved by `xcrun notarytool store-credentials`
#   QUIETBUS_NOTARY_KEY, QUIETBUS_NOTARY_KEY_ID and QUIETBUS_NOTARY_ISSUER
#                            path, ID and issuer of an App Store Connect API key
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

bundle="${1:-$app}"
[[ -d "$bundle" ]] || fail "no app at $bundle"

if [[ -n "${QUIETBUS_NOTARY_PROFILE:-}" ]]; then
  credentials=(--keychain-profile "$QUIETBUS_NOTARY_PROFILE")
else
  credentials=(
    --key "${QUIETBUS_NOTARY_KEY:?set this or QUIETBUS_NOTARY_PROFILE}"
    --key-id "${QUIETBUS_NOTARY_KEY_ID:?is not set}"
    --issuer "${QUIETBUS_NOTARY_ISSUER:?is not set}"
  )
fi

work="$(new_work_dir notarise)"
ditto -c -k --keepParent "$bundle" "$work/Quietbus.zip"
echo "Waiting for Apple to check the app"
xcrun notarytool submit "$work/Quietbus.zip" "${credentials[@]}" \
  --wait --output-format json >"$work/result.json" ||
  fail "the upload failed, see $work/result.json"
# A rejected app can still exit with success, so read the verdict.
status="$(plutil -extract status raw -o - "$work/result.json")"
if [[ "$status" != Accepted ]]; then
  id="$(plutil -extract id raw -o - "$work/result.json")"
  fail "Apple answered $status. Run: xcrun notarytool log $id"
fi
xcrun stapler staple "$bundle"
spctl --assess --type execute --verbose=2 "$bundle"
