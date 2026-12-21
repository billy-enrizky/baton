#!/usr/bin/env python3
"""Prove /mcp login delegates an HTTP server to the Codex login."""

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

FAKE_CODEX = r'''#!/bin/sh
printf '%s\n' "$*" >> "$BATON_MCP_LOGIN_LOG"
echo "fake codex login complete"
case "$*" in
  *broken*) exit 1 ;;
esac
exit 0
'''


def run_tui(
    binary: Path,
    home: Path,
    project: Path,
    env: dict,
    command: str,
    expect: list[str],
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
            "--command",
            command,
            *sum((["--expect", value] for value in expect), []),
            "--evidence-dir",
            str(evidence_dir),
        ],
        capture_output=True,
        text=True,
        timeout=40,
        env=env,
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

    root = Path(tempfile.mkdtemp(prefix="baton-mcp-login-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True)
    (home / "mcp.json").write_text(
        json.dumps(
            {
                "remote": {"url": "https://example.com/mcp"},
                "local": {"command": "db", "args": []},
                "broken": {"url": "https://example.com/broken"},
            }
        )
        + "\n"
    )
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(0o755)
    log = root / "codex-args.log"
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(home),
            "PATH": f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
            "BATON_MCP_LOGIN_LOG": str(log),
        }
    )
    checks: dict[str, bool] = {}
    evidence_paths: list[str] = []
    error = None
    try:
        login = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["MCP login for remote finished"],
            Path(args.evidence_dir),
        )
        evidence_paths.append(login["evidence"])
        checks["login notice shown"] = login["passed"]
        calls = log.read_text() if log.exists() else ""
        checks["codex login ran"] = calls.strip() == "mcp login remote"

        refused = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login local",
            ["needs an HTTP server"],
            Path(args.evidence_dir),
        )
        evidence_paths.append(refused["evidence"])
        checks["stdio server refused"] = refused["passed"]
        checks["codex was not rerun"] = (
            (log.read_text() if log.exists() else "").strip() == "mcp login remote"
        )

        failed = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login broken",
            [
                "MCP login for broken exited with exit status: 1",
                "run /mcp toggle broken to turn it off",
            ],
            Path(args.evidence_dir),
        )
        evidence_paths.append(failed["evidence"])
        checks["failure notice names the toggle"] = failed["passed"]
        checks["broken login ran"] = (
            (log.read_text() if log.exists() else "").strip()
            == "mcp login remote\nmcp login broken"
        )
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    evidence = Path(args.evidence_dir) / f"mcp-login-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {
        "checks": checks,
        "error": error,
        "tui_evidence": evidence_paths,
        "binary": binary_identity(binary),
        "passed": error is None and len(checks) == 6 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "mcp-login-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
