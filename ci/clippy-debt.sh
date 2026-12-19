#!/usr/bin/env bash
set -euo pipefail

root=${1:-.}
script_dir=$(cd -- "$(dirname -- "$0")" && pwd)
baseline_file=${2:-$script_dir/clippy-baseline.txt}
baseline=$(tr -d '[:space:]' < "$baseline_file")

set +e
# A cold all-targets clippy build on a four-vCPU runner is killed before it
# finishes when several rustc processes peak together. One job still compiles
# every target and keeps the full lint set inside the 300 second budget.
#
# The run deliberately omits `-D warnings`. With `-D`, cargo stops at the first
# unit that has a lint, so the counted set depends on which units were
# scheduled and which were cached: one tree measured 19, 22, and 52
# diagnostics that way. Without it, every target builds, and the count covers
# the same set on every run.
output=$(cd "$root" && CARGO_TERM_COLOR=never cargo clippy --locked --all-targets -j 1 2>&1)
code=$?
set -e

if [[ $code -ne 0 ]]; then
  echo "clippy did not complete normally (exit $code)" >&2
  printf '%s\n' "$output" | tail -80 >&2
  exit 1
fi

count=$(printf '%s\n' "$output" | "$script_dir/clippy-count.sh")

if (( count > baseline )); then
  echo "clippy debt grew: $count > $baseline" >&2
  printf '%s\n' "$output" | "$script_dir/clippy-count.sh" --list >&2
  exit 1
fi

echo "clippy debt: $count <= $baseline"
