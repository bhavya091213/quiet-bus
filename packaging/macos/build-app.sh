#!/bin/bash
# Builds and signs target/macos/Quietbus.app for Apple silicon. Installs nothing.
#
# Settings, all optional and read from the environment:
#   QUIETBUS_BINARY         crate and program to put in the app
#   QUIETBUS_SIGN_IDENTITY  "Developer ID Application: ..."; ad-hoc when unset
#   QUIETBUS_NOTARY_*       see notarise.sh; needs QUIETBUS_SIGN_IDENTITY
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

identity="${QUIETBUS_SIGN_IDENTITY:--}"
notarise=no
if notary_requested; then
  notarise=yes
  require_notary_settings
  [[ "$identity" != "-" ]] || fail "notarising needs QUIETBUS_SIGN_IDENTITY"
fi

# Prints the crate's version, such as 0.1.0.
crate_version() {
  local id
  id="$(cargo pkgid --manifest-path "$repo/Cargo.toml" -p "$binary")"
  id="${id##*#}"
  echo "${id##*@}"
}

build_binary() {
  export MACOSX_DEPLOYMENT_TARGET
  MACOSX_DEPLOYMENT_TARGET="$(plist_value "$here/Info.plist" LSMinimumSystemVersion)"
  # Keeps the builder's home folder, and so their name, out of the program.
  export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home"
  cargo build --manifest-path "$repo/Cargo.toml" --target-dir "$target_dir" \
    --locked --release --target "$rust_target" -p "$binary" --bin "$binary"
  cargo build --manifest-path "$repo/Cargo.toml" --target-dir "$target_dir" \
    --locked --release --target "$rust_target" -p quietbus-plugins --bin "$scanner"
}

# Puts the licences of everything inside the app into $1.
add_notices() {
  local rust_notice
  rust_notice="$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html"
  [[ -f "$rust_notice" ]] ||
    fail "no $rust_notice. Install Rust with rustup, which includes it"
  cp "$repo/LICENSE" "$repo/THIRD_PARTY.md" "$repo/crates/quietbus-ui/ui/fonts/OFL.txt" "$1/"
  cp "$rust_notice" "$1/RUST-STANDARD-LIBRARY.html"
  "$here/crate-licences.py" "$1/RUST-CRATES.txt" "$binary" quietbus-plugins
}

assemble() {
  local bundle="$1" version="$2"
  local contents="$bundle/Contents"
  # Apple allows only numbers here, so 0.2.0-beta.1 becomes 0.2.0.
  local number="${version%%[-+]*}"

  mkdir -p "$contents/MacOS" "$contents/Helpers" "$contents/Resources"
  cp "$target_dir/$rust_target/release/$binary" "$contents/MacOS/$binary"
  cp "$target_dir/$rust_target/release/$scanner" "$contents/Helpers/$scanner"
  cp "$here/icon/Quietbus.icns" "$contents/Resources/"
  add_notices "$contents/Resources"
  # Lets people who used the installer remove the driver again.
  mkdir "$contents/Resources/uninstall-mic"
  cp "$repo/drivers/macos/scripts/uninstall.sh" "$repo/drivers/macos/scripts/common.sh" \
    "$contents/Resources/uninstall-mic/"
  cp "$here/Info.plist" "$contents/Info.plist"
  plutil -replace CFBundleExecutable -string "$binary" "$contents/Info.plist"
  plutil -replace CFBundleShortVersionString -string "$number" "$contents/Info.plist"
  plutil -replace CFBundleVersion -string "$number" "$contents/Info.plist"
}

# Signs $1 with the entitlements in $2.
sign() {
  local options=(--force --options runtime --entitlements "$2")
  if [[ "$identity" != "-" ]]; then
    options+=(--timestamp)
  fi
  codesign "${options[@]}" --sign "$identity" "$1"
}

version="$(crate_version)"
echo "Building Quietbus.app $version from $binary"
build_binary
staged="$(new_work_dir app)/Quietbus.app"
assemble "$staged" "$version"
# Inside out: the app's signature covers the scanner's.
sign "$staged/Contents/Helpers/$scanner" "$here/PluginScan.entitlements"
sign "$staged" "$here/Quietbus.entitlements"
"$here/verify-app.sh" "$staged"
if [[ "$notarise" == yes ]]; then
  "$here/notarise.sh" "$staged"
fi
publish "$staged" "$app"
echo "Built $app"
