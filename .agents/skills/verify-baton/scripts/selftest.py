#!/usr/bin/env python3
"""Self-test the verify-baton skill.

Every Python script the skill names must exist and compile, and the PTY
oracle must both pass on a real screen and fail on a marker no screen can
show. Run it from the repository root after `cargo build`.
"""

from __future__ import annotations

import argparse
import json
import py_compile
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = ROOT / "scripts"
MARKER = "baton selftest impossible marker 7f3c"


def referenced_scripts() -> list[str]:
    known = {path.name for path in SCRIPTS.glob("*.py")}
    names: set[str] = set()
    docs = [ROOT / "SKILL.md", *sorted((ROOT / "features").glob("*.md"))]
    for doc in docs:
        for token in re.findall(r"[\w./-]+\.py", doc.read_text()):
            name = Path(token).name
            if "verify-baton/scripts/" in token or name in known:
                names.add(name)
    return sorted(names)


def run_probe(binary: Path, command: str, expect: str, evidence: Path) -> int:
    return subprocess.run(
        [
            sys.executable,
            str(SCRIPTS / "tui_probe.py"),
            "--binary",
            str(binary),
            "--command",
            command,
            "--expect",
            expect,
            "--evidence-dir",
            str(evidence),
        ],
        capture_output=True,
        text=True,
        check=False,
    ).returncode


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}; run cargo build first", file=sys.stderr)
        return 2

    checks: list[tuple[str, bool]] = []
    names = referenced_scripts()
    checks.append(("scripts are referenced", bool(names)))
    for name in names:
        path = SCRIPTS / name
        exists = path.is_file()
        checks.append((f"{name} exists", exists))
        if not exists:
            continue
        try:
            py_compile.compile(str(path), doraise=True)
            compiled = True
        except py_compile.PyCompileError:
            compiled = False
        checks.append((f"{name} compiles", compiled))

    with tempfile.TemporaryDirectory(prefix="baton-skill-selftest-") as temp:
        evidence = Path(temp)
        passed = run_probe(binary, "/status", "adapters:", evidence / "pass")
        checks.append(("oracle passes a real screen", passed == 0))
        failed = run_probe(binary, "/status", MARKER, evidence / "fail")
        checks.append(("oracle fails a missing marker", failed != 0))

    summary = {
        "passed": all(ok for _, ok in checks),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "scripts": names,
        "binary": str(binary),
    }
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
