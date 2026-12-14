#!/usr/bin/env python3
"""Prove AltGr text reaches an overlay field and a lone Alt does not."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402


def ctrl_alt(character: str) -> str:
    return f"\x1b[{ord(character)};7u"


def run_tui(
    binary: Path,
    home: Path,
    project: Path,
    keys: list[str],
    expect: list[str],
    reject: list[str],
    evidence_dir: Path,
) -> dict:
    output = subprocess.run(
        [
            sys.executable,
            str(HERE / "tui_probe.py"),
            "--binary",
            str(binary),
            "--home",
            str(home),
            "--cwd",
            str(project),
            "--no-submit",
            "--command",
            "",
            *sum((["--key", key] for key in keys), []),
            *sum((["--expect", value] for value in expect), []),
            *sum((["--reject", value] for value in reject), []),
            "--after-escape",
            "--evidence-dir",
            str(evidence_dir),
        ],
        capture_output=True,
        text=True,
        timeout=40,
    )
    if output.returncode != 0:
        raise RuntimeError(output.stdout + output.stderr)
    return json.loads(output.stdout)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-altgr-overlay-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    checks: dict[str, bool] = {}
    evidence_paths: list[str] = []
    error = None
    try:
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
        subprocess.run(
            ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
        )
        subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
        (project / "README.md").write_text("altgr overlay probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
        project = project.resolve()

        palette = run_tui(
            binary,
            home,
            project,
            ["\x0b", ctrl_alt("@"), "x"],
            ["filter \u203a @x"],
            [],
            Path(args.evidence_dir),
        )
        evidence_paths.append(palette["evidence"])
        checks["altgr reaches the palette"] = palette["passed"]

        lone = run_tui(
            binary,
            home,
            project,
            ["\x0b", "\x1bx", "y"],
            ["filter \u203a y"],
            ["filter \u203a xy"],
            Path(args.evidence_dir),
        )
        evidence_paths.append(lone["evidence"])
        checks["a lone alt is not text"] = lone["passed"]
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    evidence = Path(args.evidence_dir) / f"altgr-overlay-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {
        "checks": checks,
        "error": error,
        "tui_evidence": evidence_paths,
        "binary": binary_identity(binary),
        "passed": error is None and len(checks) == 2 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "altgr-overlay-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
