#!/usr/bin/env python3
"""Prove /snippets opens a picker and Enter inserts the command."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def run_tui(binary: Path, home: Path, project: Path, evidence: str, extra: list[str]) -> dict:
    command = [
        sys.executable,
        str(HERE / "tui_probe.py"),
        "--binary",
        str(binary),
        "--home",
        str(home),
        "--cwd",
        str(project),
        "--command",
        "/snippets",
        "--width",
        "120",
        "--height",
        "40",
        "--evidence-dir",
        evidence,
        *extra,
    ]
    env = os.environ.copy()
    env["CLAUDE_CONFIG_DIR"] = str(home / "claude")
    result = subprocess.run(command, capture_output=True, text=True, env=env)
    payload = result.stdout.strip()
    if payload:
        return json.loads(payload)
    return {"passed": False, "stderr": result.stderr}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-snippets-"))
    home = root / "home"
    project = root / "project"
    commands = project / ".baton" / "commands"
    for path in (home, project, commands, home / "claude"):
        path.mkdir(parents=True, exist_ok=True)
    (commands / "deploy.md").write_text("ship {{args}}\n")
    try:
        picker = run_tui(
            binary,
            home,
            project,
            args.evidence_dir,
            [
                "--expect",
                "snippets (1)",
                "--expect",
                "/deploy",
                "--expect",
                "project",
                "--expect",
                "ship {{args}}",
                "--expect",
                "enter insert",
                "--expect",
                "d remove",
                "--expect",
                "esc close",
                "--after-escape",
            ],
        )
        inserted = run_tui(
            binary,
            home,
            project,
            args.evidence_dir,
            [
                "--key",
                "enter",
                "--expect",
                "/deploy ",
                "--expect",
                "inserted",
                "--after-escape",
            ],
        )
        summary = {"picker": picker, "inserted": inserted}
        print(json.dumps(summary, indent=2))
        return 0 if picker.get("passed") and inserted.get("passed") else 1
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
