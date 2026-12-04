#!/usr/bin/env bash
# Runs the library tests under nextest and writes a name<TAB>seconds map for
# the shard planner. Main-only; pull requests read the cached map instead.
set -euo pipefail

output=${1:?usage: record-nextest-timings.sh <output.tsv>}
here=$(cd -- "$(dirname -- "$0")" && pwd)
budget="$here/budget.sh"
log=$(mktemp)

status=0
if "$budget" 240 cargo nextest run --locked --lib --no-fail-fast >"$log" 2>&1; then
  :
else
  status=$?
fi
cat "$log"
if [ "$status" -ne 0 ]; then
  exit "$status"
fi
"$budget" 60 python3 "$here/nextest-timings.py" "$log" "$output"
listing=$(mktemp)
list_status=0
if "$budget" 60 cargo test --locked --lib -- --list >"$listing" 2>/dev/null; then
  :
else
  list_status=$?
fi
cat "$listing"
if [ "$list_status" -ne 0 ]; then
  exit "$list_status"
fi
expected=$(grep -c ': test$' "$listing" || true)
recorded=$(wc -l < "$output")
if [ "$expected" -ne "$recorded" ]; then
  echo "timing map has $recorded of $expected tests" >&2
  exit 1
fi
