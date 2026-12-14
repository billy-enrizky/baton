#!/usr/bin/env python3
"""Prove Claude @imports are listed in the /memory picker."""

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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()

    root = Path(tempfile.mkdtemp(prefix="baton-memory-import-"))
    home = root / "home"
    project = root / "project"
    claude = home / "claude"
    for path in (home, project, claude):
        path.mkdir(parents=True, exist_ok=True)
    (project / "CLAUDE.md").write_text("@AGENTS.md\n@../outside.md\n")
    (project / "AGENTS.md").write_text("# Agents\n\nimported fixture\n")
    (root / "outside.md").write_text("# Outside\n\nexternal fixture\n")

    env = os.environ.copy()
    env["CLAUDE_CONFIG_DIR"] = str(claude)
    command = [
        sys.executable,
        str(HERE / "tui_probe.py"),
        "--binary",
        str(Path(args.binary).expanduser().resolve()),
        "--home",
        str(home),
        "--cwd",
        str(project),
        "--command",
        "/memory",
        "--after-escape",
        "--expect",
        "L AGENTS.md",
        "--expect",
        "@-imported by CLAUDE.md",
        "--expect",
        "outside.md",
        "--expect",
        "external import",
        "--width",
        str(args.width),
        "--height",
        str(args.height),
        "--evidence-dir",
        args.evidence_dir,
    ]
    try:
        result = subprocess.run(command, capture_output=True, text=True, env=env)
        payload = result.stdout.strip()
        if payload:
            summary = json.loads(payload)
            print(json.dumps(summary, indent=2))
        else:
            print(json.dumps({"passed": False, "stderr": result.stderr}, indent=2))
        return result.returncode
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
