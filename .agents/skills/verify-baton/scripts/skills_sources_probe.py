#!/usr/bin/env python3
"""Prove /skills lists read-only OpenCode and Muse roots under XDG config."""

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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-skills-sources-"))
    home = root / "home"
    project = root / "project"
    xdg = root / "xdg"
    for path in (home, project, xdg):
        path.mkdir(parents=True, exist_ok=True)
    write_skill(xdg / "opencode" / "skills", "oc-demo")
    write_skill(xdg / "muse" / "skills", "muse-demo")
    write_skill(home / ".cursor" / "skills", "cursor-demo")
    write_skill(home / ".grok" / "skills", "grok-demo")
    write_skill(home / ".gemini" / "config" / "skills", "antigravity-demo")
    write_skill(home / ".continue" / "skills", "continue-demo")
    write_skill(home / ".omp" / "agent" / "skills", "omp-demo")
    write_skill(home / ".prime" / "agent" / "skills", "prime-demo")
    write_skill(home / ".dsh" / "skills", "dsh-demo")
    write_skill(home / ".hermes" / "skills", "hermes-demo")
    write_skill(home / ".openclaude" / "skills", "openclaude-demo")
    write_skill(home / ".qwen" / "skills", "qwen-demo")
    write_skill(home / ".agents" / "skills", "agents-demo")
    env = os.environ.copy()
    env["XDG_CONFIG_HOME"] = str(xdg)
    env["HOME"] = str(home)
    # A caller's Qwen override would point discovery away from the temporary
    # home, so the fixture owns those variables.
    for name in ("QWEN_CONFIG_DIR", "QWEN_CLI_HOME", "QWEN_HOME"):
        env.pop(name, None)
    checks: dict[str, bool] = {}
    summary: dict = {}
    evidence_paths: list[str] = []
    try:
        for skill, label in (
            ("oc-demo", "opencode"),
            ("muse-demo", "muse"),
            ("cursor-demo", "cursor"),
            ("grok-demo", "grok"),
            ("antigravity-demo", "antigravity"),
            ("continue-demo", "continue"),
            ("omp-demo", "omp"),
            ("prime-demo", "prime"),
            ("dsh-demo", "dsh"),
            ("hermes-demo", "hermes"),
            ("openclaude-demo", "openclaude"),
            ("qwen-demo", "qwen"),
            ("agents-demo", "agents"),
        ):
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
                    "--command",
                    "/skills",
                    "--key",
                    "/",
                    "--key",
                    skill,
                    "--expect",
                    f"{skill} ({label} | global)",
                    "--after-escape",
                    "--after-escape",
                    "--evidence-dir",
                    str(args.evidence_dir),
                ],
                capture_output=True,
                text=True,
                timeout=40,
                env=env,
            )
            if output.returncode != 0:
                raise RuntimeError(output.stdout + output.stderr)
            result = json.loads(output.stdout)
            checks[f"{label} skill listed"] = result["passed"]
            evidence_paths.append(result["evidence"])
    except Exception as failure:
        checks = {}
        summary = {"error": str(failure)}
    finally:
        shutil.rmtree(root, ignore_errors=True)

    summary.update(
        {
            "checks": checks,
            "tui_evidence": evidence_paths,
            "binary": binary_identity(binary),
            "passed": len(checks) == 13 and all(checks.values()),
            "evidence": str(Path(args.evidence_dir) / f"skills-sources-{int(time.time())}-{os.getpid()}"),
        }
    )
    evidence_dir = Path(summary["evidence"])
    evidence_dir.mkdir(parents=True, exist_ok=True)
    (evidence_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "skills-sources-latest.path").write_text(str(evidence_dir))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
