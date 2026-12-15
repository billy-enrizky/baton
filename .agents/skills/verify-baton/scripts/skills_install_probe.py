#!/usr/bin/env python3
"""Prove /skills installs a skill into a chosen harness project folder."""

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


def write_skill(root: Path, name: str) -> None:
    path = root / name
    path.mkdir(parents=True)
    (path / "SKILL.md").write_text(f"---\nname: {name}\ndescription: probe skill\n---\n")


def install(
    binary: Path,
    home: Path,
    project: Path,
    evidence_dir: str,
    downs: int,
) -> dict:
    env = os.environ.copy()
    env["HOME"] = str(home)
    keys = ["/", "probe-install", "esc", "i"] + ["down"] * downs + ["enter"]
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
        "/skills",
        "--expect",
        "installed $probe-install",
        "--settle",
        "1.0",
        "--evidence-dir",
        evidence_dir,
    ]
    for key in keys:
        command += ["--key", key]
    output = subprocess.run(command, capture_output=True, text=True, timeout=60, env=env)
    if output.returncode != 0:
        raise RuntimeError(output.stdout + output.stderr)
    return json.loads(output.stdout)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-skills-install-"))
    home = root / "home"
    project_a = root / "project-a"
    project_b = root / "project-b"
    for path in (home, project_a, project_b):
        path.mkdir(parents=True, exist_ok=True)
    write_skill(home / ".claude" / "skills", "probe-install")
    checks: dict[str, bool] = {}
    summary: dict = {}
    try:
        # Claude, Codex, OpenCode: two downs choose OpenCode.
        first = install(binary, home, project_a, args.evidence_dir, downs=2)
        checks["opencode picker passed"] = first.get("passed", False)
        checks["opencode copy"] = (
            project_a / ".opencode" / "skills" / "probe-install" / "SKILL.md"
        ).is_file()
        second = install(binary, home, project_b, args.evidence_dir, downs=1)
        checks["codex picker passed"] = second.get("passed", False)
        checks["codex copy"] = (
            project_b / ".codex" / "skills" / "probe-install" / "SKILL.md"
        ).is_file()
        project_c = root / "project-c"
        project_c.mkdir()
        # The shared .agents/skills row is the last of 19 destinations.
        third = install(binary, home, project_c, args.evidence_dir, downs=18)
        checks["shared picker passed"] = third.get("passed", False)
        checks["shared copy"] = (
            project_c / ".agents" / "skills" / "probe-install" / "SKILL.md"
        ).is_file()
        summary["tui_evidence"] = [
            first.get("evidence"),
            second.get("evidence"),
            third.get("evidence"),
        ]
    except Exception as failure:
        checks = {}
        summary = {"error": str(failure)}
    finally:
        shutil.rmtree(root, ignore_errors=True)
    evidence = Path(args.evidence_dir) / (
        f"skills-install-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    summary.update(
        {
            "label": args.label,
            "checks": checks,
            "passed": len(checks) == 6 and all(checks.values()),
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
    )
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
