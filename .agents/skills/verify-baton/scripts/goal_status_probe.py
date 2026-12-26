#!/usr/bin/env python3
"""Prove provider goal status frames in the real TUI.

A configured ACP agent reports every goal lifecycle status against one thread.
The probe checks the status-bar label, the stored status and frozen clock, the
`/status` and `/goal` views, and that a complete goal stops injecting while an
active goal resumes injection on the next turn. It spends no model tokens.
"""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

ACTIVE = re.compile(r"\|\s+goal \d+[smhd]\b")
PAUSED = re.compile(r"\|\s+goal paused \d+[smhd]\b")
BLOCKED = re.compile(r"\|\s+goal blocked (\d+[smhd])\b")
LIMITED = re.compile(r"\|\s+goal limited (\d+[smhd])\b")
GOAL_BADGE = re.compile(r"\|\s+goal\b")

FAKE_AGENT = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

control_path = os.environ["GOAL_CONTROL"]
ready_path = os.environ["GOAL_READY"]
prompts_path = os.environ["GOAL_PROMPTS"]
session_id = "goal-status-session"

prompts = 0


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": session_id, "update": value},
    })


def mark(path, value):
    temporary = path + ".tmp"
    with open(temporary, "w", encoding="utf-8") as handle:
        json.dump(value, handle)
    os.replace(temporary, path)


