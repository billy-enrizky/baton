#!/usr/bin/env python3
"""Prove a failed worker model reaches the report with one hint and no hang."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys

native_id = "fake-model-thread"


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "error": {"code": -32000, "message": "model not found: sample/old-model"},
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-worker-model-hint-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec "
        + str(sys.executable)
        + " "
        + str(agent)
        + ' "$@"\n'
    )
    codex.chmod(0o755)
    (repo / "README.md").write_text("# worker model hint\n")
    for command in (
        ["git", "init", "-q", "-b", "main"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "README.md"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, check=True, capture_output=True)
    plan = home / "plan.json"
    plan.write_text(
        json.dumps(
            {
                "tasks": [
                    {
                        "title": "model worker",
                        "provider": "codex",
                        "model": "sample/old-model",
                        "prompt": "Reply with a short confirmation.",
                    }
                ]
            }
        )
        + "\n"
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    command = [
        str(binary),
        "-C",
        str(repo),
        "orchestrate",
        "--plan-file",
        str(plan),
        "--json",
        "model probe",
    ]
    evidence = Path(args.evidence_dir) / f"worker-model-hint-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    started = time.time()
    process = subprocess.Popen(
        command,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    timed_out = False
    try:
        stdout, stderr = process.communicate(timeout=args.timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        os.killpg(process.pid, signal.SIGTERM)
        time.sleep(1)
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
        stdout, stderr = process.communicate()
    elapsed = time.time() - started
    checks = {}
    report = None
    try:
        report = json.loads(stdout)
    except json.JSONDecodeError:
        pass
    checks["exited before the timeout"] = not timed_out
    checks["run failed"] = process.returncode not in (None, 0)
    checks["report parsed"] = report is not None
    error = ""
    if report:
        tasks = report.get("tasks") or []
        if tasks:
            error = tasks[0].get("error") or ""
            checks["worker failed"] = tasks[0].get("status") == "failed"
    checks["provider error"] = "model not found" in error
    checks["actionable hint"] = (
        "update the provider CLI or choose a model with /model" in error
    )
    (evidence / "stdout.json").write_text(stdout + "\n")
    (evidence / "stderr.txt").write_text(stderr + "\n")
    passed = all(checks.values())
    summary = {
        "passed": passed,
        "checks": checks,
        "elapsed_seconds": round(elapsed, 3),
        "exit_code": process.returncode,
        "error": error,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
