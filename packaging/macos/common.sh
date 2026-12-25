# Shared settings and helpers. Sourced by the other scripts, not run.

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$repo/target}"
[[ "$target_dir" == /* ]] || target_dir="$PWD/$target_dir"
out="$target_dir/macos"

readonly here repo target_dir out
readonly rust_target="aarch64-apple-darwin"
readonly app="$out/Quietbus.app"
# Opens plugin files in a process of its own.
readonly scanner="quietbus-plugin-scan"
# Licence texts that must travel with every copy of the app.
readonly notices=(LICENSE THIRD_PARTY.md OFL.txt RUST-CRATES.txt RUST-STANDARD-LIBRARY.html)

# The crate and program inside the app. The mixer window takes over from the
# command-line program as soon as it has a program of its own.
binary="${QUIETBUS_BINARY:-}"
if [[ -z "$binary" ]]; then
  if [[ -f "$repo/crates/quietbus-ui/src/main.rs" ]]; then
    binary="quietbus-ui"
  else
    binary="quietbus"
  fi
fi
readonly binary

fail() {
  echo "error: $*" >&2
  exit 1
}

# Succeeds if any QUIETBUS_NOTARY_ variable has a value, even a misspelled one,
# so that a mistake stops the build instead of skipping notarisation.
notary_requested() {
  local name
  for name in "${!QUIETBUS_NOTARY_@}"; do
    [[ -z "${!name}" ]] || return 0
  done
  return 1
}

# Stops unless the notary settings are complete. notarise.sh lists them.
require_notary_settings() {
  local name
  [[ -z "${QUIETBUS_NOTARY_PROFILE:-}" ]] || return 0
  for name in QUIETBUS_NOTARY_KEY QUIETBUS_NOTARY_KEY_ID QUIETBUS_NOTARY_ISSUER; do
    [[ -n "${!name:-}" ]] ||
      fail "$name is not set. Notarising needs it, or QUIETBUS_NOTARY_PROFILE instead"
  done
  [[ -f "$QUIETBUS_NOTARY_KEY" ]] || fail "no notary key at $QUIETBUS_NOTARY_KEY"
}

# Prints one top-level value of a plist.
plist_value() {
  plutil -extract "$2" raw -o - "$1"
}

# Makes a fresh working folder. Old ones stay until `cargo clean`.
new_work_dir() {
  mkdir -p "$out/work"
  mktemp -d "$out/work/$1-XXXXXX"
}

# Moves a finished file into place and keeps whatever was there before.
publish() {
  local from="$1" to="$2"
  if [[ -e "$to" ]]; then
    mv "$to" "$(new_work_dir previous)/"
  fi
  mv "$from" "$to"
}