def read_control():
    try:
        with open(control_path, "r", encoding="utf-8") as handle:
            return json.load(handle)
    except (OSError, ValueError):
        return None


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {
                "sessionId": session_id,
                "modes": {"currentModeId": "default"},
                "configOptions": [],
            },
        })
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        prompts += 1
        with open(prompts_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps({"turn": prompts, "params": frame.get("params")}) + "\n")
        if prompts == 1:
            mark(ready_path, True)
            seen = -1
            while True:
                control = read_control()
                if control and control.get("generation", -1) != seen:
                    seen = control["generation"]
                    update({
                        "sessionUpdate": "goal_updated",
                        "goal_id": "goal-1",
                        "objective": control["objective"],
                        "status": control["status"],
                    })
                    mark(control["ack"], {"generation": seen})
                elif control and control.get("finish"):
                    break
                time.sleep(0.01)
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "turn one done"},
            })
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        elif prompts == 2:
            update({
                "sessionUpdate": "goal_updated",
                "goal_id": "goal-1",
                "objective": "ship it",
                "status": "active",
            })
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "second reply"},
            })
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
        else:
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "third reply"},
            })
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
'''


def status_row(text: str) -> str:
    rows = [line for line in text.splitlines() if line.strip()]
    return rows[-1] if rows else ""


def parse_instant(value: str) -> datetime:
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


class Session:
    def __init__(self, binary: Path, home: Path, repo: Path, width: int, height: int):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        self.screen = Screen(width, height)
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.screen_offset = 0
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.environ["BATON_HOME"] = str(home)
            os.environ["TERM"] = "xterm-256color"
            os.environ["NO_COLOR"] = "1"
            os.environ["BATON_TEST_NO_AUTO_IMPORT"] = "1"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", "goalstatus"],
                os.environ,
            )
        self.pid = pid
        self.master = master
        set_size(master, width, height)

    def text(self) -> str:
        if self.screen_offset < len(self.transcript):
            self.screen.feed(
                self.decoder.decode(bytes(self.transcript[self.screen_offset :]), final=False)
            )
            self.screen_offset = len(self.transcript)
        return "\n".join(self.screen.lines())

    def pump(self, seconds: float) -> str:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            time.sleep(0.01)
        return self.text()

    def wait_for(self, predicate, timeout: float, label: str) -> str:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            text = self.text()
            if predicate(text):
                return text
            time.sleep(0.02)
        raise AssertionError(f"timed out waiting for {label}; status row: {status_row(self.text())!r}\n{self.text()}")

    def send(self, line: str) -> None:
        os.write(self.master, line.encode() + b"\r")

    def quit(self) -> None:
        try:
            os.write(self.master, b"/quit\r")
        except OSError:
            pass
        try:
            reap(self.pid, 5)
        except Exception:
            pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-provider-status-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"goal-status-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("provider goal status probe\n")
    agent = home / "fake_goal_status_agent.py"
    agent.write_text(FAKE_AGENT)
    agent.chmod(0o755)
    control_path = root / "control.json"
    ready_path = root / "ready"
    prompts_path = root / "prompts.jsonl"
    ack_path = root / "ack.json"
    (home / "config.json").write_text(
        json.dumps(
            {
                "agents": {
                    "goalstatus": {
                        "command": sys.executable,
                        "args": [str(agent)],
                        "env": {
                            "GOAL_CONTROL": str(control_path),
                            "GOAL_READY": str(ready_path),
                            "GOAL_PROMPTS": str(prompts_path),
                            "NO_COLOR": "1",
                        },
                        "model": "fake-model",
                    }
                }
            }
        )
        + "\n"
    )

    subprocess.run(
        [str(binary), "doctor", "--json"],
        cwd=repo,
        env={**os.environ, "BATON_HOME": str(home)},
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )

    active_thread_id: str | None = None

    def thread_row() -> tuple[str | None, str | None, int, str | None, str | None] | None:
        if active_thread_id is None:
            return None
        try:
            connection = sqlite3.connect(home / "baton.sqlite")
            row = connection.execute(
                "SELECT goal, goal_status, goal_paused, goal_started_at, goal_paused_at "
                "FROM threads WHERE id = ?",
                (active_thread_id,),
            ).fetchone()
            connection.close()
            return row
        except sqlite3.Error:
            return None

    def thread_id() -> str | None:
        connection = sqlite3.connect(home / "baton.sqlite")
        row = connection.execute(
            "SELECT id FROM threads WHERE cwd IN (?, ?) ORDER BY created_at DESC LIMIT 1",
            (str(repo), os.path.realpath(str(repo))),
        ).fetchone()
        connection.close()
        return row[0] if row else None

    def phase() -> str | None:
        result = subprocess.run(
            [str(binary), "-C", str(repo), "status", "--json"],
            env={**os.environ, "BATON_HOME": str(home)},
            capture_output=True,
            text=True,
            timeout=5,
        )
        if result.returncode != 0:
            return None
        value = json.loads(result.stdout)
        return (value.get("latest_turn") or {}).get("phase")

    generation = 0

    def emit_status(
        provider_status: str,
        expected_db: str,
        expected_screen: re.Pattern[str] | None,
        expect_hidden: bool = False,
    ):
        nonlocal generation
        generation += 1
        payload = {
            "generation": generation,
            "objective": "ship it",
            "status": provider_status,
            "ack": str(ack_path),
            "finish": False,
        }
        temporary = control_path.with_suffix(".tmp")
        temporary.write_text(json.dumps(payload))
        temporary.replace(control_path)

        def acked(_text: str) -> bool:
            try:
                return json.loads(ack_path.read_text()).get("generation", 0) >= generation
            except (OSError, ValueError, AttributeError):
                return False

        session.wait_for(acked, args.timeout, f"{provider_status} frame acknowledgement")

        def stored(_text: str) -> bool:
            row = thread_row()
            return row is not None and row[1] == expected_db

        session.wait_for(stored, args.timeout, f"{provider_status} stored as {expected_db}")

        if expect_hidden:
            session.wait_for(lambda text: not GOAL_BADGE.search(status_row(text)), args.timeout, "hidden complete badge")
        elif expected_screen is not None:
            session.wait_for(
                lambda text: expected_screen.search(status_row(text)) is not None,
                args.timeout,
                f"{provider_status} status bar label",
            )

    checks: list[tuple[str, bool]] = []
    error = None
    final_screen = ""
    session = Session(binary, home, repo, args.width, args.height)
    try:
        session.wait_for(lambda text: "Ask anything" in text, args.timeout, "composer")
        session.pump(0.3)
        session.send("turn one")
        session.wait_for(lambda _text: ready_path.exists(), args.timeout, "fake agent prompt")
        tid = thread_id()
        if tid is None:
            raise AssertionError("thread was not persisted")
        active_thread_id = tid

        emit_status("active", "active", ACTIVE)
        row = thread_row()
        checks.append(("active status stored", row is not None and row[1] == "active"))
        checks.append(("active clock started", row is not None and bool(row[3]) and row[4] is None))
        started_active = row[3] if row else None

        session.pump(1.5)
        emit_status("blocked", "blocked", BLOCKED)
        row = thread_row()
        blocked_elapsed = BLOCKED.search(status_row(session.text()))
        checks.append(("blocked status stored", row is not None and row[1] == "blocked"))
        checks.append(("blocked is not paused", row is not None and row[2] == 0))
        checks.append(("blocked freezes the clock", row is not None and bool(row[4]) and row[3] == started_active))
        frozen_instant = row[4] if row else None
        frozen_label = blocked_elapsed.group(1) if blocked_elapsed else None

        session.pump(1.2)
        after_wait = thread_row()
        checks.append(
            (
                "blocked clock stays frozen after waiting",
                after_wait is not None and after_wait[4] == frozen_instant,
            )
        )
        checks.append(
            (
                "blocked elapsed label stays frozen",
                bool(frozen_label) and frozen_label in status_row(session.text()),
            )
        )

        emit_status("budget_limited", "budget_limited", LIMITED)
        row = thread_row()
        limited_elapsed = LIMITED.search(status_row(session.text()))
        checks.append(("budget limited status stored", row is not None and row[1] == "budget_limited"))
        checks.append(("budget limited is not paused", row is not None and row[2] == 0))
        checks.append(("budget limited keeps frozen instant", row is not None and row[4] == frozen_instant))
        checks.append(
            (
                "budget limited shows the frozen elapsed",
                bool(limited_elapsed) and bool(frozen_label) and limited_elapsed.group(1) == frozen_label,
            )
        )

        emit_status("usage_limited", "usage_limited", LIMITED)
        row = thread_row()
        checks.append(("usage limited status stored", row is not None and row[1] == "usage_limited"))
        checks.append(("usage limited is not paused", row is not None and row[2] == 0))
        checks.append(("usage limited keeps frozen instant", row is not None and row[4] == frozen_instant))

        emit_status("user_paused", "paused", PAUSED)
        row = thread_row()
        checks.append(("paused status stored", row is not None and row[1] == "paused"))
        checks.append(("paused sets the legacy flag", row is not None and row[2] == 1))
        checks.append(("paused keeps frozen instant", row is not None and row[4] == frozen_instant))

        emit_status("active", "active", ACTIVE)
        resumed_at = datetime.now(timezone.utc)
        row = thread_row()
        resumed = row is not None and row[1] == "active"
        checks.append(("resumed status stored", resumed))
        checks.append(("resume clears paused flag and instant", row is not None and row[2] == 0 and row[4] is None))
        if row is not None and row[3] and started_active and frozen_instant:
            shift = (parse_instant(row[3]) - parse_instant(started_active)).total_seconds()
            frozen_span = (resumed_at - parse_instant(frozen_instant)).total_seconds()
            active_before = (parse_instant(frozen_instant) - parse_instant(started_active)).total_seconds()
            checks.append(("resume shifts start past the frozen span", shift >= 1.0))
            checks.append(
                (
                    "resume preserves accumulated active time",
                    active_before >= 1.0 and abs(shift - frozen_span) <= 0.6,
                )
            )
        else:
            checks.append(("resume shifts start past the frozen span", False))
            checks.append(("resume preserves accumulated active time", False))

        session.pump(1.1)
        emit_status("complete", "complete", None, expect_hidden=True)
        row = thread_row()
        checks.append(("complete status stored", row is not None and row[1] == "complete"))
        checks.append(("complete is not paused", row is not None and row[2] == 0))
        checks.append(("complete freezes the clock", row is not None and bool(row[4])))
        checks.append(("complete hides the status badge", not GOAL_BADGE.search(status_row(session.text()))))

        payload = json.loads(control_path.read_text())
        payload["finish"] = True
        temporary = control_path.with_suffix(".tmp")
        temporary.write_text(json.dumps(payload))
        temporary.replace(control_path)
        session.wait_for(lambda text: "turn one done" in text, args.timeout, "turn one reply")
        deadline = time.time() + args.timeout
        while time.time() < deadline and phase() != "completed":
            session.pump(0.1)
        checks.append(("turn one completed", phase() == "completed"))

        session.send("/status")
        session.wait_for(lambda text: "goal: ship it (complete," in text, args.timeout, "status line")
        checks.append(("status names complete", True))
        os.write(session.master, b"\x1b")
        session.pump(0.2)

        session.send("/goal")
        session.wait_for(lambda text: "goal | current: ship it (complete," in text, args.timeout, "goal picker")
        picker = session.pump(0.2)
        checks.append(("goal picker names complete", "goal | current: ship it (complete," in picker))
        checks.append(("goal picker keeps actions", "Pause goal" in picker and "Clear goal" in picker))
        os.write(session.master, b"\x1b")
        session.pump(0.2)

        session.send("turn two")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            session.pump(0.1)
            try:
                lines = prompts_path.read_text().splitlines()
            except OSError:
                lines = []
            if len(lines) >= 2:
                break
        session.wait_for(lambda text: "second reply" in text, args.timeout, "turn two reply")
        deadline = time.time() + args.timeout
        while time.time() < deadline and phase() != "completed":
            session.pump(0.1)
        checks.append(("turn two completed", phase() == "completed"))
        session.wait_for(
            lambda text: ACTIVE.search(status_row(text)) is not None,
            args.timeout,
            "active status after turn two",
        )
        row = thread_row()
        checks.append(("turn two provider active status stored", row is not None and row[1] == "active"))

        session.send("turn three")
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            session.pump(0.1)
            try:
                lines = prompts_path.read_text().splitlines()
            except OSError:
                lines = []
            if len(lines) >= 3:
                break
        session.wait_for(lambda text: "third reply" in text, args.timeout, "turn three reply")
        deadline = time.time() + args.timeout
        while time.time() < deadline and phase() != "completed":
            session.pump(0.1)
        checks.append(("turn three completed", phase() == "completed"))
        first_three = [json.loads(line) for line in prompts_path.read_text().splitlines()[:3]]
        first_text = json.dumps(first_three[0]["params"])
        second_text = json.dumps(first_three[1]["params"])
        third_text = json.dumps(first_three[2]["params"])
        checks.append(("first prompt carried no goal prefix", "[goal: ship it]" not in first_text))
        checks.append(("complete goal was not injected into turn two", "[goal: ship it]" not in second_text))
        checks.append(("active provider goal was injected into turn three", "[goal: ship it]" in third_text))
        final_screen = session.text()
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            final_screen = session.text()
        except Exception:  # noqa: BLE001
            pass
    finally:
        session.quit()
        shutil.rmtree(root, ignore_errors=True)

    summary = {
        "passed": error is None and all(ok for _, ok in checks),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "binary": str(binary),
        "binary_identity": binary_identity(binary),
        "error": error,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (evidence / "screen.txt").write_text(final_screen + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
