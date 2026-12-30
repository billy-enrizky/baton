#!/usr/bin/env python3
"""Prove retries, scheduled runs, and automatic resumes never request a
predicted next prompt.

Zero-cost: a fake `codex app-server` fails the first `FAIL_ONCE` turn, succeeds
on its retry, and answers `thread/sample`; the real TUI drives the retry and a
real `baton serve` scheduler drives the scheduled turn and the automatic
resume.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = Path(os.environ["BATON_SUGGEST_LOG"])


def send(value):
    print(json.dumps(value), flush=True)


def record(entry):
    with log.open("a") as handle:
        handle.write(json.dumps(entry) + "\n")


turn = 0
fail_once_used = False
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method:
        record({"method": method, "params": params})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "gate-codex", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn += 1
        turn_id = f"turn-{turn}"
        raw = json.dumps(params)
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        if "FAIL_ONCE" in raw and not fail_once_used:
            fail_once_used = True
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "gate-codex", "turn": {"id": turn_id, "status": "failed", "error": {"message": "model exploded"}, "items": []}}})
        else:
            text = "RETRY_DONE" if "FAIL_ONCE" in raw else "CODEX_DONE"
            send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "gate-codex", "turnId": turn_id, "itemId": "m", "delta": text}})
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "gate-codex", "turn": {"id": turn_id, "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": text}]}}})
    elif method == "thread/sample":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sourceTurnId": params.get("expectedTurnId"), "responseId": "sample", "text": "add tests for subtract", "inputTokens": 1, "cachedInputTokens": 0, "outputTokens": 1}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def record_entries(log_path: Path) -> list[dict]:
    if not log_path.exists():
        return []
    entries = []
    for line in log_path.read_text().splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entries.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return entries


def wait_for_entries(log_path: Path, method: str, count: int, timeout: float) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if sum(1 for entry in record_entries(log_path) if entry.get("method") == method) >= count:
            return True
        time.sleep(0.1)
    return False


def start_tui(binary, env, project, width, height):
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(binary), [str(binary), "--mode", "single"], env)
    set_size(master, width, height)
    return pid, master


def stop_tui(pid, master, transcript):
    try:
        os.write(master, b"\x03")
        pump(master, 0.3, transcript)
        os.write(master, b"\x03")
    except OSError:
        pass
    reap(pid, 5)


def run_retry_leg(root: Path, binary: Path, width: int, height: int):
    name = "retry"
    home = root / f"home-{name}"
    project = root / f"project-{name}"
    bin_dir = root / f"bin-{name}"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    log_path = root / f"{name}.jsonl"
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "promptSuggestions": True}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_SUGGEST_LOG=str(log_path),
    )
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    pid, master = start_tui(binary, env, project, width, height)
    try:
        checks.append(
            (
                f"{name}: composer",
                wait_for_screen(master, "Ask anything", 20, transcript, width, height),
            )
        )
        os.write(master, b"FAIL_ONCE\r")
        checks.append(
            (
                f"{name}: failed turn reaches the screen",
                wait_for_screen(
                    master, "turn failed: model exploded", 20, transcript, width, height
                ),
            )
        )
        os.write(master, b"/retry\r")
        checks.append(
            (
                f"{name}: retry picker opens",
                wait_for_screen(master, "Retry one turn:", 10, transcript, width, height),
            )
        )
        # The Enter that opened the picker arms the view-transition guard.
        # A different key disarms it before confirming the selected turn.
        os.write(master, b"\x1b[B\x1b[A\r")
        checks.append(
            (
                f"{name}: retry succeeds",
                wait_for_screen(master, "RETRY_DONE", 20, transcript, width, height),
            )
        )
        time.sleep(0.8)
        pump(master, 0.2, transcript)
        samples = [
            entry for entry in record_entries(log_path) if entry.get("method") == "thread/sample"
        ]
        checks.append(
            (
                f"{name}: retry requests no prompt sample",
                len(samples) == 0,
            )
        )
        checks.append(
            (
                f"{name}: retry offers no prompt suggestion",
                "add tests for subtract" not in screen_text(transcript, width, height),
            )
        )
        os.write(master, b"add subtract()\r")
        checks.append(
            (
                f"{name}: a fresh human turn still requests a sample and offers it",
                wait_for_screen(
                    master, "add tests for subtract", 20, transcript, width, height
                ),
            )
        )
        samples = [
            entry for entry in record_entries(log_path) if entry.get("method") == "thread/sample"
        ]
        checks.append(
            (
                f"{name}: exactly one human-turn sample",
                len(samples) == 1,
            )
        )
        (root / f"screen-{name}.txt").write_text(
            screen_text(transcript, width, height) + "\n"
        )
    finally:
        stop_tui(pid, master, transcript)
    return checks


def run_scheduled_leg(root: Path, binary: Path):
    name = "scheduled"
    home = root / f"home-{name}"
    project = root / f"project-{name}"
    bin_dir = root / f"bin-{name}"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    log_path = root / f"{name}.jsonl"
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "promptSuggestions": True}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_SUGGEST_LOG=str(log_path),
    )
    checks: list[tuple[str, bool]] = []
    new = subprocess.run(
        [str(binary), "new", "--provider", "codex"],
        cwd=project,
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
    )
    checks.append((f"{name}: thread created", new.returncode == 0))
    schedule = subprocess.run(
        [
            str(binary),
            "schedule",
            "add",
            "--cron",
            "* * * * *",
            "--prompt",
            "scheduled prompt",
        ],
        cwd=project,
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
    )
    checks.append((f"{name}: schedule created", schedule.returncode == 0))
    database = home / "baton.sqlite"
    due = (datetime.now(timezone.utc) - timedelta(seconds=30)).isoformat(
        timespec="milliseconds"
    ).replace("+00:00", "Z")
    connection = sqlite3.connect(database)
    try:
        connection.execute("UPDATE schedules SET next_run_at = ?", (due,))
        connection.commit()
    finally:
        connection.close()
    socket_path = root / f"{name}.sock"
    stderr_path = root / f"{name}.stderr"
    with stderr_path.open("w") as stderr:
        server = subprocess.Popen(
            [str(binary), "serve", "--socket", str(socket_path)],
            cwd=project,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=stderr,
        )
        try:
            fired = wait_for_entries(log_path, "turn/start", 1, 25)
            checks.append((f"{name}: due schedule starts a codex turn", fired))
            time.sleep(2.0)
            samples = [
                entry
                for entry in record_entries(log_path)
                if entry.get("method") == "thread/sample"
            ]
            checks.append(
                (
                    f"{name}: scheduled turn requests no prompt sample",
                    len(samples) == 0,
                )
            )
            connection = sqlite3.connect(database)
            try:
                statuses = [
                    row[0]
                    for row in connection.execute(
                        "SELECT status FROM schedule_runs ORDER BY created_at"
                    ).fetchall()
                ]
            finally:
                connection.close()
            checks.append(
                (
                    f"{name}: schedule run recorded as submitted",
                    "submitted" in statuses,
                )
            )
            checks.append(
                (
                    f"{name}: serve stayed alive through the tick",
                    server.poll() is None,
                )
            )
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=5)
    (root / f"{name}-stderr.txt").write_text(stderr_path.read_text())
    return checks


def run_resume_leg(root: Path, binary: Path):
    name = "resume"
    home = root / f"home-{name}"
    project = root / f"project-{name}"
    bin_dir = root / f"bin-{name}"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    log_path = root / f"{name}.jsonl"
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "promptSuggestions": True}) + "\n"
    )
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_SUGGEST_LOG=str(log_path),
    )
    checks: list[tuple[str, bool]] = []
    new = subprocess.run(
        [str(binary), "new", "--provider", "codex"],
        cwd=project,
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
    )
    checks.append((f"{name}: thread created", new.returncode == 0))
    database = home / "baton.sqlite"
    connection = sqlite3.connect(database)
    try:
        row = connection.execute(
            "SELECT id, current_provider FROM threads ORDER BY created_at DESC LIMIT 1"
        ).fetchone()
    finally:
        connection.close()
    thread_id = row[0] if row else None
    provider = row[1] if row else None
    checks.append((f"{name}: thread is bound to codex", provider == "codex"))
    due = int(time.time()) - 30
    created = datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace(
        "+00:00", "Z"
    )
    if thread_id is not None:
        connection = sqlite3.connect(database)
        try:
            connection.execute(
                "INSERT OR REPLACE INTO pending_resumes "
                "(thread_id, turn, provider, prompt, due_at, reset_stamp, created_at) "
                "VALUES (?, ?, ?, ?, ?, ?, ?)",
                (thread_id, 1, "codex", "resume prompt", due, 1, created),
            )
            connection.commit()
        finally:
            connection.close()
    socket_path = root / f"{name}.sock"
    stderr_path = root / f"{name}.stderr"
    with stderr_path.open("w") as stderr:
        server = subprocess.Popen(
            [str(binary), "serve", "--socket", str(socket_path)],
            cwd=project,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=stderr,
        )
        try:
            fired = wait_for_entries(log_path, "turn/start", 1, 25)
            checks.append((f"{name}: due resume starts a codex turn", fired))
            time.sleep(2.0)
            entries = record_entries(log_path)
            starts = [
                entry for entry in entries if entry.get("method") == "turn/start"
            ]
            checks.append(
                (
                    f"{name}: due resume carries the stored prompt",
                    any(
                        "resume prompt" in json.dumps(entry.get("params") or {})
                        for entry in starts
                    ),
                )
            )
            samples = [
                entry for entry in entries if entry.get("method") == "thread/sample"
            ]
            checks.append(
                (
                    f"{name}: resumed turn requests no prompt sample",
                    len(samples) == 0,
                )
            )
            connection = sqlite3.connect(database)
            try:
                pending = connection.execute(
                    "SELECT COUNT(*) FROM pending_resumes"
                ).fetchone()[0]
            finally:
                connection.close()
            checks.append((f"{name}: pending resume cleared", pending == 0))
            checks.append(
                (
                    f"{name}: serve stayed alive through the resume tick",
                    server.poll() is None,
                )
            )
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=5)
    (root / f"{name}-stderr.txt").write_text(stderr_path.read_text())
    return checks


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-prompt-suggestion-gates-"))
    evidence = (
        Path(args.evidence_dir)
        / f"prompt-suggestion-gates-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    checks.extend(run_retry_leg(root, binary, args.width, args.height))
    checks.extend(run_scheduled_leg(root, binary))
    checks.extend(run_resume_leg(root, binary))
    for pattern in ("screen-*.txt", "*-stderr.txt", "*.jsonl"):
        for path in root.glob(pattern):
            (evidence / path.name).write_text(path.read_text())
    result = {
        "passed": all(ok for _, ok in checks),
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for name, ok in checks:
        print(("PASS" if ok else "FAIL"), name)
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
