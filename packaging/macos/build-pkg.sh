#!/bin/bash
# Packs the built app into an unsigned installer. Installs nothing.
#
#   build-pkg.sh [--driver path/to/QuietbusMic.driver]
#
# Run build-app.sh first, and drivers/macos/scripts/build.sh for the driver.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

usage="usage: build-pkg.sh [--driver path/to/QuietbusMic.driver]"
driver=""
case $# in
  0) ;;
  2) [[ "$1" == --driver && -n "$2" ]] || fail "$usage"; driver="${2%/}" ;;
  *) fail "$usage" ;;
esac

"$here/verify-app.sh" "$app"
if [[ -n "$driver" ]]; then
  [[ -d "$driver" ]] || fail "no driver at $driver"
  plutil -lint "$driver/Contents/Info.plist"
  [[ "$(plist_value "$driver/Contents/Info.plist" CFBundleIdentifier)" == org.quietbus.driver.mic ]] ||
    fail "$driver is not the Quietbus Mic driver"
  codesign --verify --strict "$driver"
fi

work="$(new_work_dir pkg)"
mkdir "$work/parts" "$work/resources"

# Packs one bundle: component <bundle> <folder on the Mac> <name> [pkgbuild options]
# --component, unlike --root, leaves the permissions of that folder alone.
component() {
  local bundle="$1" location="$2" name="$3"
  shift 3
  local plist="$bundle/Contents/Info.plist" part="$work/parts/$name.pkg"
  pkgbuild --component "$bundle" --install-location "$location" \
    --identifier "$(plist_value "$plist" CFBundleIdentifier).pkg" \
    --version "$(plist_value "$plist" CFBundleShortVersionString)" \
    "$@" "$part"

  # A relocatable package updates any other copy Installer finds, such as this
  # build, and leaves the real folder empty. Some versions of pkgbuild make one.
  pkgutil --expand "$part" "$work/$name-expanded"
  perl -0pi -e 's{<relocate>.*?</relocate>}{<relocate/>}s' "$work/$name-expanded/PackageInfo"
  pkgutil --flatten "$work/$name-expanded" "$part"
  pkgutil --expand "$part" "$work/$name-checked"
  if xmllint --xpath '//relocate/bundle' "$work/$name-checked/PackageInfo" >/dev/null 2>&1; then
    fail "$name.pkg is relocatable"
  fi
}

component "$app" /Applications app
cp "$here/pkg/distribution.xml" "$work/distribution.xml"
cp "$here/pkg/welcome.txt" "$repo/LICENSE" "$work/resources/"
if [[ -n "$driver" ]]; then
  component "$driver" /Library/Audio/Plug-Ins/HAL driver --scripts "$here/pkg/driver-scripts"
  cp "$here/pkg/distribution-driver.xml" "$work/distribution.xml"
  cp "$here/pkg/welcome-driver.txt" "$work/resources/welcome.txt"
fi

version="$(plist_value "$app/Contents/Info.plist" CFBundleShortVersionString)"
name="Quietbus-$version.pkg"
productbuild --distribution "$work/distribution.xml" --package-path "$work/parts" \
  --resources "$work/resources" --version "$version" "$work/$name"
publish "$work/$name" "$out/$name"
echo "Built $out/$name (unsigned)"
