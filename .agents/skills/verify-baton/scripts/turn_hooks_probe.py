#!/usr/bin/env python3
"""Prove trusted turn.before and turn.after hooks around a real exec turn."""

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

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

native_id = f"fake-{os.getpid()}"
turns = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        log = os.environ.get("BATON_PROBE_TURN_LOG")
        if log:
            with open(log, "a", encoding="utf-8") as handle:
                handle.write("started\n")
        expected = os.environ.get("BATON_PROBE_BEFORE_FILE")
        if expected and (not os.path.isfile(expected) or open(expected, encoding="utf-8").read() != "before"):
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32000, "message": "before hook did not run"}})
            continue
        turns += 1
        turn_id = f"turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {
            "threadId": native_id, "turnId": turn_id, "itemId": "msg-1", "delta": "TURN_DONE"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id, "turnId": turn_id,
            "turn": {"id": turn_id, "status": "completed",
                     "items": [{"type": "agentMessage", "id": "msg-1", "text": "TURN_DONE"}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def git(repo: Path, args: list[str], env: dict[str, str]) -> None:
    subprocess.run(["git", "-C", str(repo), *args], env=env, check=True, capture_output=True, timeout=30)


def run(cmd: list[str], cwd: Path, env: dict[str, str]) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, timeout=120)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-turn-hooks-"))
    home, fake_bin, repo = root / "home", root / "bin", root / "repo"
    for path in (home, fake_bin, repo):
        path.mkdir(parents=True)
    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(f"#!/bin/sh\nexec {sys.executable} {agent} \"$@\"\n")
    codex.chmod(0o755)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CODEX_HOME=str(home / "codex"),
        NO_COLOR="1",
        PATH=f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}",
        GIT_AUTHOR_NAME="probe",
        GIT_AUTHOR_EMAIL="probe@example.com",
        GIT_COMMITTER_NAME="probe",
        GIT_COMMITTER_EMAIL="probe@example.com",
        GIT_CONFIG_GLOBAL=str(root / "gitconfig"),
        GIT_CONFIG_NOSYSTEM="1",
    )
    (home / "codex").mkdir()
    (root / "gitconfig").write_text("")
    git(repo, ["init", "-q", "-b", "main"], env)
    git(repo, ["config", "core.hooksPath", "/dev/null"], env)
    git(repo, ["config", "commit.gpgsign", "false"], env)
    (repo / "README.md").write_text("turn hooks probe\n")
    (repo / "baton.json").write_text(
        json.dumps({"turn": {"before": ["printf before > before.txt"], "after": ["printf after > after.txt"]}})
        + "\n"
    )
    git(repo, ["add", "."], env)
    git(repo, ["commit", "-qm", "init"], env)
    checks: dict[str, bool] = {}
    log = root / "turn.log"
    try:
        trusted = run([str(binary), "project", "trust", str(repo), "--json"], root, env)
        checks["trust"] = trusted.returncode == 0
        exec_env = dict(env)
        exec_env["BATON_PROBE_BEFORE_FILE"] = str(repo / "before.txt")
        exec_env["BATON_PROBE_TURN_LOG"] = str(log)
        result = run([str(binary), "--cwd", str(repo), "exec", "-p", "codex", "--no-handoff", "--json", "hello"], root, exec_env)
        checks["exec exit"] = result.returncode == 0
        payload = json.loads(result.stdout)
        checks["exec completed"] = payload.get("phase") == "completed" and payload.get("text") == "TURN_DONE"
        checks["before ran"] = (repo / "before.txt").read_text() == "before"
        checks["after ran"] = (repo / "after.txt").read_text() == "after"
        checks["provider started"] = log.is_file() and "started" in log.read_text()

        (repo / "baton.json").write_text(
            json.dumps({"turn": {"before": ["exit 7"]}}) + "\n"
        )
        git(repo, ["add", "baton.json"], env)
        git(repo, ["commit", "-qm", "fail"], env)
        run([str(binary), "project", "trust", str(repo), "--json"], root, env)
        failed_log = root / "failed.log"
        failed = run(
            [str(binary), "--cwd", str(repo), "exec", "-p", "codex", "--no-handoff", "--json", "hello"],
            root,
            {**env, "BATON_PROBE_TURN_LOG": str(failed_log)},
        )
        checks["failed before refuses"] = failed.returncode != 0
        checks["provider not started"] = not failed_log.exists()

        evidence = Path(args.evidence_dir) / f"turn-hooks-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        summary = {"checks": checks, "passed": all(checks.values()), "evidence": str(evidence)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
        return 0 if summary["passed"] else 1
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
