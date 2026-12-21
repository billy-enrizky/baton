#!/usr/bin/env bash
# Plans the focused test groups reachable from a changed-file list.
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")" && pwd)
map=${BATON_TEST_MAP:-$root/test-map.tsv}
mode=plan
files_file=
event=pull_request
repo_root=.

while [[ ${1:-} == --* ]]; do
  case "$1" in
    --files)
      files_file=${2:?--files requires a path}
      shift 2
      ;;
    --event)
      event=${2:?--event requires a name}
      shift 2
      ;;
    --map)
      map=${2:?--map requires a path}
      shift 2
      ;;
    --root)
      repo_root=${2:?--root requires a path}
      shift 2
      ;;
    --selftest)
      mode=selftest
      shift
      ;;
    --audit)
      mode=audit
      shift
      ;;
    *)
      printf 'unknown option: %s\n' "$1" >&2
      exit 2
      ;;
  esac
done

[[ -f "$map" ]] || { printf 'missing test map: %s\n' "$map" >&2; exit 2; }

full_reason=
full=false
multiple=false
docs_ignored=false
seen_group=
lib_filter=
integration_targets=

set_full() {
  full=true
  full_reason=$1
}

set_focused() {
  local group=$1 filter=$2 targets=$3 reason=$4
  if [[ -z "$seen_group" ]]; then
    seen_group=$group
    lib_filter=$filter
    integration_targets=$targets
  elif [[ "$seen_group" != "$group" ]]; then
    multiple=true
  else
    integration_targets="${integration_targets:+$integration_targets,}$targets"
  fi
}

classify_file() {
  local file=$1
  file=${file%$'\r'}
  [[ -z "$file" ]] && return 0
  if [[ "$file" == tests/*.rs && "$file" != tests/*/* ]]; then
    local target=${file#tests/}
    target=${target%.rs}
    set_focused "integration_$target" "" "$target" "integration $target"
    return 0
  fi
  case "$file" in
    src/*.rs|crates/baton-core/src/*.rs|crates/baton-tui/src/*.rs) ;;
    .github/*|ci/*|Cargo.toml|Cargo.lock|rust-toolchain.toml|build.rs|crates/*/Cargo.toml|crates/*/build.rs)
      set_full "build or CI input: $file"
      return 0
      ;;
    tests/*)
      set_full "unmapped: $file"
      return 0
      ;;
    docs/*|docs-site/*|*.md|*.mdx|LICENSE|NOTICE|.agents/*|scripts/*)
      docs_ignored=true
      return 0
      ;;
    *)
      set_full "not a source or test path: $file"
      return 0
      ;;
  esac
  local pattern group filter targets reason
  while IFS='|' read -r pattern group filter targets reason; do
    [[ -z "$pattern" || "$pattern" == \#* ]] && continue
    # shellcheck disable=SC2254
    case "$file" in
      $pattern*)
        if [[ "$group" == full ]]; then
          set_full "unmapped: $file"
        else
          set_focused "$group" "$filter" "$targets" "$reason"
        fi
        return 0
        ;;
    esac
  done <"$map"
  set_full "unmapped: $file"
}

plan_files() {
  local file
  while IFS= read -r file; do
    classify_file "$file"
  done <"$files_file"
}

emit_plan() {
  if [[ "$event" != pull_request ]]; then
    printf 'test_scope=full\ntest_group=full\ntest_lib_filter=\ntest_integration_targets=\ntest_plan_reason=event %s\n' "$event"
    return 0
  fi
  if [[ -z "$files_file" ]]; then
    printf 'test_scope=full\ntest_group=full\ntest_lib_filter=\ntest_integration_targets=\ntest_plan_reason=missing file list\n'
    return 0
  fi
  plan_files
  if [[ "$full" == true ]]; then
    printf 'test_scope=full\ntest_group=full\ntest_lib_filter=\ntest_integration_targets=\ntest_plan_reason=%s\n' "$full_reason"
  elif [[ -z "$seen_group" ]]; then
    reason=empty
    [[ "$docs_ignored" == true ]] && reason='documentation only'
    printf 'test_scope=full\ntest_group=full\ntest_lib_filter=\ntest_integration_targets=\ntest_plan_reason=%s\n' "$reason"
  elif [[ "$multiple" == true ]]; then
    printf 'test_scope=full\ntest_group=full\ntest_lib_filter=\ntest_integration_targets=\ntest_plan_reason=multiple groups\n'
  else
    integration_targets=$(printf '%s\n' "$integration_targets" | tr ',' '\n' | sed '/^$/d' | sort -u | paste -sd, -)
    printf 'test_scope=focused\ntest_group=%s\ntest_lib_filter=%s\ntest_integration_targets=%s\ntest_plan_reason=group %s\n' \
      "$seen_group" "$lib_filter" "$integration_targets" "$seen_group"
  fi
}

audit_map() {
  local file count=0 focused=0
  while IFS= read -r file; do
    classify_file "$file"
    count=$((count + 1))
    if [[ "$full" == false ]]; then
      focused=$((focused + 1))
    fi
    full=false
    multiple=false
    docs_ignored=false
    seen_group=
    full_reason=
  done < <(find "$repo_root/src" "$repo_root/crates" "$repo_root/tests" -type f -name '*.rs' | sed "s#^$repo_root/##" | sort)
  printf 'selection map audit: %s files, %s focused, %s full\n' "$count" "$focused" "$((count - focused))"
}

selftest() {
  local fixture expected actual
  for fixture in "$root"/fixtures/selection/*.txt; do
    expected=${fixture%.txt}.expected
    [[ -f "$expected" ]] || { printf 'missing expected plan: %s\n' "$expected" >&2; exit 1; }
    actual=$(bash "$0" --files "$fixture")
    if [[ "$actual" != "$(cat "$expected")" ]]; then
      printf 'selection fixture failed: %s\n' "$fixture" >&2
      diff -u "$expected" <(printf '%s\n' "$actual") >&2 || true
      exit 1
    fi
  done
  audit_map >/dev/null
  printf 'selection selftest passed\n'
}

case "$mode" in
  selftest) selftest ;;
  audit) audit_map ;;
  plan) emit_plan ;;
esac
