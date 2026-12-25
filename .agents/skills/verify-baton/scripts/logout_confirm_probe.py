#!/usr/bin/env python3
"""Prove /logout during a running turn asks first, then stops the turn to sign out.

The fake Codex app server streams one delta and keeps the turn open until it
receives `turn/interrupt`. The probe runs `/logout codex` during the live turn,
checks the confirmation dialog and both choices, picks "No, keep working" and
proves the turn is untouched, then confirms: the provider receives
`turn/interrupt`, the fake logout command runs after it, and the TUI reports
`codex logout finished`.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

log = Path(os.environ["BATON_LOGOUT_CONFIRM_LOG"])


def record(value):
    with log.open("a") as handle:
        handle.write(json.dumps(value) + "\n")


if "app-server" not in sys.argv:
    if "logout" in sys.argv[1:]:
        record({"method": "cli/logout", "args": sys.argv[1:]})
        print("fake codex logout")
        sys.exit(0)
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    print(json.dumps(value), flush=True)


active_turn = None
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method is not None:
        record({"method": method, "params": params})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        active_turn = "turn-" + str(os.getpid())
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": active_turn, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": "native-t1",
                "turnId": active_turn,
                "itemId": "m-live",
                "delta": "**LIVE_LOGOUT_PROBE**",
            },
        })
        Path(os.environ["BATON_PROBE_READY"]).write_text(active_turn)
    elif method == "turn/interrupt":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-t1",
                "turn": {
                    "id": active_turn,
                    "status": "interrupted",
                    "error": {"message": "interrupted by user"},
                },
            },
        })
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
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_transcript(master, needle, timeout, transcript):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in transcript:
            return True
        time.sleep(0.05)
    return False


def read_calls(log: Path) -> list[dict]:
    if not log.exists():
        return []
    return [json.loads(line) for line in log.read_text().splitlines() if line.strip()]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-logout-confirm-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (home / "config.json").write_text('{"defaultProvider":"codex"}\n')
    log = root / "codex.log"
    ready = root / "turn.ready"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n'
    )
    codex.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    git_env = dict(os.environ)
    git_env["GIT_CONFIG_NOSYSTEM"] = "1"
    git_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    (root / "gitconfig").write_text("")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, env=git_env, check=True, capture_output=True)

    evidence = Path(args.evidence_dir) / f"logout-confirm-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["BATON_LOGOUT_CONFIRM_LOG"] = str(log)
        env["BATON_PROBE_READY"] = str(ready)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 0.5, transcript)

        for character in "hello":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "live delta is visible while the turn runs",
                wait_for_screen(
                    master,
                    "LIVE_LOGOUT_PROBE",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        deadline = time.time() + args.timeout
        while time.time() < deadline and not ready.exists():
            pump(master, 0.05, transcript)
        checks.append(("fake provider is holding the turn open", ready.exists()))

        os.write(master, b"/logout codex\r")
        checks.append(
            (
                "logout confirmation opens during the turn",
                wait_for_screen(
                    master,
                    "Sign out of codex?",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        dialog = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "confirmation warns that the turn stops and parks on No",
                "stops the current turn before signing out" in dialog
                and "❯ No, keep working" in dialog
                and "Yes, stop the turn and sign out" in dialog,
            )
        )
        (evidence / "confirm-dialog.txt").write_text(dialog + "\n")

        # The default highlight is No. A typed y must not bypass the selected
        # row or interrupt the live turn.
        os.write(master, b"y")
        pump(master, 0.2, transcript)
        after_y = screen_text(transcript, args.width, args.height)
        calls_after_y = read_calls(log)
        checks.append(
            (
                "typed y does not bypass the highlighted No",
                "Sign out of codex?" in after_y
                and "❯ No, keep working" in after_y
                and not any(call["method"] == "turn/interrupt" for call in calls_after_y)
                and not any(call["method"] == "cli/logout" for call in calls_after_y),
            )
        )

        # The Enter that opened the dialog arms the view-change guard for one
        # second, so wait it out before pressing Enter to pick the default No.
        pump(master, 1.2, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "choosing No keeps the harness signed in",
                wait_for_screen(
                    master,
                    "codex stays signed in",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        during = read_calls(log)
        checks.append(
            (
                "No sends no interrupt and runs no logout",
                not any(call["method"] == "turn/interrupt" for call in during)
                and not any(call["method"] == "cli/logout" for call in during),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "the turn is still live after choosing No",
                "LIVE_LOGOUT_PROBE" in screen and "turn interrupted" not in screen,
            )
        )

        os.write(master, b"/logout codex\r")
        if not wait_for_screen(
            master,
            "Sign out of codex?",
            args.timeout,
            transcript,
            args.width,
            args.height,
        ):
            raise RuntimeError("logout confirmation did not reopen")
        os.write(master, b"\x1b[B")
        checks.append(
            (
                "Down moves the cursor to Yes",
                wait_for_screen(
                    master,
                    "\u276f Yes, stop the turn and sign out",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "confirming announces the turn stop",
                wait_for_transcript(
                    master,
                    b"stopping the turn before",
                    args.timeout,
                    transcript,
                ),
            )
        )
        checks.append(
            (
                "the logout command reports finished",
                wait_for_screen(
                    master,
                    "codex logout finished",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        after = read_calls(log)
        interrupt = [
            index
            for index, call in enumerate(after)
            if call["method"] == "turn/interrupt"
        ]
        logout = [
            index for index, call in enumerate(after) if call["method"] == "cli/logout"
        ]
        checks.append(("exactly one turn/interrupt is sent", len(interrupt) == 1))
        checks.append(("exactly one logout command runs", len(logout) == 1))
        checks.append(
            (
                "the logout command runs after the interrupt",
                bool(interrupt and logout and interrupt[0] < logout[0]),
            )
        )
        if logout:
            checks.append(
                (
                    "the logout command names the harness",
                    after[logout[0]].get("args") == ["logout"],
                )
            )
        (evidence / "final.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                os.write(master, b"/quit\r")
                pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(transcript)
        if log.exists():
            (evidence / "codex.log").write_text(log.read_text())
        failed = [name for name, ok in checks if not ok]
        passed = error is None and exit_code == 0 and not failed
        if error is None and failed:
            error = "failed checks: " + ", ".join(failed)
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
