#!/usr/bin/env python3
"""Prove doctor ranks a tracked provider process by resident memory."""

from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

BINARY = Path("target/debug/baton").resolve()


def main() -> int:
    root = Path(tempfile.mkdtemp(prefix="baton-agent-usage-"))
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
    child = subprocess.Popen(["sleep", "30"])
    try:
        db = sqlite3.connect(home / "baton.sqlite")
        db.execute(
            "insert into provider_processes (pid, provider, port, command, process_start, cwd, owner_pid, owner_start, host_id, started_at) values (?, 'codex', null, 'sleep 30', null, ?, ?, null, null, ?)",
            (child.pid, str(project), os.getpid(), "2026-12-02T10:00:00.000Z"),
        )
        db.commit()
        db.close()

        doctor = subprocess.run(
            [str(BINARY), "doctor", "--json"],
            env=env,
            capture_output=True,
            text=True,
            check=True,
        )
        report = json.loads(doctor.stdout)
        usage = report.get("agent_usage") or []
        text = subprocess.run(
            [str(BINARY), "doctor"],
            env=env,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

        checks = {
            "agent_usage names the tracked provider": len(usage) == 1
            and usage[0]["provider"] == "codex"
            and usage[0]["pid"] == child.pid,
            "agent_usage includes resident memory": len(usage) == 1
            and usage[0]["rss_bytes"] > 0,
            "doctor text ranks the agent": f"agents: codex pid {child.pid}" in text,
            "pressure json carries the cpu level": report.get("pressure", {}).get("cpu_level")
            in {"none", "elevated", "severe"},
        }
    finally:
        child.terminate()
        child.wait(timeout=5)
    print(json.dumps(checks))
    return 0 if all(checks.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
