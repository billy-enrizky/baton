#!/usr/bin/env bash
# Scans the prose files the Rust prose test reads for a middle dot or a dash
# rule. Docs-only pull requests skip the Rust test jobs, so the Selection guard
# runs this copy on every pull request to catch a slip before merge.
set -euo pipefail

root=${1:-.}
python3 - "$root" <<'PY'
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
files = [
    root / "README.md",
    root / "install.md",
    root / "setup.md",
    root / "docs/ci-acceptance.md",
]
for directory, suffix in (
    ("docs", ".md"),
    ("docs-site", ".mdx"),
    (".agents/skills/verify-baton", ".md"),
):
    base = root / directory
    if base.is_dir():
        files.extend(base.rglob(f"*{suffix}"))
offenders = []
for path in sorted(set(files)):
    if not path.is_file():
        continue
    text = path.read_text(encoding="utf-8", errors="replace")
    for number, line in enumerate(text.splitlines(), 1):
        if "\u00b7" in line or "\u2014" in line or "\u2013" in line:
            offenders.append(f"{path}:{number}")
if offenders:
    print("prose uses a middle dot or a dash rule: " + ", ".join(offenders), file=sys.stderr)
    sys.exit(1)
PY
