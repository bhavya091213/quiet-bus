#!/bin/bash
# Signs the built driver. The default identity "-" is ad-hoc: it needs no Apple
# account and is meant for the Mac that built it. To sign for other people:
#   scripts/sign.sh "Developer ID Application: ..."
set -euo pipefail
cd "$(dirname "$0")/.."

identity="${1:--}"
bundle="build/QuietbusMic.driver"
[[ -d "$bundle" ]] || { echo "Run scripts/build.sh first." >&2; exit 1; }

if [[ "$identity" == "-" ]]; then
  codesign --force --sign - "$bundle"
else
  codesign --force --options runtime --timestamp --sign "$identity" "$bundle"
fi
codesign --verify --strict "$bundle"
