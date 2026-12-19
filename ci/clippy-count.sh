#!/usr/bin/env bash
# Counts distinct compiler diagnostics from a cargo clippy log on stdin.
# The log comes from a run without `-D warnings`, so cargo builds every target
# and a lint in one unit cannot stop the units that depend on it. A cold build
# can emit the same diagnostic once for the library and once for the test
# harness; the debt ratchet counts it once per message and location.
set -euo pipefail

diagnostics=$(
  awk '
    /^(error|warning): / &&
      $0 !~ /could not compile|aborting due to|generated [0-9]+ warning|build failed, waiting/ {
      message = $0
      if ((getline location) > 0 && location ~ /-->/) {
        if (location ~ /\.rs:/) {
          print message " | " location
        }
      } else {
        print message " | "
      }
    }
  ' | sort -u
)

case "${1:-count}" in
  --list)
    [ -z "$diagnostics" ] || printf '%s\n' "$diagnostics"
    ;;
  count)
    if [ -z "$diagnostics" ]; then
      echo 0
    else
      printf '%s\n' "$diagnostics" | wc -l | tr -d ' '
    fi
    ;;
  *)
    echo "usage: ci/clippy-count.sh [--list]" >&2
    exit 2
    ;;
esac
