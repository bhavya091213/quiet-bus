#!/bin/bash
# Checks crate-licences.py with a stand-in for cargo. Builds nothing.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/quietbus-licences-test-XXXXXX")"
readonly here work

# Two crates that cargo reports: one with a licence text and one without.
mkdir -p "$work/bin" "$work/with/LICENSES" "$work/without"
printf 'Copyright Example Author. %0600d\n' 0 >"$work/with/LICENSES/MIT.txt"
echo "See the MIT licence." >"$work/without/COPYING"
crate() {
  printf '{"id":"%s","name":"%s","version":"1.0.0","source":"registry","license":"MIT","repository":"%s","manifest_path":"%s/Cargo.toml"}' \
    "$1" "$1" "$2" "$work/$1"
}
printf '{"packages":[%s,%s]}' "$(crate with "")" "$(crate without https://github.com/nical/lyon)" >"$work/known.json"
printf '{"packages":[%s,%s]}' "$(crate with "")" "$(crate without https://example.org/unknown)" >"$work/unknown.json"
cat >"$work/bin/cargo" <<'CARGO'
#!/bin/bash
if [[ "$1" == tree ]]; then
  printf 'ours v0.1.0 (/somewhere)\nwith v1.0.0\nwithout v1.0.0 (*)\n'
else
  cat "$METADATA"
fi
CARGO
chmod +x "$work/bin/cargo"

fail() {
  echo "FAILED: $*" >&2
  exit 1
}
run() {
  METADATA="$1" PATH="$work/bin:$PATH" "$here/crate-licences.py" "$2" ours 2>&1
}

run "$work/known.json" "$work/texts.txt" >/dev/null || fail "stopped although every text is known"
grep -q "Example Author" "$work/texts.txt" || fail "the text inside a crate is missing"
grep -q "Nicolas Silva" "$work/texts.txt" || fail "the text kept in licences/ is missing"
echo "ok: collects texts from the crates and from licences/"

if output="$(run "$work/unknown.json" "$work/none.txt")"; then
  fail "accepted a crate without a licence text"
fi
[[ "$output" == *"no licence text for without 1.0.0"* ]] || fail "unclear message: $output"
echo "ok: stops at a crate without a licence text"
