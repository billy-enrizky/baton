#!/usr/bin/env python3
"""Prove ACP elicitation forms map titles to consts and enforce maxItems."""

from __future__ import annotations

import argparse
import json
import os
import pty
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

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys

if "acp" not in sys.argv:
    print("agy 1.0.0")
    sys.exit(0)

SESSION = "acp-elicitation-1"
log = os.environ.get("BATON_ELICITATION_LOG")
prompt_id = None
prompt_count = 0


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    if log:
        with open(log, "a", encoding="utf-8") as handle:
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
    if isinstance(request_id, str) and request_id.startswith("elicit-") and method is None:
        record({"id": request_id, "response": frame.get("result")})
        marker = (
            "ELICITATION_ONE_DONE"
            if request_id == "elicit-1"
            else "ELICITATION_CAP_DONE"
            if request_id == "elicit-2"
            else "ELICITATION_CUSTOM_DONE"
        )
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": marker},
        })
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
        prompt_count += 1
        prompt_id = request_id
        update({"sessionUpdate": "state_update", "state": "running"})
        if prompt_count == 1:
            send({
                "jsonrpc": "2.0",
                "id": "elicit-1",
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": "1 question",
                    "requestedSchema": {
                        "properties": {
                            "q1": {
                                "type": "string",
                                "title": "Which approach?",
                                "oneOf": [
                                    {"const": "1", "title": "Simple", "description": "fewer parts"},
                                    {"const": "2", "title": "Safe", "description": "keep the setup"}
                                ]
                            },
                            "q1_other": {"type": "string", "title": "Other"}
                        }
                    }
                }
            })
        elif prompt_count == 2:
            send({
                "jsonrpc": "2.0",
                "id": "elicit-2",
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": "Pick one file",
                    "requestedSchema": {
                        "properties": {
                            "q1": {
                                "type": "array",
                                "title": "Which files?",
                                "maxItems": 1,
                                "items": {
                                    "anyOf": [
                                        {"const": "a", "title": "Alpha"},
                                        {"const": "b", "title": "Beta"},
                                        {"const": "c", "title": "Gamma"}
                                    ]
                                }
                            }
                        }
                    }
                }
            })
        else:
            send({
                "jsonrpc": "2.0",
                "id": "elicit-3",
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": "Pick one doc",
                    "requestedSchema": {
                        "properties": {
                            "q1": {
                                "type": "array",
                                "title": "Which docs?",
                                "maxItems": 1,
                                "items": {
                                    "anyOf": [
                                        {"const": "a", "title": "Alpha"},
                                        {"const": "b", "title": "Beta"},
                                        {"const": "c", "title": "Gamma"}
                                    ]
                                }
                            },
                            "q1_other": {"type": "string", "title": "Other"}
                        }
                    }
                }
            })
    elif request_id is not None and method is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def read_recorded(log: Path, request_id: str) -> dict:
    if not log.exists():
        return {}
    for line in log.read_text(encoding="utf-8").splitlines():
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if row.get("id") == request_id:
            response = row.get("response")
            return response if isinstance(response, dict) else {}
    return {}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", default="after")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-elicitation-"))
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
        BATON_ELICITATION_LOG=str(log),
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

    def screen_text() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for_screen(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in screen_text():
                return True
            time.sleep(0.05)
        return False

    def read_available_lines() -> list[str]:
        while True:
            data = read_available(master)
            if not data:
                break
            transcript.extend(data)
        return screen_text().splitlines()

    def wait_for_screen_not(needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle not in screen_text():
                return True
            time.sleep(0.05)
        return False

    checks: dict[str, bool] = {}
    screens: dict[str, str] = {}
    try:
        checks["ready"] = wait_for_screen("Ask anything", args.timeout)
        pump(master, 1.5, transcript)
        os.write(master, b"ask me\r")
        checks["question shown"] = wait_for_screen("Which approach?", args.timeout)
        checks["options shown"] = wait_for_screen("Safe", args.timeout)
        screens["question-one"] = "\n".join(read_available_lines())
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks["first turn completed"] = wait_for_screen("ELICITATION_ONE_DONE", args.timeout)
        response = read_recorded(log, "elicit-1")
        checks["accept sent"] = response.get("action") == "accept"
        checks["const mapped from title"] = response.get("content", {}).get("q1") == "2"

        os.write(master, b"ask multi\r")
        checks["cap question shown"] = wait_for_screen("Which files?", args.timeout)
        checks["cap footer shown"] = wait_for_screen(
            "space toggle (up to 1), enter submit", args.timeout
        )
        checks["cap options shown"] = wait_for_screen("Gamma", args.timeout)
        screens["question-cap"] = "\n".join(read_available_lines())
        os.write(master, b" ")
        pump(master, 0.2, transcript)
        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b" ")
        checks["cap refusal notice"] = wait_for_screen("choose at most 1 option", args.timeout)
        screens["question-cap-refused"] = "\n".join(read_available_lines())
        refused = "\n".join(screens["question-cap-refused"].splitlines())
        checks["cap keeps first pick"] = "[x] Alpha" in refused
        checks["cap leaves second unpicked"] = "[ ] Beta" in refused
        os.write(master, b"\r")
        checks["cap turn completed"] = wait_for_screen("ELICITATION_CAP_DONE", args.timeout)
        screens["question-cap-done"] = "\n".join(read_available_lines())
        cap_response = read_recorded(log, "elicit-2")
        content = cap_response.get("content", {})
        checks["cap accept sent"] = cap_response.get("action") == "accept"
        checks["cap sends one const"] = content.get("q1") == ["a"]
        checks["cap never sends two options"] = isinstance(content.get("q1"), list) and len(content["q1"]) == 1

        os.write(master, b"ask custom\r")
        checks["custom question shown"] = wait_for_screen("Which docs?", args.timeout)
        checks["custom cap footer shown"] = wait_for_screen(
            "space toggle (up to 1), enter submit, esc type an answer", args.timeout
        )
        os.write(master, b" ")
        pump(master, 0.2, transcript)
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        os.write(master, b"Beta")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks["custom cap refusal notice"] = wait_for_screen(
            "choose at most 1 option", args.timeout
        )
        checks["custom cap keeps draft"] = wait_for_screen("answer: Beta_", args.timeout)
        pump(master, 0.3, transcript)
        checks["custom cap sends nothing yet"] = read_recorded(log, "elicit-3") == {}
        screens["question-custom-refused"] = "\n".join(read_available_lines())
        os.write(master, b"\x7f\x7f\x7f\x7f")
        pump(master, 0.2, transcript)
        os.write(master, b"notes")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks["custom turn completed"] = wait_for_screen("ELICITATION_CUSTOM_DONE", args.timeout)
        custom_response = read_recorded(log, "elicit-3")
        custom_content = custom_response.get("content", {})
        checks["custom accept sent"] = custom_response.get("action") == "accept"
        checks["custom sends picked const"] = custom_content.get("q1") == ["a"]
        checks["custom rides beside cap"] = custom_content.get("q1_other") == "notes"
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / (
        f"antigravity-elicitation-{args.label}-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "screen.txt").write_text(screen_text())
    for name, content in screens.items():
        (evidence / f"screen-{name}.txt").write_text(content + "\n")
    if log.exists():
        (evidence / "elicitation.log").write_text(log.read_text())
    summary = {
        "label": args.label,
        "checks": checks,
        "passed": all(checks.values()),
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
