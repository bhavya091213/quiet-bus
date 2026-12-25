#!/bin/bash
# Checks that build-app.sh rejects incomplete notary settings before it builds.
# A stand-in for cargo stops every run, so nothing is built, signed or uploaded.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/quietbus-notary-test-XXXXXX")"
readonly here work

mkdir "$work/bin"
printf '#!/bin/bash\necho "cargo was called" >&2\nexit 1\n' >"$work/bin/cargo"
chmod +x "$work/bin/cargo"
touch "$work/key.p8"

failures=0

# Runs build-app.sh with only the given settings:
#   expect <text the output must contain> <case name> [NAME=value ...]
expect() {
  local wanted="$1" name="$2" output
  shift 2
  output="$(env -i PATH="$work/bin:$PATH" HOME="$HOME" CARGO_TARGET_DIR="$work/target" \
    "$@" "$here/build-app.sh" 2>&1)" || true
  if [[ "$output" != *"$wanted"* ]]; then
    echo "FAILED: $name"
    echo "  wanted: $wanted"
    echo "  got:    $output"
    failures=$((failures + 1))
  elif [[ "$wanted" != "$builds" && "$output" == *"$builds"* ]]; then
    echo "FAILED: $name: the build started before the settings were checked"
    failures=$((failures + 1))
  else
    echo "ok: $name"
  fi
}

readonly builds="cargo was called"
signed="QUIETBUS_SIGN_IDENTITY=Developer ID Application: Example"
key="QUIETBUS_NOTARY_KEY=$work/key.p8"
id="QUIETBUS_NOTARY_KEY_ID=abc"
issuer="QUIETBUS_NOTARY_ISSUER=def"

expect "$builds" "no settings"
expect "$builds" "empty settings, as CI passes for missing secrets" \
  QUIETBUS_NOTARY_PROFILE= QUIETBUS_NOTARY_KEY= QUIETBUS_NOTARY_KEY_ID= QUIETBUS_NOTARY_ISSUER=
expect "$builds" "a profile" "$signed" QUIETBUS_NOTARY_PROFILE=example
expect "$builds" "a complete key" "$signed" "$key" "$id" "$issuer"

expect "QUIETBUS_NOTARY_KEY is not set" "no key path" "$signed" "$id" "$issuer"
expect "QUIETBUS_NOTARY_KEY is not set" "empty key path" \
  "$signed" QUIETBUS_NOTARY_KEY= "$id" "$issuer"
expect "QUIETBUS_NOTARY_KEY is not set" "misspelled key path" \
  "$signed" "QUIETBUS_NOTARY_KEY_PATH=$work/key.p8"
expect "QUIETBUS_NOTARY_KEY_ID is not set" "no key ID" "$signed" "$key" "$issuer"
expect "QUIETBUS_NOTARY_ISSUER is not set" "no issuer" "$signed" "$key" "$id"
expect "no notary key at" "key file does not exist" \
  "$signed" "QUIETBUS_NOTARY_KEY=$work/missing.p8" "$id" "$issuer"
expect "notarising needs QUIETBUS_SIGN_IDENTITY" "no signing identity" "$key" "$id" "$issuer"

[[ "$failures" == 0 ]] || { echo "$failures failed" >&2; exit 1; }
