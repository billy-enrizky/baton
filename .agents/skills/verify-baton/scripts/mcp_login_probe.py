#!/usr/bin/env python3
"""Prove /mcp login runs the active thread's harness login for an HTTP server."""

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

FAKE_HARNESS = r'''#!/bin/sh
case "$1 $2" in
  "mcp login"|"mcp auth") printf '%s %s\n' "NAME" "$*" >> "$BATON_MCP_LOGIN_LOG" ;;
  *) exit 0 ;;
esac
echo "fake NAME login complete"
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
    provider: str | None = None,
) -> dict:
    args = [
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
    ]
    if provider is not None:
        args += ["--arg=--provider", f"--arg={provider}"]
    output = subprocess.run(
        args,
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
    for harness in ("codex", "claude", "cursor-agent", "grok", "opencode"):
        fake = bin_dir / harness
        fake.write_text(FAKE_HARNESS.replace("NAME", harness))
        fake.chmod(0o755)
    log = root / "login-args.log"
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(home),
            "PATH": f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
            "BATON_MCP_LOGIN_LOG": str(log),
        }
    )
    checks: dict[str, bool] = {}

    def calls() -> str:
        return log.read_text() if log.exists() else ""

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
            provider="codex",
        )
        evidence_paths.append(login["evidence"])
        checks["login notice shown"] = login["passed"]
        checks["codex login ran"] = calls().strip().splitlines()[-1] == "codex mcp login remote"

        claude = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["MCP login for remote finished"],
            Path(args.evidence_dir),
            provider="claude",
        )
        evidence_paths.append(claude["evidence"])
        checks["claude login ran"] = claude["passed"] and calls().strip().splitlines()[-1] == (
            "claude mcp login remote"
        )

        opencode = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["MCP login for remote finished"],
            Path(args.evidence_dir),
            provider="opencode",
        )
        evidence_paths.append(opencode["evidence"])
        checks["opencode login ran"] = opencode["passed"] and calls().strip().splitlines()[-1] == (
            "opencode mcp auth remote"
        )

        cursor = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["MCP login for remote finished"],
            Path(args.evidence_dir),
            provider="cursor",
        )
        evidence_paths.append(cursor["evidence"])
        checks["cursor login ran"] = cursor["passed"] and calls().strip().splitlines()[-1] == (
            "cursor-agent mcp login remote"
        )

        grok = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["MCP login for remote finished"],
            Path(args.evidence_dir),
            provider="grok",
        )
        evidence_paths.append(grok["evidence"])
        checks["grok login ran"] = grok["passed"] and calls().strip().splitlines()[-1] == (
            "grok mcp login remote"
        )

        before_antigravity = calls()
        antigravity = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login remote",
            ["no MCP login for Antigravity"],
            Path(args.evidence_dir),
            provider="antigravity",
        )
        evidence_paths.append(antigravity["evidence"])
        checks["antigravity refused"] = antigravity["passed"]
        checks["antigravity ran nothing"] = calls() == before_antigravity

        before_stdio = calls()
        refused = run_tui(
            binary,
            home,
            project,
            env,
            "/mcp login local",
            ["needs an HTTP server"],
            Path(args.evidence_dir),
            provider="codex",
        )
        evidence_paths.append(refused["evidence"])
        checks["stdio server refused"] = refused["passed"]
        checks["codex was not rerun"] = calls() == before_stdio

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
            provider="codex",
        )
        evidence_paths.append(failed["evidence"])
        checks["failure notice names the toggle"] = failed["passed"]
        checks["broken login ran"] = calls().strip().splitlines()[-1] == "codex mcp login broken"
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
        "passed": error is None and len(checks) == 12 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "mcp-login-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
