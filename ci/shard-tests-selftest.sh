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

def run(shard, of, mode="skip", timings=True):
    args = [sys.executable, script, "--tests", f"{tmp}/tests.txt", "--shard", str(shard), "--of", str(of), "--mode", mode]
    if timings:
        args += ["--timings", f"{tmp}/timings.tsv"]
    return subprocess.run(args, capture_output=True, text=True, check=True).stdout

def owners(of, timings=True):
    result = {}
    for shard in range(1, of + 1):
        skips = set(run(shard, of, timings=timings).splitlines())
        for name in tests:
            if name not in skips:
                assert name not in result, (name, "assigned twice")
                result[name] = shard
    assert sorted(result) == sorted(tests), "coverage"
    return result

for of in (1, 2, 3, 5):
    covered = []
    for shard in range(1, of + 1):
        counts = run(shard, of, "counts")
        count = int(counts.split()[0].split("=")[1])
        skips = set(run(shard, of).splitlines())
        allow = [name for name in tests if name not in skips]
        assert count == len(allow), (of, shard, count, len(allow))
        covered.extend(allow)
    assert sorted(covered) == sorted(tests), (of, "coverage")
    assert len(covered) == len(set(covered)), (of, "duplicates")

# A skip pattern is a substring: sync and sync_probe must share one shard, and
# no shard may skip sync_probe while allowing sync.
ownership = owners(2)
assert ownership["alpha::tests::sync"] == ownership["alpha::tests::sync_probe"], "substring pair split"
for shard in (1, 2):
    skips = set(run(shard, 2).splitlines())
    assert not ("alpha::tests::sync_probe" in skips and "alpha::tests::sync" not in skips), "skip would hide a test"

# A map that would underfill a floored shard falls back to the hash split.
floored = subprocess.run(
    [sys.executable, script, "--tests", f"{tmp}/tests.txt", "--timings", f"{tmp}/timings.tsv", "--shard", "1", "--of", "2", "--mode", "counts", "--floors", "3,3"],
    capture_output=True, text=True, check=True,
)
assert "using the hash split" in floored.stderr, floored.stderr
assert int(floored.stdout.split()[0].split("=")[1]) >= 3, floored.stdout

# The hash bootstrap (no timing map) must also cover every test exactly once.
owners(2, timings=False)
owners(3, timings=False)

# Determinism.
assert run(1, 2) == run(1, 2), "planner is not deterministic"
assert run(1, 2, timings=False) == run(1, 2, timings=False), "hash planner is not deterministic"

# Malformed durations must be refused.
for bad in ("nan", "-1"):
    with open(f"{tmp}/bad.tsv", "w") as handle:
        handle.write(f"alpha::tests::a\t{bad}\n")
    result = subprocess.run(
        [sys.executable, script, "--tests", f"{tmp}/tests.txt", "--timings", f"{tmp}/bad.tsv", "--shard", "1", "--of", "2"],
        capture_output=True, text=True,
    )
    assert result.returncode != 0, f"accepted timing {bad}"

print("shard-tests selftest passed")
PY
