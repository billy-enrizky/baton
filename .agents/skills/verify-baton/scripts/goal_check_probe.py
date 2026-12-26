#!/usr/bin/env python3
"""Prove goal checks in the real TUI and store.

A configured Claude command override answers each turn with an injected
goal-check frame. The probe drives the real TUI over a PTY and checks the
stored count and last reason, the status-bar label, `/status`, the `/goal`
picker, the wrong-objective ignore, the complete reopen, and the new-objective
reset. It spends no model tokens.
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
GOAL_BADGE = re.compile(r"\|\s+goal\b")


def checks_label(count: int) -> re.Pattern[str]:
    unit = "check" if count == 1 else "checks"
    return re.compile(rf"\|\s+goal[^|]*?, {count} {unit}\b")


def has_goal_check_count(row: str) -> bool:
    return re.search(r"\|\s+goal[^|]*?, \d+ checks?\b", row) is not None


FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

plan_path = os.environ["GOAL_CHECK_PLAN"]
prompts_path = os.environ["GOAL_CHECK_PROMPTS"]
session_id = "goal-check-session"

if "--version" in sys.argv or "-v" in sys.argv:
    print("fake claude 1.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


prompts = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    with open(prompts_path, "a", encoding="utf-8") as handle:
        handle.write(line + "\n")
    with open(prompts_path, "r", encoding="utf-8") as handle:
        prompts = sum(1 for _ in handle)
    try:
        with open(plan_path, "r", encoding="utf-8") as handle:
            plan = json.load(handle)
    except (OSError, ValueError):
        plan = None
    if isinstance(plan, dict) and plan.get("form"):
        objective = plan.get("objective", "")
        reason = plan.get("reason", "")
        if plan["form"] == "check-in":
            send({
                "type": "user",
                "isSynthetic": True,
                "session_id": session_id,
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": f"Goal check-in: «{objective}» is still active, and {reason}",
                    }],
                },
            })
        elif plan["form"] == "stop-hook":
            send({
                "type": "user",
                "isMeta": True,
                "session_id": session_id,
                "message": {
                    "role": "user",
                    "content": f"Stop hook feedback:\n[{objective}]: {reason}",
                },
            })
        elif plan["form"] == "plain":
            send({
                "type": "user",
                "session_id": session_id,
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": f"Goal check-in: «{objective}» is still active, and {reason}",
                    }],
                },
            })
    send({
        "type": "stream_event",
        "session_id": session_id,
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": f"turn {prompts} done"},
        },
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": f"turn {prompts} done",
        "session_id": session_id,
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
    break
'''


def status_row(text: str) -> str:
    rows = [line for line in text.splitlines() if line.strip()]
    return rows[-1] if rows else ""


class Session:
    def __init__(
        self,
        binary: Path,
        home: Path,
        repo: Path,
        args: list[str],
        width: int,
        height: int,
    ):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        self.screen = Screen(width, height)
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.screen_offset = 0
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            environment = os.environ.copy()
            environment["BATON_HOME"] = str(home)
            environment["TERM"] = "xterm-256color"
            environment["NO_COLOR"] = "1"
            environment["BATON_TEST_NO_AUTO_IMPORT"] = "1"
            # The wrapper is not on PATH; only the config override can start it.
            environment["PATH"] = "/usr/bin:/bin"
            os.execvpe(str(binary), [str(binary), *args], environment)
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
        raise AssertionError(
            f"timed out waiting for {label}; status row: {status_row(self.text())!r}\n{self.text()}"
        )

    def send(self, line: str) -> None:
        os.write(self.master, line.encode() + b"\r")

    def escape(self) -> None:
        try:
            os.write(self.master, b"\x1b")
        except OSError:
            pass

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

    root = Path(tempfile.mkdtemp(prefix="baton-goal-check-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"goal-check-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("goal check probe\n")
    wrapper = home / "fake_claude.py"
    wrapper.write_text(FAKE_CLAUDE)
    wrapper.chmod(0o755)
    plan_path = root / "plan.json"
    prompts_path = root / "prompts.jsonl"
    os.environ["GOAL_CHECK_PLAN"] = str(plan_path)
    os.environ["GOAL_CHECK_PROMPTS"] = str(prompts_path)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "claude",
                "defaultMode": "single",
                "commandOverrides": {"claude": [sys.executable, str(wrapper)]},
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

    checks: list[tuple[str, bool]] = []
    error = None
    final_screen = ""
    thread_id: str | None = None

    def thread_row() -> tuple | None:
        if thread_id is None:
            return None
        try:
            connection = sqlite3.connect(home / "baton.sqlite")
            row = connection.execute(
                "SELECT goal, goal_status, goal_checks, goal_last_check, goal_started_at, goal_paused_at "
                "FROM threads WHERE id = ?",
                (thread_id,),
            ).fetchone()
            connection.close()
            return row
        except sqlite3.Error:
            return None

    def find_thread_id() -> str | None:
        try:
            connection = sqlite3.connect(home / "baton.sqlite")
            row = connection.execute(
                "SELECT id FROM threads WHERE cwd IN (?, ?) ORDER BY created_at DESC LIMIT 1",
                (str(repo), os.path.realpath(str(repo))),
            ).fetchone()
            connection.close()
            return row[0] if row else None
        except sqlite3.Error:
            return None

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

    def write_plan(payload: dict | None) -> None:
        temporary = plan_path.with_suffix(".tmp")
        temporary.write_text(json.dumps(payload) if payload else "null")
        temporary.replace(plan_path)

    def prompt_count() -> int:
        try:
            return len(prompts_path.read_text().splitlines())
        except OSError:
            return 0

    def wait_turn(session: Session, index: int) -> None:
        session.wait_for(
            lambda text: f"turn {index} done" in text,
            args.timeout,
            f"turn {index} reply",
        )
        deadline = time.time() + args.timeout
        while time.time() < deadline and phase() != "completed":
            session.pump(0.1)
        if phase() != "completed":
            raise AssertionError(f"turn {index} did not complete")

    def wait_row(predicate, label: str) -> tuple:
        deadline = time.time() + args.timeout
        row = thread_row()
        while time.time() < deadline:
            row = thread_row()
            if row is not None and predicate(row):
                return row
            time.sleep(0.02)
        raise AssertionError(f"timed out waiting for stored {label}; row: {row!r}")

    session: Session | None = None
    try:
        session = Session(binary, home, repo, ["--yolo", "--mode", "single"], args.width, args.height)
        session.wait_for(lambda text: "Ask anything" in text, args.timeout, "composer")
        session.pump(0.4)

        # Turn one: set the goal locally, then a check-in for that objective.
        session.send("/goal ship the parser")
        session.wait_for(
            lambda text: GOAL_BADGE.search(status_row(text)) is not None,
            args.timeout,
            "goal badge on the draft thread",
        )
        write_plan(
            {"form": "check-in", "objective": "ship the parser", "reason": "tests are still failing"}
        )
        session.send("turn one")
        session.wait_for(lambda _text: prompt_count() >= 1, args.timeout, "fake claude prompt one")
        deadline = time.time() + args.timeout
        while time.time() < deadline and thread_id is None:
            thread_id = find_thread_id()
            if thread_id is None:
                time.sleep(0.02)
        checks.append(("thread persisted", thread_id is not None))
        if thread_id is None:
            raise AssertionError("thread was not persisted")
        wait_turn(session, 1)
        row = wait_row(
            lambda row: row[2] == 1 and row[3] == "Tests are still failing.",
            "first goal check",
        )
        checks.append(("check-in counted once", row[2] == 1))
        checks.append(("check-in reason capitalized and period added", row[3] == "Tests are still failing."))
        checks.append(("check-in kept the active status", row[1] == "active"))
        session.wait_for(
            lambda text: checks_label(1).search(status_row(text)) is not None,
            args.timeout,
            "1 check status bar label",
        )
        checks.append(("status bar shows 1 check", True))

        session.send("/status")
        session.wait_for(
            lambda text: "goal checks: 1" in text and "last goal check: Tests are still failing." in text,
            args.timeout,
            "/status goal checks",
        )
        checks.append(("/status shows the check count and last check", True))
        session.escape()
        session.pump(0.2)

        session.send("/goal")
        picker = session.wait_for(
            lambda text: "goal | current:" in text and "| 1 check |" in text,
            args.timeout,
            "goal picker check count",
        )
        checks.append(("goal picker shows 1 check", "| 1 check |" in picker))
        checks.append(
            ("goal picker shows the last check", "last goal check: Tests are still failing." in picker)
        )
        session.escape()
        session.pump(0.2)

        # Turn two: a check labelled for another objective is ignored.
        write_plan(
            {"form": "check-in", "objective": "some other objective", "reason": "not this goal"}
        )
        session.send("turn two")
        session.wait_for(lambda _text: prompt_count() >= 2, args.timeout, "fake claude prompt two")
        wait_turn(session, 2)
        session.pump(0.3)
        row = thread_row()
        checks.append(("wrong objective left the count at 1", row is not None and row[2] == 1))
        checks.append(
            (
                "wrong objective left the last check",
                row is not None and row[3] == "Tests are still failing.",
            )
        )
        checks.append(("wrong objective left the status active", row is not None and row[1] == "active"))

        # Turn three: a Stop-hook feedback frame counts again and replaces the reason.
        write_plan(
            {"form": "stop-hook", "objective": "ship the parser", "reason": "coverage is below target"}
        )
        session.send("turn three")
        session.wait_for(lambda _text: prompt_count() >= 3, args.timeout, "fake claude prompt three")
        wait_turn(session, 3)
        row = wait_row(
            lambda row: row[2] == 2 and row[3] == "coverage is below target",
            "second goal check",
        )
        checks.append(("stop-hook feedback counted as check two", row[2] == 2))
        checks.append(("stop-hook feedback replaced the last check", row[3] == "coverage is below target"))
        session.wait_for(
            lambda text: checks_label(2).search(status_row(text)) is not None,
            args.timeout,
            "2 checks status bar label",
        )
        checks.append(("status bar shows 2 checks", True))

        # A plain (non-injected) user frame must not count.
        write_plan({"form": "plain", "objective": "ship the parser", "reason": "plain user text"})
        session.send("turn four")
        session.wait_for(lambda _text: prompt_count() >= 4, args.timeout, "fake claude prompt four")
        wait_turn(session, 4)
        session.pump(0.3)
        row = thread_row()
        checks.append(("non-injected frame left the count at 2", row is not None and row[2] == 2))
        checks.append(
            (
                "non-injected frame left the last check",
                row is not None and row[3] == "coverage is below target",
            )
        )

        session.quit()
        session = None

        # A stored complete goal reopens on the next matching check after a restart.
        connection = sqlite3.connect(home / "baton.sqlite")
        connection.execute(
            "UPDATE threads SET goal_status = 'complete', goal_paused = 0, goal_paused_at = "
            "strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?",
            (thread_id,),
        )
        connection.commit()
        connection.close()

        session = Session(
            binary,
            home,
            repo,
            ["--yolo", "-C", str(repo), "-t", thread_id],
            args.width,
            args.height,
        )
        session.wait_for(lambda text: "Ask anything" in text, args.timeout, "restarted composer")
        session.pump(0.4)
        session.wait_for(
            lambda text: GOAL_BADGE.search(status_row(text)) is None,
            args.timeout,
            "hidden complete badge after restart",
        )
        checks.append(("a complete goal hides the status bar badge", True))

        write_plan(
            {"form": "check-in", "objective": "ship the parser", "reason": "one more fix"}
        )
        session.send("turn five")
        session.wait_for(lambda _text: prompt_count() >= 5, args.timeout, "fake claude prompt five")
        wait_turn(session, 5)
        row = wait_row(
            lambda row: row[1] == "active" and row[2] == 3 and row[3] == "One more fix.",
            "reopened goal check",
        )
        checks.append(("matching check reopened the complete goal to active", row[1] == "active"))
        checks.append(("reopened goal kept counting to 3", row[2] == 3))
        checks.append(("reopened goal replaced the last check", row[3] == "One more fix."))
        session.wait_for(
            lambda text: checks_label(3).search(status_row(text)) is not None,
            args.timeout,
            "3 checks status bar label",
        )
        checks.append(("status bar shows 3 checks after reopen", True))

        # A new objective resets the checks, then a matching check starts at one.
        session.send("/goal write the docs")
        wait_row(lambda row: row[0] == "write the docs" and row[2] == 0, "new objective reset")
        row = never_none(thread_row())
        checks.append(("new objective reset the check count", row[2] == 0))
        checks.append(("new objective cleared the last check", row[3] is None))
        session.wait_for(
            lambda text: ACTIVE.search(status_row(text)) is not None
            and not has_goal_check_count(status_row(text)),
            args.timeout,
            "status bar without checks",
        )
        checks.append(("status bar dropped the check count", True))

        write_plan(
            {"form": "check-in", "objective": "write the docs", "reason": "drafted the outline"}
        )
        session.send("turn six")
        session.wait_for(lambda _text: prompt_count() >= 6, args.timeout, "fake claude prompt six")
        wait_turn(session, 6)
        row = wait_row(
            lambda row: row[2] == 1 and row[3] == "Drafted the outline.",
            "new objective check",
        )
        checks.append(("new objective check counts from one", row[2] == 1))
        checks.append(("new objective check stores its reason", row[3] == "Drafted the outline."))
        session.wait_for(
            lambda text: checks_label(1).search(status_row(text)) is not None,
            args.timeout,
            "1 check after new objective",
        )
        session.send("/status")
        session.wait_for(
            lambda text: "goal: write the docs" in text and "goal checks: 1" in text,
            args.timeout,
            "/status for the new objective",
        )
        checks.append(("/status names the new objective and its check", True))
        final_screen = session.text()
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            if session is not None:
                final_screen = session.text()
        except Exception:  # noqa: BLE001
            pass
    finally:
        if session is not None:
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


def never_none(row):
    if row is None:
        raise AssertionError("thread row disappeared")
    return row


if __name__ == "__main__":
    sys.exit(main())
