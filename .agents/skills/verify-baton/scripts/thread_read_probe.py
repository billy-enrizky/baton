#!/usr/bin/env python3
"""Prove baton_messages pages a thread's stored history over real MCP stdio.

Seeds an isolated store with two threads: a five-message thread with a fresh
live reply, and a thread holding the summary pair a stored compaction leaves.
It starts `baton mcp --read-only` over newline JSON-RPC, pages `baton_messages`
with before cursors, proves live appears only on the newest page, checks the
compacted transcript is readable, refuses a bad cursor, and verifies the tool
description and initialize instructions name paging.
"""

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
from mcp_probe import Rpc  # noqa: E402
from tui_probe import binary_identity  # noqa: E402

MESSAGES = [
    ("user", "plan the migration"),
    ("assistant", "checkpoint taken"),
    ("user", "migration resumed"),
    ("user", "check the rollback"),
    ("assistant", "rollback verified"),
]
COMPACTED_MESSAGES = [
    ("user", "compact"),
    ("assistant", "migration summary"),
    ("user", "check status"),
    ("assistant", "status ok"),
]


def insert_messages(
    connection: sqlite3.Connection,
    thread_id: str,
    messages: list[tuple[str, str]],
    start_turn: int = 1,
) -> None:
    for index, (role, text) in enumerate(messages):
        turn = start_turn + index // 2
        connection.execute(
            "INSERT INTO messages (thread_id, turn, role, provider, model, text, created_at) "
            "VALUES (?, ?, ?, NULL, NULL, ?, ?)",
            (thread_id, turn, role, text, f"2026-01-01T00:00:{turn:02d}.000Z"),
        )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-thread-read-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence = Path(args.evidence_dir) / f"thread-read-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    values: dict[str, object] = {}
    error = None
    exit_code = None
    process = None
    try:
        env = os.environ.copy()
        env.update(BATON_HOME=str(home), BATON_TEST_NO_AUTO_IMPORT="1")
        for title in ("compacted thread", "thread read probe"):
            seed = subprocess.run(
                [str(binary), "-C", str(cwd), "new", title],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if seed.returncode != 0:
                raise RuntimeError(seed.stderr.strip() or f"baton new failed for {title}")
        listed = subprocess.run(
            [str(binary), "-C", str(cwd), "threads", "--json"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if listed.returncode != 0:
            raise RuntimeError(listed.stderr.strip() or "baton threads failed")
        threads = json.loads(listed.stdout)
        by_title = {thread["title"]: thread["thread_id"] for thread in threads}
        if len(by_title) != 2:
            raise RuntimeError("baton new did not create both probe threads")
        thread_id = by_title["thread read probe"]
        compacted_thread_id = by_title["compacted thread"]

        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute("BEGIN")
        insert_messages(connection, thread_id, MESSAGES)
        insert_messages(connection, compacted_thread_id, COMPACTED_MESSAGES, 2)
        live_at = datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace(
            "+00:00", "Z"
        )
        connection.execute(
            "INSERT INTO live_replies (thread_id, text, updated_at) VALUES (?, ?, ?)",
            (thread_id, "partial answer", live_at),
        )
        connection.commit()
        connection.close()

        process = subprocess.Popen(
            [str(binary), "mcp", "--read-only"],
            cwd=cwd,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        rpc = Rpc(process)
        initialized = rpc.call("initialize", {"protocolVersion": "2025-06-18"})
        instructions = initialized["result"].get("instructions", "")
        tools = rpc.call("tools/list")["result"]["tools"]
        descriptor = next(tool for tool in tools if tool["name"] == "baton_messages")
        before_schema = descriptor["inputSchema"]["properties"].get("before", {})

        page1_error, page1 = rpc.tool(
            "baton_messages", {"thread": thread_id, "limit": 2}
        )
        checks["newest page"] = not page1_error and [
            row["text"] for row in page1["messages"]
        ] == ["check the rollback", "rollback verified"]
        checks["newest page has more"] = page1.get("has_more") is True
        cursor = page1.get("next_before")
        checks["newest cursor is the oldest row id"] = (
            cursor is not None and page1["messages"][0]["id"] == cursor
        )
        checks["newest page carries the live reply"] = (
            not page1_error
            and page1.get("live", {}).get("text") == "partial answer"
            and page1.get("live", {}).get("streaming") is True
        )

        page2_error, page2 = rpc.tool(
            "baton_messages", {"thread": thread_id, "limit": 2, "before": cursor}
        )
        checks["older page"] = not page2_error and [
            row["text"] for row in page2["messages"]
        ] == ["checkpoint taken", "migration resumed"]
        checks["older page has more"] = page2.get("has_more") is True
        checks["older page keeps the live reply off"] = page2.get("live") is None
        cursor2 = page2.get("next_before")
        checks["second cursor is the oldest row id"] = (
            cursor2 is not None and page2["messages"][0]["id"] == cursor2
        )

        page3_error, page3 = rpc.tool(
            "baton_messages", {"thread": thread_id, "limit": 2, "before": cursor2}
        )
        checks["oldest page"] = not page3_error and [
            row["text"] for row in page3["messages"]
        ] == ["plan the migration"]
        checks["oldest page ends"] = page3.get("has_more") is False and page3.get(
            "next_before"
        ) is None

        collected = page1["messages"] + page2["messages"] + page3["messages"]
        ordered = sorted(collected, key=lambda row: row["id"])
        checks["paging returns every row once"] = [
            row["text"] for row in ordered
        ] == [text for _, text in MESSAGES] and len(
            {row["id"] for row in collected}
        ) == len(MESSAGES)

        compacted_page1_error, compacted_page1 = rpc.tool(
            "baton_messages", {"thread": compacted_thread_id, "limit": 2}
        )
        checks["compacted newest page"] = not compacted_page1_error and [
            row["text"] for row in compacted_page1["messages"]
        ] == ["check status", "status ok"]
        checks["compacted newest page has more"] = (
            compacted_page1.get("has_more") is True
        )
        checks["compacted newest page has no live reply"] = (
            compacted_page1.get("live") is None
        )
        compacted_cursor = compacted_page1.get("next_before")
        compacted_page2_error, compacted_page2 = rpc.tool(
            "baton_messages",
            {
                "thread": compacted_thread_id,
                "limit": 2,
                "before": compacted_cursor,
            },
        )
        checks["compacted summary page"] = not compacted_page2_error and [
            row["text"] for row in compacted_page2["messages"]
        ] == ["compact", "migration summary"]
        checks["compacted summary ends"] = (
            compacted_page2.get("has_more") is False
            and compacted_page2.get("next_before") is None
            and compacted_page2.get("live") is None
        )

        default_error, default_page = rpc.tool("baton_messages", {"limit": 1})
        checks["thread defaults to the newest thread"] = (
            not default_error and default_page.get("thread_id") == threads[0]["thread_id"]
        )

        for label, bad_value in [("zero", 0), ("negative", -3), ("string", "3")]:
            bad_error, bad = rpc.tool("baton_messages", {"before": bad_value})
            checks[f"bad cursor {label} refused"] = bool(
                bad_error and "positive message id" in json.dumps(bad)
            )
        checks["schema exposes before"] = (
            before_schema.get("type") == "integer"
            and before_schema.get("minimum") == 1
        )
        checks["description names paging"] = all(
            term in descriptor["description"]
            for term in ("before=", "earlier stored history", "transcript")
        )
        checks["instructions name paging"] = "before=<oldest message id>" in instructions

        values.update(
            {
                "thread_id": thread_id,
                "compacted_thread_id": compacted_thread_id,
                "pages": [
                    [row["text"] for row in page1["messages"]],
                    [row["text"] for row in page2["messages"]],
                    [row["text"] for row in page3["messages"]],
                ],
                "compacted_pages": [
                    [row["text"] for row in compacted_page1["messages"]],
                    [row["text"] for row in compacted_page2["messages"]],
                ],
                "cursors": [cursor, cursor2],
                "live": page1.get("live"),
                "instructions_sample": instructions[:400],
            }
        )
        process.stdin.close()
        exit_code = process.wait(timeout=15)
        checks["mcp exits cleanly"] = exit_code == 0
        (evidence / "pages.json").write_text(
            json.dumps(values, ensure_ascii=False, indent=2) + "\n"
        )
    except Exception as failure:
        error = str(failure)
    finally:
        if process is not None and process.poll() is None:
            try:
                if process.stdin is not None:
                    process.stdin.close()
            except OSError:
                pass
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        shutil.rmtree(root, ignore_errors=True)

    passed = error is None and bool(checks) and all(checks.values())
    summary = {
        "passed": passed,
        "checks": checks,
        "values": values,
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
        "binary": binary_identity(binary),
    }
    (evidence / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    )
    (Path(args.evidence_dir) / "thread-read-latest.path").write_text(str(evidence))
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
