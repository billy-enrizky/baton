#!/usr/bin/env python3
"""Drive multiline question answers and held Enter through the real TUI."""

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

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)


SHIFT_ENTER = b"\x1b[13;2u"
ALT_ENTER = b"\x1b[13;3u"
ENTER_REPEAT = b"\x1b[13;1:2u"

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import os
import sys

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


def complete(turn_id, text):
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
                        "id": f"msg-{turn_id}",
                        "text": text,
                        "phase": "final_answer",
                    }
                ],
            },
        },
    })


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
                    "itemId": "call-multiline",
                    "questions": [
                        {
                            "id": "note",
                            "header": "Note",
                            "question": "Add a note?",
                            "isOther": True,
                            "isSecret": False,
                            "options": [],
                        },
                    ],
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
                    "itemId": "call-two",
                    "questions": [
                        {
                            "id": "first",
                            "header": "One",
                            "question": "Pick one",
                            "isOther": False,
                            "isSecret": False,
                            "options": [{"label": "Alpha", "description": ""}],
                        },
                        {
                            "id": "second",
                            "header": "Two",
                            "question": "Pick two",
                            "isOther": False,
                            "isSecret": False,
                            "options": [{"label": "Gamma", "description": ""}],
                        },
                    ],
                },
            })
    elif request_id == 91:
        record(frame)
        complete("turn-1", "question answered")
    elif request_id == 92:
        record(frame)
        complete("turn-2", "two questions answered")
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def write_fake_codex(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)
    return path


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


def recorded_answers(state_path: Path) -> dict:
    answers: dict = {}
    if not state_path.is_file():
        return answers
    for line in state_path.read_text().splitlines():
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        result = frame.get("result", {})
        if isinstance(result, dict) and "answers" in result:
            answers.update(result["answers"])
    return answers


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

    root = Path(tempfile.mkdtemp(prefix="baton-question-multiline-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"question-multiline-{int(time.time())}-{os.getpid()}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    write_fake_codex(fake_bin)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "codex",
                "defaultMode": "single",
                "codex": {"mode": "api", "api_key": "sk-probe-1234567890"},
            }
        )
        + "\n"
    )
    state_path = root / "responses.jsonl"

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_QUESTION_STATE"] = str(state_path)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    missing: list[str] = []
    answers: dict = {}
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.5, transcript)
        os.write(master, b"ask me a question\r")
        if not wait_for_screen(
            master, "question 1/1", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the question card")
        if not wait_for_screen(
            master, "Add a note?", 8.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the question card did not render its prompt")
        pump(master, 0.3, transcript)

        os.write(master, b"\r")
        if not wait_for_screen(
            master, "answer:", 8.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the question card did not open the custom answer")

        os.write(master, b"\r")
        pump(master, 0.4, transcript)
        empty_text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-empty-submit.txt").write_text(empty_text + "\n")
        if "answer:" not in empty_text:
            missing.append("an empty submit kept the custom answer open")
        if recorded_answers(state_path):
            missing.append("an empty submit reached the provider")

        os.write(master, b"line one")
        os.write(master, SHIFT_ENTER)
        os.write(master, b"line two")
        os.write(master, ALT_ENTER)
        os.write(master, b"line three")
        pump(master, 0.5, transcript)
        typed_text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-typed-multiline.txt").write_text(typed_text + "\n")
        rows = typed_text.split("\n")
        row_indexes = []
        for expected in ("answer: line one", "line two", "line three_"):
            index = next((i for i, row in enumerate(rows) if expected in row), None)
            if index is None:
                missing.append(f"the multiline answer screen is missing {expected!r}")
            row_indexes.append(index)
        if None not in row_indexes and row_indexes != sorted(set(row_indexes)):
            missing.append(
                f"the multiline answer lines do not render on separate rows: {row_indexes}"
            )
        if "shift+enter newline" not in typed_text:
            missing.append("the custom answer footer does not name shift+enter")

        os.write(master, b"\r")
        if not wait_for_screen(
            master, "question answered", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the fake Codex server did not receive the multiline answer")
        pump(master, 0.4, transcript)
        answers.update(recorded_answers(state_path))
        (evidence / "screen-multiline-answered.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"ask again\r")
        if not wait_for_screen(
            master, "question 1/2", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the TUI did not show the second card")
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        if not wait_for_screen(
            master, "question 2/2", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the TUI did not advance to the second question")
        pump(master, 0.2, transcript)

        os.write(master, ENTER_REPEAT)
        pump(master, 0.5, transcript)
        held_text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-held-enter.txt").write_text(held_text + "\n")
        if "question 2/2" not in held_text:
            missing.append("a held Enter answered the second question")
        after_first = recorded_answers(state_path)
        if "second" in after_first:
            missing.append("a held Enter reached the provider for the second question")

        os.write(master, b"\r")
        if not wait_for_screen(
            master, "two questions answered", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the fake Codex server did not receive both answers")
        pump(master, 0.4, transcript)
        answers.update(recorded_answers(state_path))
        (evidence / "screen-two-answers.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        expected_note = "line one\nline two\nline three"
        if answers.get("note", {}).get("answers") != [expected_note]:
            missing.append(f"the multiline answer was {answers.get('note')!r}")
        if answers.get("first", {}).get("answers") != ["Alpha"]:
            missing.append(f"the first option answer was {answers.get('first')!r}")
        if answers.get("second", {}).get("answers") != ["Gamma"]:
            missing.append(f"the second option answer was {answers.get('second')!r}")
        passed = not missing
        if missing:
            error = f"missing checks: {missing}"
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if passed else b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        if state_path.is_file():
            shutil.copyfile(state_path, evidence / "responses.jsonl")
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "answers": answers,
            "missing": missing,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
