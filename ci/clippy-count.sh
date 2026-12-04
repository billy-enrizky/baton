#!/usr/bin/env bash
# Counts distinct clippy diagnostics from a cargo clippy log on stdin.
# A cold build can emit the same warning once for the library and once for the
# test harness; the debt ratchet must count the warning once, not per unit.
set -euo pipefail

awk '
  /^error:/ && $0 !~ /could not compile|aborting due to/ {
    message = $0
    if ((getline location) > 0 && location ~ /-->/ ) {
      print message " | " location
    } else {
      print message " | "
    }
  }
' | sort -u | wc -l | tr -d ' '
