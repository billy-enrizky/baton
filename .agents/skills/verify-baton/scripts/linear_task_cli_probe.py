#!/usr/bin/env python3
"""Prove `baton task --linear` creates a worktree and refuses a settled issue."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import binary_identity

KEY_ENV = "BATON_PROBE_LINEAR_CLI_KEY"
OPEN_ISSUE = {
    "identifier": "ENG-123",
    "title": "Fix parser",
    "description": "Body text",
    "url": "https://linear.app/example/issue/ENG-123",
    "state": {"name": "In Progress", "type": "started"},
}
SETTLED_ISSUE = {
    **OPEN_ISSUE,
    "state": {"name": "Done", "type": "completed"},
}


class Handler(BaseHTTPRequestHandler):
    issue = OPEN_ISSUE

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", 0))
        self.rfile.read(length)
        self.server.authorization = self.headers.get("Authorization")
        body = json.dumps({"data": {"issue": self.issue}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):  # noqa: D401
        return


def git(cwd: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=True
    )
    return result.stdout


def repo_fixture(root: Path) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    repo = root / "repo"
    origin = root / "origin.git"
    repo.mkdir()
    git(root, "init", "--bare", "-q", str(origin))
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    git(repo, "config", "commit.gpgsign", "false")
    (repo / "README.md").write_text("# linear cli\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "init")
    git(repo, "remote", "add", "origin", str(origin))
    git(repo, "push", "-q", "-u", "origin", "main")
    return repo


def config(home: Path, endpoint: str) -> None:
    (home / "config.json").write_text(
        json.dumps({"linear": {"endpoint": endpoint, "apiKeyEnv": KEY_ENV}})
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-linear-cli-"))
    evidence = Path(args.evidence_dir) / f"linear-cli-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []

    def run(repo: Path, home: Path, settled: bool) -> tuple[subprocess.CompletedProcess, str]:
        handler = type("BoundHandler", (Handler,), {"issue": SETTLED_ISSUE if settled else OPEN_ISSUE})
        server = HTTPServer(("127.0.0.1", 0), handler)
        server.authorization = None
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        endpoint = f"http://127.0.0.1:{server.server_address[1]}/graphql"
        config(home, endpoint)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env[KEY_ENV] = "probe-key"
        try:
            result = subprocess.run(
                [str(binary), "task", "--linear", "ENG-123", "--json"],
                cwd=repo,
                env=env,
                capture_output=True,
                text=True,
                timeout=args.timeout,
            )
            return result, server.authorization or ""
        finally:
            server.shutdown()
            thread.join()

    open_home = root / "open-home"
    open_home.mkdir()
    open_repo = repo_fixture(root)
    result, authorization = run(open_repo, open_home, settled=False)
    checks.append(("open issue exits zero", result.returncode == 0))
    value = json.loads(result.stdout) if result.stdout.strip() else {}
    checks.append(("identifier reported", value.get("identifier") == "ENG-123"))
    checks.append(("title reported", value.get("title") == "Fix parser"))
    checks.append(
        (
            "branch reported",
            str(value.get("branch", "")).endswith("linear-eng-123"),
        )
    )
    checks.append(("repo reported", bool(value.get("repo"))))
    checks.append(("setup reported", "setup" in value))
    worktrees = git(open_repo, "worktree", "list")
    checks.append(("worktree created", "linear-eng-123" in worktrees))
    checks.append(("key sent", authorization == "probe-key"))
    (evidence / "open.json").write_text(json.dumps(value, indent=2) + "\n")

    settled_home = root / "settled-home"
    settled_home.mkdir()
    settled_repo = repo_fixture(root / "settled")
    result, _authorization = run(settled_repo, settled_home, settled=True)
    checks.append(("settled issue exits nonzero", result.returncode != 0))
    checks.append(
        (
            "settled refusal named",
            "only open issues become tasks" in result.stderr,
        )
    )
    settled_worktrees = git(settled_repo, "worktree", "list")
    checks.append(("settled issue made no worktree", "linear-eng-123" not in settled_worktrees))
    (evidence / "settled-stderr.txt").write_text(result.stderr)

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "linear-cli-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
