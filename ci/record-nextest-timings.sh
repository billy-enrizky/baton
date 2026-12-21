#!/usr/bin/env bash
# Runs the library tests under nextest and writes a name<TAB>seconds map for
# the shard planner. Main-only; pull requests read the cached map instead.
#
# The run is single-threaded on purpose. A timing taken while dozens of tests
# share the machine measures contention as much as work: the same suite summed
# to 2204 seconds of "test time" in one recording and 164 seconds of real wall
# time when split across eight shards. One test at a time makes each duration
# additive, which is what the longest-first planner needs to balance shards.
set -euo pipefail

output=${1:?usage: record-nextest-timings.sh <output.tsv>}
here=$(cd -- "$(dirname -- "$0")" && pwd)
budget="$here/budget.sh"
log=$(mktemp)

serial_start=$(date +%s)
status=0
if "$budget" 900 cargo nextest run --locked --workspace --lib --no-fail-fast --test-threads 1 >"$log" 2>&1; then
  :
else
  status=$?
fi
serial_seconds=$(( $(date +%s) - serial_start ))
cat "$log"
if [ "$status" -ne 0 ]; then
  exit "$status"
fi
"$budget" 60 python3 "$here/nextest-timings.py" "$log" "$output"

# A concurrent recording measures contention, not work: the same suite summed
# to 2204 seconds of test time against 127 seconds of wall time. A serial map
# sums to about the wall time, so a row total far above the wall means the
# single-threaded flag was lost and the map must not be committed.
map_seconds=$(awk -F'\t' '{ sum += $2 } END { printf "%.1f", sum }' "$output")
if ! awk -v map="$map_seconds" -v wall="$serial_seconds" 'BEGIN { exit !(map <= wall * 1.25) }'; then
  echo "timing map sums to ${map_seconds}s against ${serial_seconds}s of wall time; the run was concurrent" >&2
  exit 1
fi
echo "serial timing map sums to ${map_seconds}s against ${serial_seconds}s of wall time"
listing=$(mktemp)
list_status=0
if "$budget" 60 cargo test --locked --workspace --lib -- --list >"$listing" 2>/dev/null; then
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
