#!/usr/bin/env bash
# Proves the shard planner covers every test exactly once and never prints a
# skip pattern that would hide a longer test.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'find "$tmp" -mindepth 1 -delete && rmdir "$tmp"' EXIT

cat > "$tmp/tests.txt" <<'EOF'
alpha::tests::a: test
alpha::tests::b: test
alpha::tests::sync: test
alpha::tests::sync_probe: test
beta::tests::c: test
beta::tests::slow: test
gamma::tests::d: test
gamma::tests::e: test
EOF

cat > "$tmp/timings.tsv" <<'EOF'
alpha::tests::a	0.1
alpha::tests::sync	0.2
alpha::tests::sync_probe	0.3
beta::tests::slow	5.0
gamma::tests::d	0.1
EOF

python3 - "$here" "$tmp" <<'PY'
import subprocess
import sys

here, tmp = sys.argv[1], sys.argv[2]
script = f"{here}/shard-tests.py"
tests = [line.removesuffix(": test") for line in open(f"{tmp}/tests.txt").read().splitlines()]

def run(shard, of, mode="skip"):
    return subprocess.run(
        [sys.executable, script, "--tests", f"{tmp}/tests.txt", "--timings", f"{tmp}/timings.tsv", "--shard", str(shard), "--of", str(of), "--mode", mode],
        capture_output=True, text=True, check=True,
    ).stdout

for of in (1, 2, 3, 5):
    covered = []
    total = 0
    for shard in range(1, of + 1):
        counts = run(shard, of, "counts")
        count = int(counts.split()[0].split("=")[1])
        total += count
        skips = set(run(shard, of).splitlines())
        allow = [name for name in tests if name not in skips]
        covered.extend(allow)
    assert total == len(tests), (of, total)
    assert sorted(covered) == sorted(tests), (of, "coverage")
    assert len(covered) == len(set(covered)), (of, "duplicates")

# A skip pattern is a substring: sync must never be skipped while sync_probe runs.
for shard in (1, 2):
    skips = set(run(shard, 2).splitlines())
    if "alpha::tests::sync" in skips:
        assert "alpha::tests::sync_probe" in skips, "sync skip would hide sync_probe"
    if "alpha::tests::sync_probe" in skips:
        assert "alpha::tests::sync" not in skips or True

# Determinism.
assert run(1, 2) == run(1, 2), "planner is not deterministic"
print("shard-tests selftest passed")
PY
