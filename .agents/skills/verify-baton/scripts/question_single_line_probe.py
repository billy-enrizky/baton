#!/usr/bin/env python3
"""Prove a single-line ACP elicitation answer folds breaks and submits on Shift+Enter."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

SHIFT_ENTER = b"\x1b[13;2u"
SHIFT_ENTER_REPEAT = b"\x1b[13;2:2u"
PASTE_BREAKS = b"\x1b[200~ beta\r\ngamma\x1b[201~"

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

SESSION = "acp-single-line-1"
log = os.environ.get("BATON_SINGLE_LINE_LOG")
prompt_id = None


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    if log:
        with open(log, "w", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")


def update(update):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": SESSION, "update": update},
    })


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if request_id == "elicit-1" and method is None:
        record({"response": frame.get("result")})
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        if prompt_id is not None:
            send({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}})
            prompt_id = None
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": SESSION}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        prompt_id = request_id
        update({"sessionUpdate": "state_update", "state": "running"})
        send({
            "jsonrpc": "2.0",
            "id": "elicit-1",
            "method": "elicitation/create",
            "params": {
                "mode": "form",
                "message": "2 questions",
                "requestedSchema": {
                    "properties": {
                        "q1": {"type": "string", "title": "Task name?"},
                        "q2": {
                            "type": "string",
                            "title": "Notes?",
                            "default": "seed"
                        }
                    }
                }
            }
        })
    elif request_id is not None and method is not None:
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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-question-single-line-"))
    evidence = Path(args.evidence_dir) / (
        f"question-single-line-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    home = root / "home"
    work = root / "work"
    bin_dir = root / "bin"
    for path in (home, work, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    agy = bin_dir / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "antigravity",
                "defaultMode": "single",
                "notifications": {"bell": False},
            }
        )
        + "\n"
    )
    log = root / "elicitation.log"
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_SINGLE_LINE_LOG=str(log),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()

    def current_screen() -> str:
        return screen_text(transcript, args.width, args.height)

    checks: dict[str, bool] = {}
    missing: list[str] = []
    response: dict = {}
    exit_code = None
    error = None
    try:
        checks["ready"] = wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        )
        if not checks["ready"]:
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.5, transcript)
        os.write(master, b"ask me\r")
        checks["single-line question shown"] = wait_for_screen(
            master, "Task name?", args.timeout, args.width, args.height, transcript
        )
        if not checks["single-line question shown"]:
            raise RuntimeError("the free-text question did not render")
        (evidence / "screen-question.txt").write_text(current_screen() + "\n")
        os.write(master, b"\r")
        checks["custom answer opened"] = wait_for_screen(
            master, "answer:", 8.0, args.width, args.height, transcript
        )
        if not checks["custom answer opened"]:
            raise RuntimeError("the question card did not open the custom answer")
        pump(master, 0.2, transcript)
        os.write(master, b"alpha")
        os.write(master, PASTE_BREAKS)
        pump(master, 0.5, transcript)
        folded = current_screen()
        (evidence / "screen-folded.txt").write_text(folded + "\n")
        checks["paste folded onto one row"] = "answer: alpha beta gamma_" in folded
        if not checks["paste folded onto one row"]:
            missing.append("a pasted break did not fold to a space in a single-line answer")
        checks["single-line footer omits newline hint"] = (
            "type an answer, enter submit, esc" in folded
            and "shift+enter newline" not in folded
        )
        if not checks["single-line footer omits newline hint"]:
            missing.append("the single-line footer still names shift+enter newline")

        os.write(master, SHIFT_ENTER_REPEAT)
        pump(master, 0.4, transcript)
        repeated = current_screen()
        (evidence / "screen-shift-enter-repeat.txt").write_text(repeated + "\n")
        checks["shift+enter repeat stays open"] = (
            "Task name?" in repeated
            and "answer: alpha beta gamma_" in repeated
            and not log.exists()
        )
        if not checks["shift+enter repeat stays open"]:
            missing.append("a held Shift+Enter submitted the single-line answer")

        os.write(master, SHIFT_ENTER)
        checks["shift+enter submitted single-line answer"] = wait_for_screen(
            master, "Notes?", args.timeout, args.width, args.height, transcript
        )
        if not checks["shift+enter submitted single-line answer"]:
            raise RuntimeError("Shift+Enter did not submit the single-line answer")

        os.write(master, b"\r")
        if not wait_for_screen(master, "answer:", 8.0, args.width, args.height, transcript):
            raise RuntimeError("the multiline question did not open its answer")
        pump(master, 0.2, transcript)
        os.write(master, b"one")
        os.write(master, SHIFT_ENTER)
        os.write(master, b"two")
        pump(master, 0.5, transcript)
        multiline = current_screen()
        (evidence / "screen-multiline.txt").write_text(multiline + "\n")
        checks["multiline shift+enter adds a line"] = (
            "answer: one" in multiline
            and "two_" in multiline
            and "shift+enter newline" in multiline
        )
        if not checks["multiline shift+enter adds a line"]:
            missing.append("a multiline answer did not keep its Shift+Enter newline")

        os.write(master, b"\r")
        deadline = time.time() + args.timeout
        while time.time() < deadline and not log.exists():
            pump(master, 0.1, transcript)
        if log.exists() and log.read_text().strip():
            recorded = json.loads(log.read_text().splitlines()[-1]).get("response")
            response = recorded if isinstance(recorded, dict) else {}
        content = response.get("content", {}) if isinstance(response, dict) else {}
        checks["accept sent"] = response.get("action") == "accept"
        checks["single-line content mapped"] = content.get("q1") == "alpha beta gamma"
        checks["multiline content kept break"] = content.get("q2") == "one\ntwo"
        if not checks["single-line content mapped"]:
            missing.append(f"q1 content was {content.get('q1')!r}")
        if not checks["multiline content kept break"]:
            missing.append(f"q2 content was {content.get('q2')!r}")
        checks["turn completed"] = wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        )
        if not checks["turn completed"]:
            missing.append("the turn did not complete after both answers")
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        final_screen = current_screen()
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "screen.txt").write_text(final_screen + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        if log.exists():
            shutil.copyfile(log, evidence / "elicitation.log")
        summary = {
            "passed": all(checks.values()) and not missing and error is None and exit_code == 0,
            "checks": checks,
            "missing": missing,
            "response": response,
            "error": error,
            "exit_code": exit_code,
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if all(checks.values()) and not missing and error is None and exit_code == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
