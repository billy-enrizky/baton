#!/usr/bin/env bash
# Source from a job step to run workspace crates through the parallel rustc
# frontend. Dependencies stay unwrapped, so the restored Cargo cache keeps its
# fingerprints.
set -euo pipefail
: "${RUNNER_TEMP:?RUNNER_TEMP must name a writable directory}"
wrapper="$RUNNER_TEMP/rustc-parallel"
cat > "$wrapper" <<'WRAPPER'
#!/bin/sh
exec env RUSTC_BOOTSTRAP=1 "$@" -Zthreads="$(nproc)"
WRAPPER
chmod +x "$wrapper"
export RUSTC_WORKSPACE_WRAPPER="$wrapper"
