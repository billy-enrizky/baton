#!/usr/bin/env python3
"""Prove a turn held by an unexited ACP background row settles in the real TUI.

A fake `grok` speaks ACP, replies with a detached terminal on the background
roster, and never exits it. With a one second hold, the TUI must show the
settled notice, keep the command row, and accept the next prompt.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

FAKE_ACP_HOLD = r'''#!/usr/bin/env python3
import json
import sys

session_id = "fake-hold-acp"


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "terminal_update", "terminalId": "term-1", "command": "sleep 60"}}})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn",
                       "background": [{"type": "terminal", "terminalId": "term-1"}]}}})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
'''


def write_fake(bin_dir: Path) -> None:
    path = bin_dir / "grok"
    path.write_text(FAKE_ACP_HOLD)
    path.chmod(0o755)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    import codecs

    screen = Screen(width, height)
    screen.feed(codecs.getincrementaldecoder("utf-8")("replace").decode(bytes(transcript)))
    return "\n".join(screen.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument(
        "--evidence-dir", default="local_docs/verification/evidence"
    )
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-acp-hold-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("acp hold probe\n")
    write_fake(bin_dir)
    evidence = Path(args.evidence_dir) / f"acp-background-hold-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["BATON_ACP_BACKGROUND_HOLD_SECS"] = "1"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "grok", "-m", "grok-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    summary: dict[str, object] = {}
    passed = False
    try:
        def wait_for(needle: str, limit: float) -> bool:
            deadline = time.time() + limit
            while time.time() < deadline:
                pump(master, 0.05, transcript)
                if needle in screen_text(transcript, args.width, args.height):
                    return True
            return False

        if not wait_for("Ask anything", args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        time.sleep(0.8)
        for character in "start a server":
            os.write(master, character.encode())
            time.sleep(0.004)
        os.write(master, b"\r")
        settled = wait_for("turn settled", 6.0)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "settled-screen.txt").write_text(screen + "\n")
        notice = "1 background task(s) still running" in " ".join(screen.split())
        row = "sleep 60" in screen
        # The settled thread accepts the next prompt: its text is echoed.
        os.write(master, b"next prompt\r")
        echoed = wait_for("next prompt", 5.0)
        summary = {
            "settled_notice": settled,
            "background_row": row,
            "next_prompt_echoed": echoed,
            "binary": str(binary),
        }
        if not (settled and notice and row and echoed):
            raise RuntimeError(json.dumps(summary))
        passed = True
    except Exception as exc:  # noqa: BLE001
        summary = {"error": str(exc), "screen": screen_text(transcript, args.width, args.height)}
    finally:
        try:
            os.kill(pid, 15)
        except ProcessLookupError:
            pass
        reap(pid, 3.0)
    summary["passed"] = passed
    summary["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=1) + "\n")
    print(json.dumps(summary))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
