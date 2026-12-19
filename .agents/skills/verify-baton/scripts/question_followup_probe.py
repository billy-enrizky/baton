#!/usr/bin/env python3
"""Prove a question stays answerable after its Codex turn completed.

The fake app-server asks one question, completes the turn, and records every
turn/start. The probe answers after the completion and checks that the answer
starts a second turn with the tagged question-reply envelope, that the old
request is not answered, and that the transcript renders the question and
answer instead of the raw markers.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import sqlite3
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

SECRET = "sk-probe-1234567890"
SECRET_ANSWER = "hunter2-probe-answer"

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import os
import sys
import time

state_path = os.environ.get("BATON_QUESTION_STATE")
if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


def record(value):
    if state_path:
        with open(state_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\\n")
            handle.flush()


turns = 0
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-question", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        record({"turn": turns, "params": frame.get("params")})
        turn_id = f"turn-{turns}"
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"turn": {"id": turn_id, "status": "inProgress"}},
        })
        if turns == 1:
            send({
                "jsonrpc": "2.0",
                "id": 91,
                "method": "item/tool/requestUserInput",
                "params": {
                    "threadId": "native-question",
                    "turnId": turn_id,
                    "itemId": "call-question",
                    "questions": [
                        {
                            "id": "answer",
                            "header": "Follow-up",
                            "question": "Keep this question?",
                            "isOther": False,
                            "isSecret": False,
                            "options": [
                                {
                                    "label": "Answer later",
                                    "description": "The turn is already complete.",
                                }
                            ],
                        }
                    ],
                },
            })
            time.sleep(0.6)
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": "native-question",
                    "turn": {
                        "id": turn_id,
                        "status": "completed",
                        "items": [
                            {
                                "type": "agentMessage",
                                "id": "msg-question",
                                "text": "question unanswered",
                                "phase": "final_answer",
                            }
                        ],
                    },
                },
            })
        elif turns == 2:
            send({
                "jsonrpc": "2.0",
                "id": 92,
                "method": "item/tool/requestUserInput",
                "params": {
                    "threadId": "native-question",
                    "turnId": turn_id,
                    "itemId": "call-secret",
                    "questions": [
                        {
                            "id": "token",
                            "header": "Secret",
                            "question": "API token?",
                            "isOther": True,
                            "isSecret": True,
                            "options": [],
                        }
                    ],
                },
            })
            time.sleep(0.6)
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": "native-question",
                    "turn": {
                        "id": turn_id,
                        "status": "completed",
                        "items": [
                            {
                                "type": "agentMessage",
                                "id": "msg-follow-up",
                                "text": "follow-up received",
                                "phase": "final_answer",
                            }
                        ],
                    },
                },
            })
        else:
            time.sleep(0.2)
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": "native-question",
                    "turn": {
                        "id": turn_id,
                        "status": "completed",
                        "items": [
                            {
                                "type": "agentMessage",
                                "id": "msg-secret-follow-up",
                                "text": "secret follow-up received",
                                "phase": "final_answer",
                            }
                        ],
                    },
                },
            })
    elif request_id in (91, 92):
        record({"request": request_id, "frame": frame})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def write_fake_codex(directory: Path) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(
    master: int,
    transcript: bytearray,
    needle: str,
    timeout: float,
    width: int,
    height: int,
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        probe.pump(master, 0.1, transcript)
        text = screen_text(transcript, width, height)
        if needle in text:
            return text
    return None


def fail(
    evidence: Path,
    stage: str,
    message: str,
    transcript: bytearray,
    width: int,
    height: int,
    state_path: Path | None = None,
) -> None:
    (evidence / f"failure-{stage}.txt").write_text(screen_text(transcript, width, height) + "\n")
    if state_path is not None and state_path.is_file():
        (evidence / "failure-turns.jsonl").write_text(state_path.read_text())
    (evidence / "failure.json").write_text(
        json.dumps({"stage": stage, "message": message}, indent=2) + "\n"
    )
    raise RuntimeError(f"{stage}: {message}")


def run(binary: str, timeout: float, evidence: Path, width: int, height: int) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-question-followup-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    live_pid: int | None = None
    try:
        home.mkdir(parents=True)
        workdir.mkdir(parents=True)
        write_fake_codex(fake_bin)
        (home / "config.json").write_text(
            json.dumps(
                {
                    "defaultProvider": "codex",
                    "defaultMode": "single",
                    "codex": {"mode": "api", "api_key": SECRET},
                }
            )
            + "\n"
        )
        state_path = root / "turns.jsonl"
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_QUESTION_STATE"] = str(state_path)
        env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        executable = str(Path(binary).resolve())
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(workdir)
            os.execvpe(executable, [executable], env)
        live_pid = pid
        probe.set_size(master, width, height)
        transcript = bytearray()
        if wait_for(master, transcript, "Ask anything", timeout, width, height) is None:
            fail(evidence, "ready", "the TUI never became ready", transcript, width, height)
        probe.pump(master, 1.0, transcript)
        os.write(master, b"ask me a question\r")
        if wait_for(master, transcript, "Keep this question?", timeout, width, height) is None:
            fail(evidence, "question", "the question never appeared", transcript, width, height)
        if wait_for(master, transcript, "question unanswered", timeout, width, height) is None:
            fail(evidence, "settle", "the first turn never completed", transcript, width, height)
        probe.pump(master, 0.5, transcript)
        kept_screen = screen_text(transcript, width, height)
        (evidence / "screen-kept.txt").write_text(kept_screen + "\n")
        if "Keep this question?" not in kept_screen:
            fail(evidence, "kept", "the settled turn removed the question", transcript, width, height)
        os.write(master, b"\r")
        answered = wait_for(master, transcript, "follow-up received", timeout, width, height)
        if answered is None:
            fail(
                evidence,
                "follow-up",
                "the answer never reached a follow-up turn",
                transcript,
                width,
                height,
                state_path,
            )
        probe.pump(master, 0.5, transcript)
        after_screen = screen_text(transcript, width, height)
        (evidence / "screen-after.txt").write_text(after_screen + "\n")
        if "API token?" not in after_screen:
            fail(
                evidence,
                "secret-question",
                "the second turn did not leave its secret question",
                transcript,
                width,
                height,
                state_path,
            )
        (evidence / "screen-secret-kept.txt").write_text(after_screen + "\n")
        os.write(master, b"\r")
        probe.pump(master, 0.3, transcript)
        os.write(master, SECRET_ANSWER.encode() + b"\r")
        secret_answered = wait_for(
            master, transcript, "secret follow-up received", timeout, width, height
        )
        if secret_answered is None:
            fail(
                evidence,
                "secret-follow-up",
                "the secret answer never reached a follow-up turn",
                transcript,
                width,
                height,
                state_path,
            )
        probe.pump(master, 0.5, transcript)
        secret_screen = screen_text(transcript, width, height)
        (evidence / "screen-secret-after.txt").write_text(secret_screen + "\n")
        exit_code = probe.reap(pid, 5)
        live_pid = None

        records = []
        if state_path.is_file():
            for line in state_path.read_text().splitlines():
                try:
                    records.append(json.loads(line))
                except json.JSONDecodeError:
                    continue
        turns = [record["params"] for record in records if "turn" in record]
        live_answer = any(
            record.get("frame", {}).get("result", {}).get("answers")
            for record in records
            if "request" in record
        )
        prompts = []
        for turn in turns[:3]:
            inputs = turn.get("input") or []
            prompts.append(
                "\n".join(item.get("text", "") for item in inputs if isinstance(item, dict))
            )
        prompt = prompts[1] if len(prompts) >= 2 else ""
        secret_prompt = prompts[2] if len(prompts) >= 3 else ""
        conn = sqlite3.connect(home / "baton.sqlite")
        events = list(conn.execute("SELECT action FROM audit_events ORDER BY id"))
        stored = {
            turn: text
            for turn, text in conn.execute(
                "SELECT turn, text FROM messages WHERE role = 'user' ORDER BY turn"
            )
        }
        history = [row[0] for row in conn.execute("SELECT text FROM prompt_history")]
        conn.close()
        actions = [row[0] for row in events]
        checks = {
            "the question survives the settled turn": "Keep this question?" in kept_screen,
            "the answer starts a second turn": len(turns) >= 2,
            "the follow-up turn completes": "follow-up received" in after_screen,
            "the follow-up carries the envelope": "<send_user_message_question_reply>"
            in prompt,
            "the envelope names the question": "Keep this question?" in prompt,
            "the envelope names the answer": '"answer":"Answer later"' in prompt,
            "the expired request is not answered": not live_answer,
            "the transcript hides the raw markers": "send_user_message_question_reply"
            not in after_screen,
            "the transcript shows the answer": "Answer later" in after_screen,
            "the answer is audited": "question.answer" in actions,
            "no cancel is recorded": "question.cancel" not in actions,
            "the config secret never reaches the screen": SECRET not in after_screen,
            "the secret question survives its settled turn": "API token?" in after_screen,
            "the secret answer starts a third turn": len(turns) >= 3,
            "the secret reaches the provider": SECRET_ANSWER in secret_prompt,
            "the secret follow-up completes": "secret follow-up received" in secret_screen,
            "the transcript masks the secret answer": SECRET_ANSWER not in secret_screen
            and "***" in secret_screen,
            "the stored message masks the secret answer": "***" in stored.get(3, "")
            and SECRET_ANSWER not in stored.get(3, ""),
            "prompt history masks the secret answer": all(
                SECRET_ANSWER not in row for row in history
            ),
            "the TUI exits": exit_code in (0, -signal.SIGTERM),
        }
        result = {
            "passed": all(checks.values()),
            "binary": probe.binary_identity(Path(binary)),
            "checks": [{"name": name, "passed": ok} for name, ok in checks.items()],
            "turns": len(turns),
            "prompt": prompt,
            "secret_prompt": secret_prompt,
            "stored_turn_3": stored.get(3, ""),
            "prompt_history": history,
            "actions": actions,
            "evidence": str(evidence),
        }
        return result
    finally:
        if live_pid is not None:
            try:
                os.kill(live_pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            probe.reap(live_pid, 5)
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    evidence = Path(args.evidence_dir) / f"question-followup-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    result = run(args.binary, args.timeout, evidence, args.width, args.height)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for check in result["checks"]:
        print(("PASS" if check["passed"] else "FAIL"), check["name"])
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
