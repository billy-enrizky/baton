#!/usr/bin/env bash
# Runs every local TLA+ gate under local_docs/verification.
#
# The gates are local artifacts, so this script skips cleanly when the
# directory is absent. Each gate gets its own bounded run and log; the summary
# at the end names every failure and exits non-zero when any gate failed.
set -uo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
VERIFICATION=${BATON_VERIFICATION_DIR:-$ROOT/local_docs/verification}
BUDGET=${BATON_STATE_MACHINE_BUDGET:-180}
ONLY=""
if [[ $# -gt 0 ]]; then
  case "$1" in
    --only) ONLY=${2:-}; shift 2 ;;
    *) echo "usage: $0 [--only <substring>]" >&2; exit 2 ;;
  esac
fi

if [[ ! -d "$VERIFICATION" ]]; then
  echo "no local verification directory at $VERIFICATION" >&2
  exit 2
fi
if ! command -v java >/dev/null 2>&1; then
  echo "java is required for the TLA+ gates; add a JDK to PATH" >&2
  exit 2
fi

LOGS="$VERIFICATION/.state-machine-runs"
mkdir -p "$LOGS"
failures=()
count=0
started=$(date +%s)
for gate in "$VERIFICATION"/*/run.sh; do
  [[ -f "$gate" ]] || continue
  name=$(basename "$(dirname "$gate")")
  if [[ -n "$ONLY" && "$name" != *"$ONLY"* ]]; then
    continue
  fi
  count=$((count + 1))
  log="$LOGS/$name.log"
  if "$ROOT/ci/budget.sh" "$BUDGET" bash "$gate" >"$log" 2>&1; then
    printf 'pass %s\n' "$name"
  else
    printf 'FAIL %s\n' "$name"
    failures+=("$name")
    tail -n 12 "$log" | sed 's/^/    /'
  fi
done
elapsed=$(( $(date +%s) - started ))
if [[ ${#failures[@]} -eq 0 ]]; then
  printf '\n%d state machine(s) passed in %ds\n' "$count" "$elapsed"
  exit 0
fi
printf '\n%d of %d state machine(s) failed in %ds: %s\n' "${#failures[@]}" "$count" "$elapsed" "${failures[*]}" >&2
printf 'logs: %s\n' "$LOGS" >&2
exit 1
