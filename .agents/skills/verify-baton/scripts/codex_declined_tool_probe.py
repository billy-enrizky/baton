#!/usr/bin/env python3
"""Prove a declined Codex command and patch render as declined, not failed.

A fake Codex app-server answers one turn with a declined command carrying a
sentinel exit code, a failed command with a real exit code, and a declined
file change. The TUI must show Declined without an exit code, keep the failed
row failed, and persist the declined marker without adding the refused patch
to the turn diff. Zero network and zero key.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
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
)

FAKE_WRAPPER = '''#!/usr/bin/env python3
import json
import sys
import time

if "app-server" not in sys.argv:
    print("wrapper 1.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


native_id = "fake-declined-codex"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn_id = "fake-declined-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": native_id,
                "item": {
                    "type": "commandExecution",
                    "id": "cmd-declined",
                    "command": "rm -rf build",
                    "status": "inProgress",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "item": {
                    "type": "commandExecution",
                    "id": "cmd-declined",
                    "command": "rm -rf build",
                    "status": "declined",
                    "exitCode": -1,
                    "aggregatedOutput": "Command declined",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "item": {
                    "type": "commandExecution",
                    "id": "cmd-fail",
                    "command": "cargo test",
                    "status": "failed",
                    "exitCode": 2,
                    "aggregatedOutput": "boom",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {
                "threadId": native_id,
                "item": {
                    "type": "fileChange",
                    "id": "patch-declined",
                    "status": "declined",
                    "changes": [{
                        "path": "src/declined.rs",
                        "kind": {"type": "add"},
                        "diff": "+let refused = true;\\n",
                    }],
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": "fake-declined-message",
                "delta": "DECLINED_LIVE",
            },
        })
        time.sleep(2.0)
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": "fake-declined-message",
                "delta": " DECLINED_OK",
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "fake-declined-message", "text": "DECLINED_OK"}],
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


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def stored_rows(home: Path) -> tuple[list[str], list[str]]:
    database = sqlite3.connect(home / "baton.sqlite")
    try:
        tools = [
            row[0]
            for row in database.execute(
                "SELECT text FROM messages WHERE role = 'tool' ORDER BY id"
            ).fetchall()
        ]
        diffs = [
            row[0]
            for row in database.execute(
                "SELECT text FROM messages WHERE role = 'diff' ORDER BY id"
            ).fetchall()
        ]
    finally:
        database.close()
    return tools, diffs


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-declined-"))
    home = root / "home"
    workdir = root / "work"
    tools = root / "tools"
    evidence = Path(args.evidence_dir) / f"declined-tool-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    tools.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    wrapper = tools / "wrapper"
    wrapper.write_text(FAKE_WRAPPER)
    wrapper.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({
            "defaultProvider": "codex",
            "defaultMode": "single",
            "commandOverrides": {"codex": [str(wrapper)]},
        })
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["PATH"] = "/usr/bin:/bin"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error = None
    exit_code = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"hello\r")
        if not wait_for_screen(
            master, "DECLINED_LIVE", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the live turn did not reach the transcript")
        pump(master, 0.3, transcript)
        live = screen_text(transcript, args.width, args.height)
        (evidence / "screen-live.txt").write_text(live + "\n")
        checks.append(("declined command row shows the marker", "⊘ shell" in live))
        checks.append(("declined command row shows the command", "rm -rf build" in live))
        checks.append(("declined command row says declined", "declined" in live))
        checks.append(("declined command row hides the sentinel", "exit -1" not in live))
        checks.append(("failed command row keeps exit 2", "exit 2" in live))
        checks.append(("declined patch row shows declined", "⊘ created" in live))
        if not wait_for_screen(
            master, "DECLINED_OK", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the turn did not complete")
        pump(master, 0.6, transcript)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-passed.txt").write_text(text + "\n")
        checks.append(("stored screen keeps the declined marker", "⊘ shell" in text))
        checks.append(("stored screen keeps the failed row", "cargo test | boom" in text))
        checks.append(("stored screen keeps the declined patch", "⊘ created" in text))
        checks.append(("turn settles with no diff", "no diff" in text))

        tool_rows, diff_rows = stored_rows(home)
        (evidence / "stored-tools.txt").write_text("\n".join(tool_rows) + "\n")
        (evidence / "stored-diffs.txt").write_text("\n".join(diff_rows) + "\n")
        checks.append(
            ("stored transcript keeps the declined command", "⊘ shell rm -rf build" in tool_rows)
        )
        checks.append(
            ("stored transcript keeps the failed command", "✗ shell cargo test | boom" in tool_rows)
        )
        checks.append(
            ("stored transcript keeps the declined patch", "⊘ created src/declined.rs" in tool_rows)
        )
        checks.append(
            (
                "declined patch stays out of the turn diff",
                all("src/declined.rs" not in diff for diff in diff_rows),
            )
        )
        failed = [name for name, ok in checks if not ok]
        if failed:
            raise RuntimeError("failed checks: " + ", ".join(failed) + "\n" + text)
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": error is None and exit_code == 0,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if error is None and exit_code == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
