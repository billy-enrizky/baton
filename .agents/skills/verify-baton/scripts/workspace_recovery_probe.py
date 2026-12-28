#!/usr/bin/env python3
"""Prove a missing workspace folder pauses sends until restored or /move.

The fake Codex app-server records every turn/start with its cwd and prompt.
The probe sends one normal prompt, deletes the thread folder, proves Enter
pauses the send and keeps the prompt in the composer with the missing-folder
notice naming the path, restores the folder and proves the next Enter sends
the kept prompt, deletes the folder again and recovers with /move, then opens
/projects and proves the missing project row is marked. The CLI JSON and text
reports are checked for the same missing flag.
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

FAKE_CODEX = r"""#!/usr/bin/env python3
import json
import os
import sys

state_path = os.environ.get("BATON_WORKSPACE_STATE")
if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    if state_path:
        with open(state_path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(value) + "\n")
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
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"thread": {"id": "native-workspace", "path": None}},
        })
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        turn_id = f"turn-{turns}"
        params = frame.get("params", {})
        record({"turn": turn_id, "cwd": params.get("cwd"), "params": params})
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"turn": {"id": turn_id, "status": "inProgress"}},
        })
        text = f"reply {turns} from fake codex"
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-workspace",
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
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"""


def write_fake_codex(directory: Path) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)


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


def recorded_turns(state_path: Path) -> list[dict]:
    if not state_path.is_file():
        return []
    turns = []
    for line in state_path.read_text().splitlines():
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(frame, dict) and "turn" in frame:
            turns.append(frame)
    return turns


def turn_has_prompt(turn: dict, prompt: str) -> bool:
    return prompt in json.dumps(turn.get("params", {}))


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=44)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="bw-", dir="/tmp")).resolve()
    home = root / "home"
    work = root / "work"
    other = root / "other"
    gone = root / "gone"
    fake_bin = root / "bin"
    evidence = (
        Path(args.evidence_dir) / f"workspace-recovery-{int(time.time())}-{os.getpid()}"
    )
    for path in (home, work, other, gone):
        path.mkdir(parents=True, exist_ok=True)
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
    state_path = root / "turns.jsonl"

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
    env["BATON_WORKSPACE_STATE"] = str(state_path)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env.pop("NO_COLOR", None)

    seed = subprocess.run(
        [str(binary), "--cwd", str(gone), "new", "gone project"],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if seed.returncode != 0:
        print(f"cannot seed the gone project: {seed.stderr}", file=sys.stderr)
        return 2
    shutil.rmtree(gone)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    missing: list[str] = []
    checks: list[tuple[str, bool]] = []
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.2, transcript)

        os.write(master, b"first prompt\r")
        if not wait_for_screen(
            master, "reply 1 from fake codex", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the first turn did not complete")
        pump(master, 0.4, transcript)
        turns = recorded_turns(state_path)
        checks.append(("first turn recorded", len(turns) == 1))

        shutil.rmtree(work)
        os.write(master, b"blocked prompt\r")
        if not wait_for_screen(
            master, "workspace folder missing", 10.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the missing folder notice did not appear")
        pump(master, 0.4, transcript)
        text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-blocked.txt").write_text(text + "\n")
        checks.append(("notice names the folder", str(work) in text))
        checks.append(("prompt stays in the composer", "blocked prompt" in text))
        checks.append(("no turn reached the fake server", len(recorded_turns(state_path)) == 1))
        checks.append(("nothing recorded from the blocked Enter", len(recorded_turns(state_path)) == 1))

        work.mkdir()
        if not wait_for_screen(
            master, "workspace folder is back", 10.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the restored folder hint did not appear")
        pump(master, 0.3, transcript)
        (evidence / "screen-restored.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, b"\r")
        if not wait_for_screen(
            master, "reply 2 from fake codex", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the restored folder did not send the kept prompt")
        pump(master, 0.4, transcript)
        turns = recorded_turns(state_path)
        restored_sent = len(turns) == 2 and turn_has_prompt(turns[1], "blocked prompt")
        checks.append(("restored folder sends the kept prompt", restored_sent))
        checks.append(("restored turn uses the work folder", turns[1].get("cwd") == str(work)))
        (evidence / "screen-restored-sent.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        shutil.rmtree(work)
        os.write(master, b"second blocked\r")
        if not wait_for_screen(
            master, "workspace folder missing", 10.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the second missing folder notice did not appear")
        pump(master, 0.3, transcript)
        checks.append(
            ("second blocked Enter stays out of the engine", len(recorded_turns(state_path)) == 2)
        )

        os.write(master, b"\x15")
        os.write(master, f"/move {other}\r".encode())
        if not wait_for_screen(
            master, "moved thread to", 10.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the /move notice did not appear")
        pump(master, 0.4, transcript)
        moved_text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-moved.txt").write_text(moved_text + "\n")
        checks.append(("move clears the missing hint", "workspace folder missing" not in moved_text))

        os.write(master, b"after move\r")
        if not wait_for_screen(
            master, "reply 3 from fake codex", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the moved thread did not send")
        pump(master, 0.4, transcript)
        turns = recorded_turns(state_path)
        moved_sent = len(turns) == 3 and turn_has_prompt(turns[2], "after move")
        checks.append(("moved thread sends", moved_sent))
        checks.append(("moved turn uses the other folder", turns[2].get("cwd") == str(other)))

        os.write(master, b"/projects\r")
        if not wait_for_screen(
            master, "projects |", 10.0, args.width, args.height, transcript
        ):
            raise RuntimeError("the projects picker did not open")
        pump(master, 0.4, transcript)
        projects_text = screen_text(transcript, args.width, args.height)
        (evidence / "screen-projects.txt").write_text(projects_text + "\n")
        checks.append(
            (
                "projects picker lists the gone project",
                "gone" in projects_text and str(gone) in projects_text,
            )
        )
        checks.append(("projects picker marks the missing root", "| missing" in projects_text))
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)

        listing = subprocess.run(
            [str(binary), "projects", "--json"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        (evidence / "projects.json").write_text(listing.stdout + "\n")
        (evidence / "projects.stderr.txt").write_text(listing.stderr + "\n")
        checks.append(("projects --json exits 0", listing.returncode == 0))
        value = json.loads(listing.stdout) if listing.returncode == 0 else {}
        rows = value.get("projects", [])
        gone_rows = [row for row in rows if row.get("path") == str(gone)]
        other_rows = [row for row in rows if row.get("path") == str(other)]
        checks.append(("projects --json marks the gone root", bool(gone_rows) and gone_rows[0].get("missing") is True))
        checks.append(("projects --json keeps a ready root unmarked", bool(other_rows) and other_rows[0].get("missing") is False))
        plain = subprocess.run(
            [str(binary), "projects"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        (evidence / "projects.txt").write_text(plain.stdout + "\n")
        checks.append(("projects text exits 0", plain.returncode == 0))
        checks.append(("projects text shows missing", "missing" in plain.stdout))

        missing = [name for name, ok in checks if not ok]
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
            shutil.copyfile(state_path, evidence / "turns.jsonl")
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "checks": len(checks),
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
