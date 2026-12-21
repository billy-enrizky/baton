#!/usr/bin/env bash
# Keeps the debt ratchets honest while allowing an audited counting-method change.
#
# A baseline may only tighten, except when the counting scripts themselves change.
# A method change can reveal debt that the old method never counted, so its first
# measured value is not comparable with the old one. That one case must update the
# acceptance record in the same change, which names the old and new counts and the
# reason. Every other growth is refused.
set -euo pipefail

head=${1:-.}
base=${2:-base}

fail() {
  echo "::error::$*" >&2
  exit 1
}

number() {
  tr -dc '0-9' < "$1"
}

require_file() {
  [ -f "$1" ] || fail "missing baseline file $1"
}

ratchet_down() {
  local file=$1
  require_file "$head/ci/$file"
  require_file "$base/ci/$file"
  local head_value base_value
  head_value=$(number "$head/ci/$file")
  base_value=$(number "$base/ci/$file")
  [ "$head_value" -le "$base_value" ] || fail "$file grew from $base_value to $head_value"
}

ratchet_up() {
  local file=$1
  if [ -f "$base/ci/$file" ]; then
    require_file "$head/ci/$file"
    local head_value base_value
    head_value=$(number "$head/ci/$file")
    base_value=$(number "$base/ci/$file")
    [ "$head_value" -ge "$base_value" ] || fail "$file fell from $base_value to $head_value"
  fi
}

method_changed=false
for script in clippy-count.sh clippy-debt.sh fmt-debt.sh; do
  if ! cmp -s "$base/ci/$script" "$head/ci/$script"; then
    method_changed=true
  fi
done

ratchet_down fmt-baseline.txt

require_file "$head/ci/clippy-baseline.txt"
require_file "$base/ci/clippy-baseline.txt"
head_clippy=$(number "$head/ci/clippy-baseline.txt")
base_clippy=$(number "$base/ci/clippy-baseline.txt")
if [ "$method_changed" = true ]; then
  base_record=$(mktemp)
  trap 'rm -f "$base_record"' EXIT
  if [ -f "$base/docs/ci-acceptance.md" ]; then
    cp "$base/docs/ci-acceptance.md" "$base_record"
  else
    git -C "$base" show HEAD:docs/ci-acceptance.md > "$base_record" 2>/dev/null \
      || fail "cannot read the base acceptance record for a counting-method change"
  fi
  [ -f "$head/docs/ci-acceptance.md" ] \
    || fail "counting method changed without docs/ci-acceptance.md"
  cmp -s "$base_record" "$head/docs/ci-acceptance.md" \
    && fail "counting method changed without updating docs/ci-acceptance.md"
  echo "counting method changed: clippy baseline $base_clippy -> $head_clippy is audited by the acceptance record"
else
  [ "$head_clippy" -le "$base_clippy" ] || fail "clippy baseline grew from $base_clippy to $head_clippy"
fi

ratchet_up test-inventory-floor.txt
for floor_file in test-inventory-floor-lib.txt test-inventory-floor-lib-1.txt test-inventory-floor-lib-2.txt test-inventory-floor-lib-3.txt test-inventory-floor-lib-4.txt test-inventory-floor-lib-tui.txt test-inventory-floor-integration.txt; do
  ratchet_up "$floor_file"
done

echo "baselines may only tighten: ok"
