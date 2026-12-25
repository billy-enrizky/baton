#!/usr/bin/env python3
"""Prove baton search orders title hits by thread last update and keeps message-only order."""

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

    root = Path(tempfile.mkdtemp(prefix="baton-search-ranking-"))
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    evidence = Path(args.evidence_dir) / f"search-ranking-{int(time.time())}-{os.getpid()}"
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
        subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
        (project / "README.md").write_text("search ranking probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
        project = project.resolve()
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"

        titles = [
            "login alpha",
            "login beta",
            "login gamma",
            "unrelated delta",
            "unrelated epsilon",
        ]
        for title in titles:
            created = subprocess.run(
                [str(binary), "new", "-C", str(project), title],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if created.returncode != 0:
                raise RuntimeError(created.stderr.strip() or f"baton new failed for {title}")
        listed = subprocess.run(
            [str(binary), "threads", "-C", str(project), "--json"],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        by_title = {row["title"]: row["thread_id"] for row in json.loads(listed.stdout)}
        missing = [title for title in titles if title not in by_title]
        if missing:
            raise RuntimeError(f"missing created threads: {missing}")

        database = home / "baton.sqlite"
        connection = sqlite3.connect(database)
        connection.execute("BEGIN")
        # Title hit with an early message and the oldest thread update.
        connection.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'assistant', NULL, NULL, ?, ?)",
            (by_title["login alpha"], "nothing here", "2026-01-01T00:00:01.000Z"),
        )
        connection.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            ("2026-01-01T00:00:00.000Z", by_title["login alpha"]),
        )
        # Newer title-only thread: no messages, later update.
        connection.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            ("2026-01-02T00:00:00.000Z", by_title["login beta"]),
        )
        # Newest title hit with a message.
        connection.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'assistant', NULL, NULL, ?, ?)",
            (by_title["login gamma"], "login retry", "2026-01-05T00:00:01.000Z"),
        )
        connection.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            ("2026-01-05T00:00:00.000Z", by_title["login gamma"]),
        )
        # Message-only hits: the newer message id sits on the older thread update.
        connection.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'assistant', NULL, NULL, ?, ?)",
            (by_title["unrelated delta"], "login detail one", "2026-01-04T00:00:01.000Z"),
        )
        connection.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            ("2026-01-04T00:00:00.000Z", by_title["unrelated delta"]),
        )
        connection.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) VALUES (?, 1, 'assistant', NULL, NULL, ?, ?)",
            (by_title["unrelated epsilon"], "login detail two", "2026-01-03T00:00:01.000Z"),
        )
        connection.execute(
            "UPDATE threads SET updated_at = ? WHERE id = ?",
            ("2026-01-03T00:00:00.000Z", by_title["unrelated epsilon"]),
        )
        connection.commit()
        connection.close()

        found = subprocess.run(
            [str(binary), "search", "login", "--json"],
            cwd=str(project),
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if found.returncode != 0:
            raise RuntimeError(found.stderr.strip() or "baton search failed")
        (evidence / "search.json").write_text(found.stdout)
        results = json.loads(found.stdout)["results"]
        values["results"] = [
            {
                "thread_id": row["thread_id"],
                "title": row["title"],
                "kind": row["kind"],
                "message_id": row["message_id"],
            }
            for row in results
        ]
        checks["all five matches returned"] = len(results) == 5
        if len(results) == 5:
            checks["newest title match first"] = (
                results[0]["thread_id"] == by_title["login gamma"]
            )
            checks["title-only thread ranks by last update"] = (
                results[1]["thread_id"] == by_title["login beta"]
            )
            checks["older title message after title-only"] = (
                results[2]["thread_id"] == by_title["login alpha"]
            )
            checks["message-only hits keep message-id order"] = (
                results[3]["thread_id"] == by_title["unrelated epsilon"]
                and results[4]["thread_id"] == by_title["unrelated delta"]
            )
    except Exception as failure:
        error = str(failure)
    finally:
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "checks": checks,
        "values": values,
        "error": error,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    summary["passed"] = error is None and len(checks) == 5 and all(checks.values())
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "search-ranking-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
