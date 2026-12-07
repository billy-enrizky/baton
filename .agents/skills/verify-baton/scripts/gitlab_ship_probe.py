#!/usr/bin/env python3
"""Prove the installed orchestration ship path opens a GitLab merge request."""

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


native_id = f"fake-native-{os.getpid()}"
turn = 0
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
        turn += 1
        text = json.dumps(frame)
        review = "REQUEST_CHANGES" in text
        reply = "APPROVE" if review else "WORKER_DONE"
        if not review:
            with open(os.path.join(os.getcwd(), "worker-output.txt"), "w", encoding="utf-8") as handle:
                handle.write("shipped\n")
        turn_id = f"fake-turn-{turn}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {"id": f"fake-message-{turn}", "type": "agentMessage", "text": reply},
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": f"fake-message-{turn}", "text": reply}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

FAKE_GLAB = r'''#!/bin/sh
set -eu
LOG="$BATON_PROBE_GLAB_LOG"
printf '%s\n' "$*" >> "$LOG"
if [ "$1" = "mr" ] && [ "$2" = "list" ]; then
  printf '%s\n' '[]'
  exit 0
fi
if [ "$1" = "mr" ] && [ "$2" = "create" ]; then
  source=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--source-branch" ]; then source="$arg"; fi
    prev="$arg"
  done
  slug=$(printf '%s' "$source" | tr '/' '-')
  printf 'https://gitlab.com/example/repo/-/merge_requests/%s\n' "$slug"
  exit 0
fi
printf 'unexpected glab args: %s\n' "$*" >&2
exit 1
'''


def run(args: list[str], env: dict[str, str], cwd: Path, timeout: float) -> subprocess.CompletedProcess:
    return subprocess.run(
        args,
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        timeout=timeout,
    )


def git(cwd: Path, *args: str) -> None:
    subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="baton")
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()

    root = Path(tempfile.mkdtemp(prefix="baton-gitlab-ship-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    codex_home = root / "codex"
    remote = root / "remote.git"
    for path in (home, repo, bin_dir, codex_home):
        path.mkdir()
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(codex.stat().st_mode | 0o111)
    glab = root / "glab"
    glab.write_text(FAKE_GLAB)
    glab.chmod(glab.stat().st_mode | 0o111)
    glab_log = root / "glab.log"

    subprocess.run(["git", "init", "--bare", "-q", str(remote)], check=True)
    git(repo, "init", "-q")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "Probe")
    (repo / "README.md").write_text("probe\n")
    git(repo, "add", "README.md")
    git(repo, "commit", "-q", "-m", "initial")
    git(repo, "branch", "-M", "main")
    git(repo, "remote", "add", "origin", "https://gitlab.com/example/repo.git")
    git(repo, "config", f"url.{remote}.insteadOf", "https://gitlab.com/example/repo.git")
    git(repo, "push", "-q", "-u", "origin", "main")

    plan = root / "plan.json"
    plan.write_text(json.dumps({
        "summary": "one task",
        "tasks": [{
            "title": "ship probe",
            "provider": "codex",
            "model": "test/model",
            "prompt": "write worker-output.txt",
        }],
    }))
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["CODEX_HOME"] = str(codex_home)
    env["BATON_GLAB_BIN"] = str(glab)
    env["BATON_PROBE_GLAB_LOG"] = str(glab_log)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    env.pop("BATON_FORGE", None)

    evidence = Path(args.evidence_dir) / f"gitlab-ship-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    try:
        started = run(
            [str(binary), "orchestrate", "--plan-file", str(plan), "--json", "--yolo", "ship probe"],
            env,
            repo,
            args.timeout,
        )
        (evidence / "orchestrate.out").write_text(started.stdout)
        (evidence / "orchestrate.err").write_text(started.stderr)
        checks["orchestrate exit"] = started.returncode == 0
        report = json.loads(started.stdout) if started.stdout.strip() else {}
        run_id = report.get("run_id", "")
        checks["run id"] = bool(run_id)
        tasks = report.get("tasks") or []
        checks["worker completed"] = bool(tasks) and tasks[0].get("status") == "completed"

        shipped = run(
            [str(binary), "orchestrate", "--open-prs", run_id, "--json"],
            env,
            repo,
            args.timeout,
        )
        (evidence / "ship.out").write_text(shipped.stdout)
        (evidence / "ship.err").write_text(shipped.stderr)
        checks["ship exit"] = shipped.returncode == 0
        ship = json.loads(shipped.stdout) if shipped.stdout.strip() else {}
        opened = ship.get("opened") or []
        checks["one request opened"] = len(opened) == 1
        checks["merge request URL"] = bool(opened) and opened[0].get("pr_url", "").startswith(
            "https://gitlab.com/example/repo/-/merge_requests/"
        )
        log = glab_log.read_text() if glab_log.exists() else ""
        checks["glab created the request"] = "mr create" in log
        checks["source branch passed"] = "--source-branch" in log
        checks["target branch passed"] = "--target-branch" in log
    except Exception as error:  # noqa: BLE001 - the probe reports, never hides
        checks["probe completed"] = False
        (evidence / "error.txt").write_text(repr(error))
    finally:
        summary = {"checks": checks, "evidence": str(evidence), "binary": str(binary)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
        latest = Path(args.evidence_dir) / "gitlab-ship-latest.path"
        latest.parent.mkdir(parents=True, exist_ok=True)
        latest.write_text(str(evidence))
        print(json.dumps(checks))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if checks and all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
