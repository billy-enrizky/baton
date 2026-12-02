#!/usr/bin/env python3
"""Prove baton_orchestration_settle over stdio settles a run and audits it."""

from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

BINARY = Path("target/debug/baton").resolve()
RUN = "run-probe-0001"
TASK = "task-probe-0001"


def frames(server_args: list[str], env: dict) -> list[dict]:
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
        {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "baton_orchestration_settle",
                "arguments": {"run": "run-probe", "status": "cancelled"},
            },
        },
    ]
    payload = "".join(json.dumps(frame) + "\n" for frame in requests)
    output = subprocess.run(
        [str(BINARY), "mcp", *server_args],
        input=payload,
        text=True,
        capture_output=True,
        check=False,
        env=env,
    )
    return [json.loads(line) for line in output.stdout.splitlines() if line.strip()]


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-settle-probe-"))
    home = root / "home"
    project = root / "project"
    project.mkdir()
    env = {**os.environ, "BATON_HOME": str(home)}
    subprocess.run(
        [str(BINARY), "new", "seed", "-C", str(project)],
        env=env,
        check=True,
        capture_output=True,
    )
    db = sqlite3.connect(home / "baton.sqlite")
    db.execute(
        "insert into orchestration_runs (id, goal, coordinator_provider, coordinator_model, summary, plan_json, status, dirty_source, created_at) values (?, 'settle probe', 'codex', 'model-1', null, '{}', 'running', 0, '2026-12-02T00:00:00.000Z')",
        (RUN,),
    )
    db.execute(
        "insert into orchestration_tasks (id, run_id, position, title, provider, model, prompt, status, created_at) values (?, ?, 1, 'worker', 'codex', 'model-1', 'do it', 'running', '2026-12-02T00:00:00.000Z')",
        (TASK, RUN),
    )
    db.commit()
    db.close()

    responses = frames([], env)
    by_id = {frame.get("id"): frame for frame in responses}
    tools = by_id[2]["result"]["tools"]
    names = [tool["name"] for tool in tools]
    settled = json.loads(by_id[3]["result"]["content"][0]["text"])

    db = sqlite3.connect(home / "baton.sqlite")
    audit = db.execute(
        "select actor, target, action from audit_events where action = 'orchestration.settle'"
    ).fetchall()
    task_status = db.execute("select status from orchestration_tasks where id = ?", (TASK,)).fetchone()[0]
    db.close()

    readonly = frames(["--read-only"], env)
    readonly_by_id = {frame.get("id"): frame for frame in readonly}
    readonly_names = [tool["name"] for tool in readonly_by_id[2]["result"]["tools"]]
    refused = readonly_by_id[3].get("error", {}).get("code")

    checks = {
        "tools list includes settle": "baton_orchestration_settle" in names,
        "settle reports cancelled": settled.get("status") == "cancelled",
        "settle closes the open task": settled.get("tasks_settled") == 1 and task_status == "cancelled",
        "audit row names the stdin actor and run": audit == [("mcp_stdio", RUN, "orchestration.settle")],
        "read-only hides settle": "baton_orchestration_settle" not in readonly_names,
        "read-only refuses settle": refused == -32003,
    }
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
