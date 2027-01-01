#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")" && pwd)
quick=false
if [[ "${1:-}" == "--quick" ]]; then
    quick=true
fi
repo_root=${BATON_REPO_ROOT:-}
if [ -z "$repo_root" ]; then
    if [ -f "$PWD/Cargo.toml" ]; then
        repo_root=$PWD
    else
        repo_root=$(cd -- "$root/.." && pwd)
    fi
fi

for fixture in "$root"/fixtures/paths/*.txt; do
  expected="${fixture%.txt}.expected"
  actual=$(bash "$root/classify-paths.sh" --files "$fixture" . .)
  if [[ "$actual" != "$(cat "$expected")" ]]; then
    echo "path fixture failed: $fixture" >&2
    diff -u "$expected" <(printf '%s\n' "$actual") >&2 || true
    exit 1
  fi
done

for fixture in "$root"/fixtures/selection/*.txt; do
  expected="${fixture%.txt}.expected"
  actual=$(bash "$root/select-tests.sh" --files "$fixture")
  if [[ "$actual" != "$(cat "$expected")" ]]; then
    echo "selection fixture failed: $fixture" >&2
    diff -u "$expected" <(printf '%s\n' "$actual") >&2 || true
    exit 1
  fi
done
bash "$root/select-tests.sh" --audit --root "$repo_root" >/dev/null

stale_root=$(mktemp -d)
git -C "$stale_root" init --quiet -b main
git -C "$stale_root" config user.email ci@example.invalid
git -C "$stale_root" config user.name ci
printf 'base\n' > "$stale_root/base.txt"
git -C "$stale_root" add base.txt
git -C "$stale_root" commit --quiet -m base
git -C "$stale_root" switch --quiet -c pr
printf 'pr\n' > "$stale_root/pr.txt"
git -C "$stale_root" add pr.txt
git -C "$stale_root" commit --quiet -m pr
git -C "$stale_root" switch --quiet main
printf 'base side\n' > "$stale_root/base-side.txt"
git -C "$stale_root" add base-side.txt
git -C "$stale_root" commit --quiet -m base-side
stable_base=$(git -C "$stale_root" rev-parse main)
git -C "$stale_root" merge --quiet --no-ff pr -m merge
merge_commit=$(git -C "$stale_root" rev-parse HEAD)
git -C "$stale_root" diff --name-only "$stable_base" pr > "$stale_root/head.diff"
git -C "$stale_root" diff --name-only "$stable_base" "$merge_commit" > "$stale_root/merge.diff"
grep -qx 'base-side.txt' "$stale_root/head.diff"
if grep -qx 'base-side.txt' "$stale_root/merge.diff"; then
  echo "stale-base fixture: merge diff included a base-side change" >&2
  exit 1
fi
grep -qx 'pr.txt' "$stale_root/merge.diff"

type_root=$(mktemp -d)
git -C "$type_root" init --quiet -b main
git -C "$type_root" config user.email ci@example.invalid
git -C "$type_root" config user.name ci
mkdir -p "$type_root/src"
printf 'pub fn f() {}\n' > "$type_root/src/lib.rs"
printf 'docs\n' > "$type_root/README.md"
git -C "$type_root" add -A
git -C "$type_root" commit --quiet -m base
rm "$type_root/src/lib.rs"
ln -s ../README.md "$type_root/src/lib.rs"
git -C "$type_root" add -A
git -C "$type_root" commit --quiet -m typechange
git -C "$type_root" diff --name-only --no-renames --diff-filter=ACDMRT HEAD~1 HEAD > "$type_root/type.diff"
grep -qx 'src/lib.rs' "$type_root/type.diff"
printf 'src/lib.rs\nREADME.md\n' > "$type_root/type-files.txt"
type_selection=$(bash "$root/classify-paths.sh" --files "$type_root/type-files.txt" . .)
if ! grep -q '^full_suite_reason=code$' <<< "$type_selection"; then
  echo "typechange fixture: a .rs typechange did not select code" >&2
  exit 1
fi

lib_floor=$(tr -dc '0-9' < "$root/test-inventory-floor-lib.txt")
shard_floor_sum=0
for shard in 1 2 3 4; do
  shard_floor_sum=$((shard_floor_sum + $(tr -dc '0-9' < "$root/test-inventory-floor-lib-$shard.txt")))
done
if [ "$shard_floor_sum" -ne "$lib_floor" ]; then
  echo "per-shard library floors sum to $shard_floor_sum, aggregate floor is $lib_floor" >&2
  exit 1
fi

valid="$root/fixtures/check-ci/valid.yml"
bash "$root/check-ci.sh" --bootstrap "$valid" >/dev/null
if [[ -f "$repo_root/.github/workflows/ci.yml" ]]; then
  bash "$root/check-ci.sh" --bootstrap "$repo_root/.github/workflows/ci.yml" >/dev/null
  if grep -q 'GITHUB_WORKSPACE/base/ci/\(fmt\|clippy\)-baseline.txt' "$repo_root/.github/workflows/ci.yml"; then
    echo "debt ratchet reads a writable baseline from the base checkout" >&2
    exit 1
  fi
fi

if [[ "$quick" == true ]]; then
    echo "ci quick selftest passed"
    exit 0
fi

for invalid in "$root"/fixtures/check-ci/invalid-*.yml; do
  expected_file="${invalid%.yml}.expected"
  expected_rule=$(tr -d '[:space:]' < "$expected_file")
  set +e
  output=$(bash "$root/check-ci.sh" --bootstrap "$invalid" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]]; then
    echo "invalid workflow passed: $invalid" >&2
    exit 1
  fi
  if ! grep -q "ERROR: $expected_rule " <<< "$output"; then
    echo "invalid workflow failed without $expected_rule: $invalid" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
done

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-plan-base.yml" "$root/fixtures/check-ci/selection-plan-head.yml" 2>&1); then
  echo "the selection plan additions were refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-pair-base.yml" "$root/fixtures/check-ci/selection-pair-head.yml" 2>&1); then
  echo "the immutable selection pair was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-pair-base.yml" "$root/fixtures/check-ci/selection-pair-untrusted-head.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI020 selection classifies a file list without the immutable event pair' <<< "$output"; then
  echo "a selection pair without the event head was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-plan-base.yml" "$root/fixtures/check-ci/selection-plan-unbudgeted.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI017 changes runs select-tests.sh outside ci/budget.sh' <<< "$output"; then
  echo "an unbudgeted selection plan was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-plan-test-base.yml" "$root/fixtures/check-ci/selection-plan-test-head.yml" 2>&1); then
  echo "the focused test job was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/selection-plan-test-base.yml" "$root/fixtures/check-ci/selection-plan-test-unfocused.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI014 test is missing required command cargo test --locked' <<< "$output"; then
  echo "a focused test job without cargo test was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/changed-test-command.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 ' <<< "$output"; then
  echo "changed test command did not fail with CI013 without --allow-change" >&2
  exit 1
fi
bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/changed-test-command.yml" --allow-change >/dev/null

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/added-forbidden-job.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 job added: rogue' <<< "$output"; then
  echo "a forbidden added job did not fail with CI013" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/added-allowed-job.yml" 2>&1); then
  echo "the allowed windows job was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-move-base.yml" "$root/fixtures/check-ci/windows-move-head.yml" 2>&1); then
  echo "moving the windows steps into the allowed job was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-fail-closed-head.yml" 2>&1); then
  echo "the fail-closed windows change was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-pr-selected-head.yml" 2>&1); then
  echo "the pull-request-selected windows job was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-pr-selected-no-gate.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 verify must gate the windows result' <<< "$output"; then
  echo "a pull-request-selected windows job without a verify gate was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-pr-selected-drops-push.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 windows job must be push-only or selected' <<< "$output"; then
  echo "a windows job that dropped the push guarantee was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-selected-head.yml" 2>&1); then
  echo "the pull-request-selected extension job was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-selected-no-gate.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 verify must gate the extension result' <<< "$output"; then
  echo "an extension job without a verify gate was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-wrong-selection.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension job must be selected by changes.outputs.docs_only' <<< "$output"; then
  echo "an extension job with the wrong selection condition was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-unbudgeted.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'extension runs bun run lint outside ci/budget.sh' <<< "$output"; then
  echo "an unbudgeted extension command was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-unquoted-selection.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension job must be selected by changes.outputs.docs_only' <<< "$output"; then
  echo "an extension job selected by an unquoted boolean was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-commented-gate.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 verify must gate the extension result' <<< "$output"; then
  echo "an extension gate that was only a comment was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

for commented in extension-dead-command extension-echo-command; do
  set +e
  output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/$commented.yml" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension command step has an unrecognized line' <<< "$output"; then
    echo "an extension gate that never executes ($commented) was accepted" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
done

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-root-command.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension command step must cd into extension before bun run lint' <<< "$output"; then
  echo "an extension gate that runs from the repository root was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-budgeted-echo.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension job runs a command that is not an extension gate' <<< "$output"; then
  echo "a budgeted command that only echoes an extension gate was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/extension-verify-injected-line.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013' <<< "$output"; then
  echo "a verify line mentioning extension outside the gate was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --bootstrap "$root/fixtures/check-ci/extension-bootstrap-unselected.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 extension job must be selected by changes.outputs.docs_only' <<< "$output"; then
  echo "bootstrap mode accepted an unselected extension job" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-fail-closed-base.yml" 2>&1); then
  echo "the unchanged windows skip shape was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-weakened.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013' <<< "$output"; then
  echo "the weakened windows cross-check was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-test-weakened.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 windows job lost the test-target cross-check' <<< "$output"; then
  echo "the weakened windows test-target cross-check was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/windows-fail-closed-base.yml" "$root/fixtures/check-ci/windows-test-unbudgeted.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013 windows job runs cargo check --locked --tests --lib --target x86_64-pc-windows-gnu outside ci/budget.sh' <<< "$output"; then
  echo "the unbudgeted windows test-target cross-check was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/trusted-fetch-base.yml" "$root/fixtures/check-ci/trusted-fetch-head.yml" 2>&1); then
  echo "a fetch of the trusted base commit was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/trusted-fetch-base.yml" "$valid" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI019 job check dropped the trusted base tools' <<< "$output"; then
  echo "dropping the trusted base tools was accepted" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/trusted-fetch-base.yml" "$root/fixtures/check-ci/trusted-fetch-head-ref.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI019 ' <<< "$output"; then
  echo "a fetch of a head-controlled ref was accepted" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/test-shard-matrix.yml" 2>&1); then
  echo "a recorded-time test matrix was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/dedupe-base.yml" "$root/fixtures/check-ci/dedupe-head.yml" 2>&1); then
  echo "removing an exact duplicate step was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/dedupe-base.yml" "$root/fixtures/check-ci/dedupe-empty.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 ' <<< "$output"; then
  echo "removing every copy of a proof step was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/cache-if-base.yml" "$root/fixtures/check-ci/cache-if-head.yml" 2>&1); then
  echo "a main-branch cache save that names its shard was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/cache-if-base.yml" "$root/fixtures/check-ci/cache-if-unpinned.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 ' <<< "$output"; then
  echo "a cache save without the main branch was accepted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --bootstrap "$root/fixtures/check-ci/check-without-cargo-check.yml" 2>&1); then
  echo "a check job proved by clippy-debt was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

if ! output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/check-debt-parallel.yml" "$root/fixtures/check-ci/check-debt-serial.yml" 2>&1); then
  echo "a serial debt layout was refused" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

for changed in check-debt-budget.yml check-debt-extra.yml; do
  set +e
  output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/check-debt-parallel.yml" "$root/fixtures/check-ci/$changed" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 ' <<< "$output"; then
    echo "a changed debt proof was accepted: $changed" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
done

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/changed-job-wiring.yml" --allow-change 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI013 job check wiring changed' <<< "$output"; then
  echo "--allow-change admitted a job-level wiring change" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/verify-drops-live-job.yml" --allow-change 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'ERROR: CI005 verify is missing needs: debt' <<< "$output"; then
  echo "verify stopped requiring a job that still exists" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/invalid-allow-change-missing-command.yml" --allow-change 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI014' <<< "$output"; then
  echo "--allow-change skipped a missing required command" >&2
  exit 1
fi

set +e
output=$(bash "$root/check-ci.sh" --base "$valid" "$root/fixtures/check-ci/invalid-unbudgeted-command.yml" --allow-change 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI017' <<< "$output"; then
  echo "--allow-change skipped a missing budget" >&2
  exit 1
fi

set +e
bash "$root/budget.sh" 1 sleep 2
code=$?
set -e
if [[ $code -ne 124 ]]; then
  echo "budget overrun returned $code instead of 124" >&2
  exit 1
fi

bash "$root/budget.sh" 5 true

release_manifest=$(mktemp)
printf '[package]\nname = "fixture"\nversion = "1.2.3"\n\n[dependencies]\nversion = "9.9.9"\n' > "$release_manifest"
bash "$root/release-guard.sh" v1.2.3 "$release_manifest" >/dev/null

check_release_guard() {
  local name=$1
  local tag=$2
  local manifest=$3
  local expected=$4
  set +e
  local output
  output=$(bash "$root/release-guard.sh" "$tag" "$manifest" 2>&1)
  local code=$?
  set -e
  if [[ $code -ne "$expected" ]]; then
    echo "release guard $name returned $code instead of $expected" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
}

check_release_guard mismatch v1.2.4 "$release_manifest" 1
check_release_guard no-prefix 1.2.3 "$release_manifest" 1
check_release_guard incomplete v1.2 "$release_manifest" 1
check_release_guard leading-zero v01.2.3 "$release_manifest" 1
check_release_guard missing-manifest v1.2.3 "$(mktemp -d)/missing.toml" 1

malformed_version=$(mktemp)
printf '[package]\nname = "fixture"\nversion = "1.2"\n' > "$malformed_version"
check_release_guard malformed-package-version v1.2.3 "$malformed_version" 1

leading_zero_manifest=$(mktemp)
printf '[package]\nname = "fixture"\nversion = "01.2.3"\n' > "$leading_zero_manifest"
check_release_guard leading-zero-package-version v1.2.3 "$leading_zero_manifest" 1

trailing_token=$(mktemp)
printf '[package]\nname = "fixture"\nversion = "1.2.3" extra\n' > "$trailing_token"
check_release_guard trailing-version-token v1.2.3 "$trailing_token" 1
set +e
output=$(bash "$root/release-guard.sh" 2>&1)
code=$?
set -e
if [[ $code -ne 2 ]]; then
  echo "release guard without arguments returned $code instead of 2" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

missing_version=$(mktemp)
printf '[package]\nname = "fixture"\n\n[metadata]\nversion = "1.2.3"\n' > "$missing_version"
check_release_guard missing-package-version v1.2.3 "$missing_version" 1

duplicate_version=$(mktemp)
printf '[package]\nname = "fixture"\nversion = "1.2.3"\nversion = "1.2.4"\n' > "$duplicate_version"
check_release_guard duplicate-package-version v1.2.3 "$duplicate_version" 1

integrity_root=$(mktemp -d)
for case in rustfmt wrapper lints allow; do
  mkdir -p "$integrity_root/$case/src"
  : > "$integrity_root/$case/src/lib.rs"
done
printf 'disable_all_formatting = true\n' > "$integrity_root/rustfmt/rustfmt.toml"
mkdir -p "$integrity_root/wrapper/.cargo"
printf '[build]\nrustc-wrapper = "./x.sh"\n' > "$integrity_root/wrapper/.cargo/config.toml"
printf '[lints.clippy]\nall = "allow"\n' > "$integrity_root/lints/Cargo.toml"
printf '#![allow(clippy::all)]\n' > "$integrity_root/allow/src/lib.rs"
for case in warnings cfgattr skip; do
  mkdir -p "$integrity_root/$case/src"
done
printf 'fn a() {}\n' > "$integrity_root/warnings/src/lib.rs"
printf '#![allow(warnings)]\n' > "$integrity_root/warnings/src/lib.rs"
printf '#[cfg_attr(test, allow(clippy::all))]\nfn a() {}\n' > "$integrity_root/cfgattr/src/lib.rs"
printf '#[rustfmt::skip]\nfn a() {}\n' > "$integrity_root/skip/src/lib.rs"
mkdir -p "$integrity_root/missingfixture/ci"
# Build the name at runtime so this line does not itself look like a fixture
# reference to GI007 when it scans the real ci/selftest.sh.
missing_name=never-committed.yml
printf 'bash "$root/fixtures/check-ci/%s"\n' "$missing_name" > "$integrity_root/missingfixture/ci/selftest.sh"
for pair in rustfmt:GI001 wrapper:GI002 lints:GI003 allow:GI004 warnings:GI005 cfgattr:GI005 skip:GI006 missingfixture:GI007; do
  case_name=${pair%%:*}
  rule=${pair##*:}
  set +e
  output=$(bash "$root/gate-integrity.sh" "$integrity_root/$case_name" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]] || ! grep -q "$rule " <<< "$output"; then
    echo "gate integrity did not reject $case_name with $rule" >&2
    exit 1
  fi
done
bash "$root/gate-integrity.sh" "$root/../.."

empty_root=$(mktemp -d)
mkdir -p "$empty_root/src"
printf 'fn main() {}\n' > "$empty_root/src/main.rs"
printf '[package]\nname = "empty"\nversion = "0.1.0"\nedition = "2021"\n' > "$empty_root/Cargo.toml"
set +e
output=$(bash "$root/test-inventory.sh" "$empty_root" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI001" <<< "$output"; then
  echo "test inventory accepted a crate with no tests" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

low_log=$(mktemp)
printf 'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n' > "$low_log"
set +e
output=$(bash "$root/test-inventory.sh" "$root/../.." "$root/test-inventory-floor.txt" "$low_log" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI002" <<< "$output"; then
  echo "test inventory accepted fewer executed tests than the floor" >&2
  exit 1
fi

small_floor=$(mktemp)
printf '2\n' > "$small_floor"
good_log=$(mktemp)
printf 'running 2 tests\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n' > "$good_log"
good_output=$(bash "$root/test-inventory.sh" "$root/../.." "$small_floor" "$good_log")
if [[ "$good_output" != "test_count=2" ]]; then
  echo "test inventory rejected a matching announced and executed count" >&2
  printf '%s\n' "$good_output" >&2
  exit 1
fi

short_log=$(mktemp)
printf 'running 3 tests\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n' > "$short_log"
set +e
output=$(bash "$root/test-inventory.sh" "$root/../.." "$small_floor" "$short_log" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI004" <<< "$output"; then
  echo "test inventory accepted a short executed count" >&2
  exit 1
fi

missing_totals_log=$(mktemp)
printf 'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n' > "$missing_totals_log"
set +e
output=$(bash "$root/test-inventory.sh" "$root/../.." "$small_floor" "$missing_totals_log" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI004" <<< "$output"; then
  echo "test inventory accepted a log without running test totals" >&2
  exit 1
fi

ignored_log=$(mktemp)
floor=$(tr -dc '0-9' < "$root/test-inventory-floor.txt")
printf 'test result: ok. %s passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s\n' "$floor" > "$ignored_log"
set +e
output=$(bash "$root/test-inventory.sh" "$root/../.." "$root/test-inventory-floor.txt" "$ignored_log" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI003" <<< "$output"; then
  echo "test inventory accepted ignored tests" >&2
  exit 1
fi

link_log=$(mktemp -d)/link.log
ln -s /dev/null "$link_log"
set +e
output=$(bash "$root/test-inventory.sh" "$root/../.." "$root/test-inventory-floor.txt" "$link_log" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q "TI005" <<< "$output"; then
  echo "test inventory accepted a symlinked log" >&2
  exit 1
fi

for case in rustc linker; do
  mkdir -p "$integrity_root/$case/src" "$integrity_root/$case/.cargo"
  printf 'fn main() {}\n' > "$integrity_root/$case/src/main.rs"
done
printf '[build]\nrustc = "/bin/false"\n' > "$integrity_root/rustc/.cargo/config.toml"
printf '[target.x86_64-unknown-linux-gnu]\nlinker = "/bin/false"\n' > "$integrity_root/linker/.cargo/config.toml"
for case in rustc linker; do
  set +e
  output=$(bash "$root/gate-integrity.sh" "$integrity_root/$case" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]] || ! grep -q "GI002 " <<< "$output"; then
    echo "gate integrity accepted a $case override" >&2
    exit 1
  fi
done

timings_log=$(mktemp)
printf '     Running unittests src/lib.rs (target/debug/deps/baton-1)\nrunning 2 tests\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 12.50s\n     Running tests/core.rs (target/debug/deps/core-2)\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.40s\n' > "$timings_log"
timings_out=$(mktemp)
bash "$root/test-timings.sh" "$timings_log" "$timings_out" >/dev/null
expected_timings=$(printf 'unittests src/lib.rs\t12.50\t2\ntests/core.rs\t0.40\t1')
colored_log=$(mktemp)
printf '\033[1m\033[92m     Running\033[0m tests/core.rs (target/debug/deps/core-2)\nrunning 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.40s\n' > "$colored_log"
colored_out=$(mktemp)
bash "$root/test-timings.sh" "$colored_log" "$colored_out" >/dev/null
if [[ "$(cat "$colored_out")" != "$(printf 'tests/core.rs\t0.40\t1')" ]]; then
  echo "test timings did not strip cargo color" >&2
  cat "$colored_out" >&2
  exit 1
fi
if [[ "$(cat "$timings_out")" != "$expected_timings" ]]; then
  echo "test timings did not parse the sample log" >&2
  cat "$timings_out" >&2
  exit 1
fi

clippy_a=$(printf 'error: same warning\n  --> src/lib.rs:1:2\nerror: same warning\n  --> src/lib.rs:1:2\nerror: other\n  --> src/x.rs:3:4\n' | "$root/clippy-count.sh")
if [[ "$clippy_a" != "2" ]]; then
  echo "clippy debt counter did not deduplicate repeated diagnostics: $clippy_a" >&2
  exit 1
fi

nextest_log=$(mktemp)
printf '\033[1m        PASS [   0.038s] (   1/3) baton alpha::tests::one\033[0m\n\033[33;1m        LEAK [   0.259s] (   2/3) baton beta::tests::leaky\033[0m\n        PASS [   1.250s] (   3/3) baton gamma::tests::three\n' > "$nextest_log"
nextest_out=$(mktemp)
python3 "$root/nextest-timings.py" "$nextest_log" "$nextest_out" >/dev/null
if [[ "$(cat "$nextest_out")" != "$(printf 'alpha::tests::one\t0.038\nbeta::tests::leaky\t0.259\ngamma::tests::three\t1.250')" ]]; then
  echo "nextest timings did not parse the sample log" >&2
  cat "$nextest_out" >&2
  exit 1
fi

reject_restated_sweep_counts() {
  # The slash sweep prints its own case count, so a number copied into a map of
  # current coverage goes stale when a case is added. Historical release proofs
  # keep their numbers because they describe what ran then.
  local file
  for file in "$@"; do
    grep -nE '[0-9]+[ -](case|cases|command|commands|sweep)' "$file" 2>/dev/null
  done
}

sweep_fixture=$(mktemp -d)
printf 'The 57-case slash sweep covers it.\n' >"$sweep_fixture/map.md"
if ! reject_restated_sweep_counts "$sweep_fixture/map.md" >/dev/null; then
  echo "the proof-map guard missed a restated sweep count" >&2
  exit 1
fi
current_maps=(
  "$repo_root/.agents/skills/verify-baton/SKILL.md"
  "$repo_root/.agents/skills/verify-baton/features/README.md"
)
if reject_restated_sweep_counts "${current_maps[@]}" >/dev/null; then
  echo "a current proof map restates a generated sweep count" >&2
  reject_restated_sweep_counts "${current_maps[@]}" >&2
  exit 1
fi

bash "$root/prose-guard.sh" "$repo_root"
prose_root=$(mktemp -d)
mkdir -p "$prose_root/docs"
printf 'A middle dot rule: x\xc2\xb7y\n' >"$prose_root/docs/bad.md"
if bash "$root/prose-guard.sh" "$prose_root" >/dev/null 2>&1; then
  echo "the prose guard missed a middle dot" >&2
  exit 1
fi
printf 'Plain prose.\n' >"$prose_root/docs/bad.md"
bash "$root/prose-guard.sh" "$prose_root" >/dev/null

bash "$root/shard-tests-selftest.sh"

python3 "$repo_root/scripts/rss_probe.py" --self-test
python3 "$repo_root/scripts/probe_majority.py" --self-test

bash "$root/installer-selftest.sh" "$repo_root"


guard_root=$(mktemp -d)
mkdir -p "$guard_root/head/ci" "$guard_root/base/ci" "$guard_root/head/docs" "$guard_root/base/docs"

guard_reset() {
  printf '1\n' > "$guard_root/head/ci/fmt-baseline.txt"
  printf '1\n' > "$guard_root/base/ci/fmt-baseline.txt"
  printf '19\n' > "$guard_root/head/ci/clippy-baseline.txt"
  printf '19\n' > "$guard_root/base/ci/clippy-baseline.txt"
  printf 'same\n' > "$guard_root/head/ci/clippy-count.sh"
  printf 'same\n' > "$guard_root/base/ci/clippy-count.sh"
  printf 'same\n' > "$guard_root/head/ci/clippy-debt.sh"
  printf 'same\n' > "$guard_root/base/ci/clippy-debt.sh"
  printf 'same\n' > "$guard_root/head/ci/fmt-debt.sh"
  printf 'same\n' > "$guard_root/base/ci/fmt-debt.sh"
  printf 'record\n' > "$guard_root/head/docs/ci-acceptance.md"
  printf 'record\n' > "$guard_root/base/docs/ci-acceptance.md"
  rm -f "$guard_root/head/ci/test-inventory-floor.txt" "$guard_root/base/ci/test-inventory-floor.txt"
  rm -f "$guard_root/head/ci/test-inventory-floor-lib-1.txt" "$guard_root/base/ci/test-inventory-floor-lib-1.txt"
}

guard_ok() {
  local output
  if ! output=$(bash "$root/baseline-guard.sh" "$guard_root/head" "$guard_root/base" 2>&1); then
    echo "baseline guard refused an allowed change" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
}

guard_refuses() {
  local needle=$1 output code
  set +e
  output=$(bash "$root/baseline-guard.sh" "$guard_root/head" "$guard_root/base" 2>&1)
  code=$?
  set -e
  if [[ $code -eq 0 ]] || ! grep -qF "$needle" <<< "$output"; then
    echo "baseline guard missed: $needle" >&2
    printf '%s\n' "$output" >&2
    exit 1
  fi
}

guard_reset
guard_ok
printf '2\n' > "$guard_root/head/ci/fmt-baseline.txt"
guard_refuses 'fmt-baseline.txt grew from 1 to 2'
guard_reset
printf '20\n' > "$guard_root/head/ci/clippy-baseline.txt"
guard_refuses 'clippy baseline grew from 19 to 20'
guard_reset
printf '52\n' > "$guard_root/head/ci/clippy-baseline.txt"
printf 'changed\n' > "$guard_root/head/ci/clippy-debt.sh"
printf 'record with the full count\n' > "$guard_root/head/docs/ci-acceptance.md"
guard_ok
guard_reset
printf '52\n' > "$guard_root/head/ci/clippy-baseline.txt"
printf 'changed\n' > "$guard_root/head/ci/clippy-debt.sh"
guard_refuses 'without updating docs/ci-acceptance.md'
guard_reset
printf '5\n' > "$guard_root/head/ci/test-inventory-floor.txt"
printf '5\n' > "$guard_root/base/ci/test-inventory-floor.txt"
printf '4\n' > "$guard_root/head/ci/test-inventory-floor.txt"
guard_refuses 'test-inventory-floor.txt fell from 5 to 4'
guard_reset
printf '5\n' > "$guard_root/head/ci/test-inventory-floor-lib-1.txt"
printf '5\n' > "$guard_root/base/ci/test-inventory-floor-lib-1.txt"
printf '4\n' > "$guard_root/head/ci/test-inventory-floor-lib-1.txt"
guard_refuses 'test-inventory-floor-lib-1.txt fell from 5 to 4'
rm -rf "$guard_root"

if ! bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/valid.yml" "$root/fixtures/check-ci/head-baselines-head.yml" >/dev/null; then
  echo "a head baseline path was not admitted" >&2
  exit 1
fi
set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/valid.yml" "$root/fixtures/check-ci/head-baselines-wrong.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013' <<< "$output"; then
  echo "an unknown baseline path was admitted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi
if ! bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/baseline-guard-base.yml" "$root/fixtures/check-ci/baseline-guard-head.yml" >/dev/null; then
  echo "the baseline guard script call was not admitted" >&2
  exit 1
fi
set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/baseline-guard-base.yml" "$root/fixtures/check-ci/baseline-guard-weakened.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI013' <<< "$output"; then
  echo "a weakened baseline guard step was admitted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi
set +e
output=$(bash "$root/check-ci.sh" --base "$root/fixtures/check-ci/baseline-guard-base.yml" "$root/fixtures/check-ci/baseline-guard-unbudgeted.yml" 2>&1)
code=$?
set -e
if [[ $code -eq 0 ]] || ! grep -q 'CI017' <<< "$output"; then
  echo "an unbudgeted baseline guard call was admitted" >&2
  printf '%s\n' "$output" >&2
  exit 1
fi

echo "ci selftest passed"
