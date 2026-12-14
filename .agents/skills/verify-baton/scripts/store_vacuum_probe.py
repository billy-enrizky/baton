#!/usr/bin/env python3
"""Prove a fresh store enables incremental auto-vacuum and a rewind shrinks it."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import binary_identity  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-store-vacuum-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    evidence = Path(args.evidence_dir) / f"store-vacuum-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    values: dict[str, object] = {}
    error = None
    try:
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
        subprocess.run(
            ["git", "config", "user.email", "probe@example.com"],
            cwd=project,
            check=True,
        )
        subprocess.run(
            ["git", "config", "user.name", "probe"], cwd=project, check=True
        )
        (project / "README.md").write_text("store vacuum probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
        project = project.resolve()
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        created = subprocess.run(
            [str(binary), "new", "-C", str(project), "vacuum probe"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if created.returncode != 0:
            raise RuntimeError(created.stderr.strip() or "baton new failed")
        listed = subprocess.run(
            [str(binary), "threads", "-C", str(project), "--json"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        thread_id = json.loads(listed.stdout)[0]["thread_id"]
        database = home / "baton.sqlite"
        now = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
        connection = sqlite3.connect(database)
        values["auto_vacuum"] = connection.execute("PRAGMA auto_vacuum").fetchone()[0]
        connection.execute("BEGIN")
        big = "x" * (32 * 1024)
        for turn in range(1, 21):
            connection.execute(
                "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, ?, 'assistant', NULL, NULL, ?, ?)",
                (thread_id, turn, big, now),
            )
        connection.commit()
        connection.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        values["size_before"] = database.stat().st_size
        connection.close()

        rewound = subprocess.run(
            [str(binary), "rewind", "-t", thread_id, "--turn", "2", "--json"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if rewound.returncode != 0:
            raise RuntimeError(rewound.stderr.strip() or "baton rewind failed")
        rewound_json = json.loads(rewound.stdout)
        checks["rewind completed"] = rewound_json.get("thread_id") == thread_id
        connection = sqlite3.connect(database)
        values["freelist_count"] = connection.execute(
            "PRAGMA freelist_count"
        ).fetchone()[0]
        values["page_count"] = connection.execute("PRAGMA page_count").fetchone()[0]
        connection.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        connection.close()
        values["size_after"] = database.stat().st_size
        checks["auto_vacuum incremental"] = values["auto_vacuum"] == 2
        checks["freelist empty"] = values["freelist_count"] == 0
        checks["file shrank"] = values["size_after"] < values["size_before"]
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "checks": checks,
        "error": error,
        "values": values,
        "binary": binary_identity(binary),
        "passed": error is None and len(checks) == 4 and all(checks.values()),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "store-vacuum-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
