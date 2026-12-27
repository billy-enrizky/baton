#!/usr/bin/env python3
"""Prove MCP and CLI status expose failure class, usage reset, and wait semantics.

Seeds isolated threads with failed, completed, and running turns, then drives
real `baton mcp --read-only` and `baton status`. The probe checks provider
reset parsing, pinned and active profile cooldown fallback, null fields for
non-usage failures and completed turns, the missing-thread error wording, and
that a timed-out wait never promises a background wake.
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
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from mcp_probe import Rpc  # noqa: E402
from tui_probe import binary_identity  # noqa: E402

PROVIDER = "codex"
PARSED_RESET = "2030-01-02T03:04:05.000Z"
PERSONAL_COOLDOWN = "2030-01-02T03:04:05.000Z"
WORK_COOLDOWN = "2031-02-03T04:05:06.000Z"

CONFIG = {
    "profiles": {
        "codex": {
            "personal": {"mode": "subscription"},
            "work": {"mode": "subscription"},
        }
    },
    "activeProfiles": {"codex": "personal"},
    "defaultModels": {
        "codex/personal": "personal-model",
        "codex/work": "work-model",
    },
}

THREADS = {
    "parsed": ("parsed reset", "work"),
    "cooldown": ("cooldown fallback", "work"),
    "active": ("active fallback", None),
    "transport": ("transport failure", "work"),
    "completed": ("completed turn", "work"),
    "wait": ("wait timeout", None),
}


def insert_turn(
    connection: sqlite3.Connection,
    thread_id: str,
    turn: int,
    phase: str,
    error: str | None,
) -> None:
    started = f"2026-12-27T00:{turn:02d}:00.000Z"
    ended = None if phase == "running" else f"2026-12-27T00:{turn:02d}:05.000Z"
    connection.execute(
        "INSERT INTO turns (thread_id, turn, provider, model, profile, phase, error, "
        "provider_turn_id, started_at, ended_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            thread_id,
            turn,
            PROVIDER,
            "model-1",
            "work",
            phase,
            error,
            f"provider-turn-{turn}",
            started,
            ended,
        ),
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

    root = Path(tempfile.mkdtemp(prefix="baton-mcp-thread-status-"))
    home = root / "home"
    cwd = root / "project"
    home.mkdir()
    cwd.mkdir()
    evidence = Path(args.evidence_dir) / f"mcp-thread-status-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    values: dict[str, object] = {}
    error = None
    exit_code = None
    process = None
    try:
        (home / "config.json").write_text(json.dumps(CONFIG, indent=2) + "\n")
        env = os.environ.copy()
        env.update(BATON_HOME=str(home), BATON_TEST_NO_AUTO_IMPORT="1")
        for title, _ in THREADS.values():
            seed = subprocess.run(
                [str(binary), "-C", str(cwd), "new", "-p", PROVIDER, title],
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
        by_title = {thread["title"]: thread["thread_id"] for thread in json.loads(listed.stdout)}
        ids = {name: by_title[title] for name, (title, _) in THREADS.items()}

        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute("BEGIN")
        for profile, until in [("personal", PERSONAL_COOLDOWN), ("work", WORK_COOLDOWN)]:
            connection.execute(
                "INSERT OR REPLACE INTO profile_cooldowns (provider, profile, until, updated_at) "
                "VALUES (?, ?, ?, ?)",
                (PROVIDER, profile, until, "2026-12-27T00:00:00.000Z"),
            )
        for name, (_, profile) in THREADS.items():
            if profile is None:
                continue
            connection.execute(
                "INSERT OR REPLACE INTO thread_profiles (thread_id, provider, profile, updated_at) "
                "VALUES (?, ?, ?, ?)",
                (ids[name], PROVIDER, profile, "2026-12-27T00:00:00.000Z"),
            )
        insert_turn(
            connection,
            ids["parsed"],
            1,
            "failed",
            "usage limit reached; resets at 2030-01-02T03:04:05Z",
        )
        insert_turn(connection, ids["cooldown"], 1, "failed", "usage limit reached")
        insert_turn(connection, ids["active"], 1, "failed", "usage limit reached")
        insert_turn(connection, ids["transport"], 1, "failed", "request timed out")
        insert_turn(connection, ids["completed"], 1, "completed", None)
        insert_turn(connection, ids["wait"], 1, "running", None)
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
        rpc.call("initialize", {"protocolVersion": "2025-06-18"})
        descriptors = {tool["name"]: tool for tool in rpc.call("tools/list")["result"]["tools"]}

        def status(thread_id: str) -> tuple[bool, dict]:
            return rpc.tool("baton_status", {"thread": thread_id})

        parsed_error, parsed = status(ids["parsed"])
        checks["provider reset parsed from error"] = (
            not parsed_error
            and parsed.get("last_error_class") == "usage_limit"
            and parsed.get("usage_limit_reset_at") == PARSED_RESET
        )
        cooldown_error, cooldown = status(ids["cooldown"])
        checks["pinned profile cooldown is the reset fallback"] = (
            not cooldown_error
            and cooldown.get("last_error_class") == "usage_limit"
            and cooldown.get("usage_limit_reset_at") == WORK_COOLDOWN
        )
        active_error, active = status(ids["active"])
        checks["active profile cooldown is the unpinned reset fallback"] = (
            not active_error
            and active.get("last_error_class") == "usage_limit"
            and active.get("usage_limit_reset_at") == PERSONAL_COOLDOWN
        )
        transport_error, transport = status(ids["transport"])
        checks["transport failure has no reset"] = (
            not transport_error
            and transport.get("last_error_class") == "transport_error"
            and transport.get("usage_limit_reset_at") is None
        )
        completed_error, completed = status(ids["completed"])
        checks["completed turn has null failure fields"] = (
            not completed_error
            and completed.get("last_error_class") is None
            and completed.get("usage_limit_reset_at") is None
        )

        listed_error, listed_threads = rpc.tool("baton_threads", {"all": True})
        listed_rows = {
            row["thread_id"]: row for row in listed_threads.get("threads", [])
        } if not listed_error else {}
        listed_row = listed_rows.get(ids["cooldown"], {})
        checks["baton_threads carries the same failure fields"] = (
            listed_row.get("last_error_class") == "usage_limit"
            and listed_row.get("usage_limit_reset_at") == WORK_COOLDOWN
        )

        settled_error, settled = rpc.tool(
            "baton_wait", {"thread": ids["completed"], "timeout_seconds": 0.2}
        )
        checks["terminal wait settles without wake fields"] = (
            not settled_error
            and settled.get("settled") is True
            and settled.get("timed_out") is False
            and "next" not in settled
            and "wake" not in settled
            and settled.get("status", {}).get("last_error_class") is None
            and settled.get("status", {}).get("usage_limit_reset_at") is None
        )
        timed_error, timed = rpc.tool(
            "baton_wait", {"thread": ids["wait"], "timeout_seconds": 0.25}
        )
        checks["running wait times out without wake fields"] = (
            not timed_error
            and timed.get("settled") is False
            and timed.get("timed_out") is True
            and int(timed.get("waited_ms", 0)) >= 200
            and "next" not in timed
            and "wake" not in timed
            and timed.get("status", {}).get("latest_turn", {}).get("phase") == "running"
            and timed.get("status", {}).get("last_error_class") is None
            and timed.get("status", {}).get("usage_limit_reset_at") is None
        )

        missing_error, missing = rpc.tool("baton_status", {"thread": "thread:missing"})
        checks["missing thread uses exact wording"] = bool(
            missing_error and missing.get("error") == "Thread thread:missing was not found."
        )
        checks["baton_status description names failure fields"] = all(
            term in descriptors["baton_status"]["description"]
            for term in ("error class", "usage-limit reset")
        )
        checks["baton_wait description says poll and retry after restart"] = all(
            term in descriptors["baton_wait"]["description"]
            for term in (
                "polls inside the call",
                "never registers a background wake",
                "must be retried after a restart",
            )
        )

        cli_json = subprocess.run(
            [str(binary), "status", ids["parsed"], "--json"],
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        cli_payload = json.loads(cli_json.stdout) if cli_json.returncode == 0 else {}
        checks["CLI JSON carries failure fields"] = (
            cli_json.returncode == 0
            and cli_payload.get("last_error_class") == "usage_limit"
            and cli_payload.get("usage_limit_reset_at") == PARSED_RESET
        )
        cli_text = subprocess.run(
            [str(binary), "status", ids["parsed"]],
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        checks["CLI text names failure class and reset"] = (
            cli_text.returncode == 0
            and "error class: usage_limit" in cli_text.stdout
            and f"usage limit resets: {PARSED_RESET}" in cli_text.stdout
        )
        cli_completed = subprocess.run(
            [str(binary), "status", ids["completed"]],
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        checks["CLI text hides failure fields on a completed turn"] = (
            cli_completed.returncode == 0
            and "error class:" not in cli_completed.stdout
            and "usage limit resets:" not in cli_completed.stdout
        )

        values.update(
            {
                "threads": ids,
                "parsed": parsed,
                "cooldown": cooldown,
                "active": active,
                "transport": transport,
                "completed": completed,
                "listed_row": listed_row,
                "settled_wait": settled,
                "timed_out_wait": timed,
                "missing": missing,
                "cli_json": cli_payload,
                "cli_text": cli_text.stdout,
                "descriptions": {
                    "baton_status": descriptors["baton_status"]["description"],
                    "baton_wait": descriptors["baton_wait"]["description"],
                },
            }
        )
        process.stdin.close()
        exit_code = process.wait(timeout=15)
        stderr = process.stderr.read()
        checks["mcp exits cleanly"] = exit_code == 0 and not stderr.strip()
        (evidence / "values.json").write_text(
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
    (Path(args.evidence_dir) / "mcp-thread-status-latest.path").write_text(str(evidence))
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
