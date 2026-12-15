#!/bin/sh
# Drives every auth and sign-in surface for every harness against one binary.
# Each case uses an isolated home and fake harness commands, so no real
# credential is read and no token is spent.
set -u
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
BINARY=${BINARY:-$HOME/.local/bin/baton}
PROBE="$ROOT/.agents/skills/verify-baton/scripts/auth_login_probe.py"
PROVIDERS="codex claude cursor grok opencode antigravity"
failures=0
cases=0

run() {
    surface=$1
    provider=$2
    cases=$((cases + 1))
    log="${TMPDIR:-/tmp}/baton-auth-$surface-$provider.log"
    if uv run python "$PROBE" --binary "$BINARY" --surface "$surface" --provider "$provider" >"$log" 2>&1; then
        printf 'ok   %s %s\n' "$surface" "$provider"
    else
        printf 'FAIL %s %s (%s)\n' "$surface" "$provider" "$log"
        failures=$((failures + 1))
    fi
}

for surface in auth login picker-auth picker-login; do
    for provider in $PROVIDERS; do
        run "$surface" "$provider"
    done
done
for provider in codex claude; do
    run picker-api "$provider"
done

if [ "$failures" -ne 0 ]; then
    printf '%s of %s auth cases failed\n' "$failures" "$cases" >&2
    exit 1
fi
printf 'all %s auth cases passed\n' "$cases"
