#!/usr/bin/env python3
"""Prove a real TUI follow-up keeps the prior answer and does new work.

The first prompt creates first.txt through an orchestration run. The second
prompt asks for second.txt and tells the planner to name the file the previous
run created in its plan summary. The probe reads the durable runs and worker
worktrees, so it checks the context and the new work without parsing prose.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, read_available, reap, set_size, wait_for  # noqa: E402

DEFAULT_MODEL = "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017"
PROMPT_ONE = (
    "Create a file named first.txt containing exactly one and nothing else. "
    "Do not modify any other file."
)
PROMPT_TWO = (
    "Continue from the previous run's report. Create a file named second.txt "
    "containing exactly two and nothing else. Do not modify the first file. "
    "In your plan summary, name the file the previous run created."
)


def roles(review: bool, model: str) -> dict:
    return {
        "schema_version": 1,
        "review": review,
        "roles": {
            role: {"provider": "codex", "model": model}
            for role in ("orchestrator", "planner", "implementor", "reviewer")
        },
    }


def query(db: Path, sql: str) -> list[tuple]:
    connection = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=1)
    try:
        return connection.execute(sql).fetchall()
    finally:
        connection.close()


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    master: int,
    needle: str,
    timeout: float,
    transcript: bytearray,
    width: int,
    height: int,
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.1)
    return False


def close_report(
    master: int, transcript: bytearray, width: int, height: int
) -> bool:
    for key in (b"q", b"\x1b", b"q", b"\x1b"):
        text = screen_text(transcript, width, height)
        if "Ask anything" in text and "esc closes" not in text:
            return True
        os.write(master, key)
        pump(master, 1.0, transcript)
    text = screen_text(transcript, width, height)
    return "Ask anything" in text and "esc closes" not in text


def submit(
    master: int,
    prompt: str,
    transcript: bytearray,
    width: int,
    height: int,
    db: Path,
    timeout: float,
) -> bool:
    if not close_report(master, transcript, width, height):
        return False
    before = len(query(db, "SELECT id FROM orchestration_runs"))
    os.write(master, f"{prompt}\r".encode())
    # The run row is created only after planning returns, so the wait must
    # cover a slow real coordinator turn.
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.2, transcript)
        if len(query(db, "SELECT id FROM orchestration_runs")) > before:
            return True
    # The composer may still hold the text if Enter was missed. Press Enter
    # once more; never retype the prompt, which could leak into an open report.
    os.write(master, b"\r")
    deadline = time.time() + min(timeout, 60)
    while time.time() < deadline:
        pump(master, 0.2, transcript)
        if len(query(db, "SELECT id FROM orchestration_runs")) > before:
            return True
    return False


def wait_for_settled_runs(db: Path, count: int, timeout: float) -> list[tuple]:
    terminal = {"completed", "partial", "failed", "cancelled", "needs_review", "needs_input"}
    deadline = time.time() + timeout
    last: list[tuple] = []
    while time.time() < deadline:
        try:
            last = query(
                db,
                "SELECT id, status, summary, plan_json FROM orchestration_runs "
                "ORDER BY rowid",
            )
            ids = {row[0] for row in last}
            if (
                len(ids) >= count
                and all(row[1] in terminal for row in last[:count])
            ):
                return last
        except sqlite3.Error:
            pass
        time.sleep(0.5)
    raise RuntimeError(f"runs did not settle: {last}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--model", default=DEFAULT_MODEL)
    parser.add_argument("--key-env", default="CODEX_CUSTOM_API_KEY")
    parser.add_argument("--review", action="store_true", help="run the reviewer on each worker")
    parser.add_argument("--timeout", type=float, default=240.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    if not os.environ.get(args.key_env):
        print(f"{args.key_env} is not set", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-followup-"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir()
    repo.mkdir()
    (home / "roles.json").write_text(json.dumps(roles(args.review, args.model)))
    git = lambda *items: subprocess.run(
        ["git", "-C", str(repo), *items], check=True, capture_output=True, text=True
    )
    git("init", "-q")
    git("config", "user.email", "test@test")
    git("config", "user.name", "test")
    (repo / "base.txt").write_text("base\n")
    git("add", ".")
    git("commit", "-q", "-m", "init")

    evidence = Path(args.evidence_dir) / f"orchestrate-followup-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    db = home / "baton.sqlite"
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(str(binary), [str(binary), "--yolo"], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    result: dict = {"passed": False, "evidence": str(evidence)}
    try:
        if not wait_for(master, "Ask anything", 30, transcript):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 5.0, transcript)
        if not submit(
            master, PROMPT_ONE, transcript, args.width, args.height, db, args.timeout
        ):
            raise RuntimeError("the first prompt never started an orchestration")
        wait_for_settled_runs(db, 1, args.timeout)
        if not wait_for_screen(
            master, "esc closes", 60, transcript, args.width, args.height
        ):
            raise RuntimeError("the first run never reached the report UI")
        pump(master, 1.0, transcript)
        if not close_report(master, transcript, args.width, args.height):
            raise RuntimeError("the run report did not close")
        if not submit(
            master, PROMPT_TWO, transcript, args.width, args.height, db, args.timeout
        ):
            raise RuntimeError("the second prompt never started an orchestration")
        runs = wait_for_settled_runs(db, 2, args.timeout)
        if not wait_for_screen(
            master, "esc closes", 60, transcript, args.width, args.height
        ):
            raise RuntimeError("the second run never reached the report UI")
        pump(master, 1.0, transcript)
        close_report(master, transcript, args.width, args.height)

        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        screen_text = "\n".join(screen.lines())
        (evidence / "screen.txt").write_text(screen_text + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

        tasks = query(
            db,
            "SELECT run_id, worktree_path, status, commit_sha, review_status "
            "FROM orchestration_tasks ORDER BY rowid",
        )
        files: dict[str, str] = {}
        for run_id, worktree, _status, _commit, _review in tasks:
            if not worktree:
                continue
            for name in ("first.txt", "second.txt"):
                path = Path(worktree) / name
                if path.is_file():
                    files[f"{run_id}:{name}"] = path.read_text().strip()
        plan_two = json.loads(runs[1][3] or "{}")
        plan_two_summary = (plan_two.get("summary") or "").lower()
        summary_one = (runs[0][2] or "").lower()
        summary_two = (runs[1][2] or "").lower()
        review_states = [
            row[4] for row in tasks if row[0] in {runs[0][0], runs[1][0]} and row[2] == "completed"
        ]
        checks = {
            "two_runs": len(runs) >= 2
            and all(row[1] == "completed" for row in runs[:2]),
            "reviewer_ran": (not args.review)
            or (
                len(review_states) >= 2
                and all(state == "approve" for state in review_states)
            ),
            "first_summary": "first.txt" in summary_one,
            "second_summary": "second.txt" in summary_two,
            "second_plan_names_first": "first.txt" in plan_two_summary,
            "first_worktree_file": files.get(f"{runs[0][0]}:first.txt") == "one",
            "second_worktree_file": files.get(f"{runs[1][0]}:second.txt") == "two",
            "second_run_has_worker": any(
                row[0] == runs[1][0] and row[2] == "completed" for row in tasks
            ),
        }
        result.update(
            {
                "runs": [
                    {"id": row[0], "status": row[1], "summary": row[2]} for row in runs
                ],
                "plan_two_summary": plan_two.get("summary"),
                "review_states": review_states,
                "task_rows": [
                    {
                        "run_id": row[0],
                        "worktree": row[1],
                        "status": row[2],
                        "commit": row[3],
                        "review": row[4],
                    }
                    for row in tasks
                ],
                "files": files,
                "checks": checks,
                "passed": all(checks.values()),
            }
        )
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 10)
        result["exit_code"] = exit_code
        result["passed"] = result["passed"] and exit_code == 0
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result["error"] = str(error)
    finally:
        try:
            os.write(master, b"/quit\r")
        except OSError:
            pass
        try:
            os.close(master)
        except OSError:
            pass
        if exit_code is None:
            try:
                exit_code = reap(pid, 10)
            except Exception:  # noqa: BLE001 - best-effort cleanup
                pass
            result["exit_code"] = exit_code
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        failure_screen = Screen(args.width, args.height)
        failure_screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen.txt").write_text("\n".join(failure_screen.lines()) + "\n")
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        shutil.rmtree(root, ignore_errors=True)
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
