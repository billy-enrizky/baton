#!/usr/bin/env python3
"""Prove a clean turn still records a checkpoint when Git replacement refs exist."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

PROMPT = "Edit app.txt to say 'agent changed'. Reply with exactly REPLACEMENT_OK when done."

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
from pathlib import Path

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    Path("app.txt").write_text("agent changed\n")
    print(json.dumps({
        "type": "stream_event",
        "session_id": "replacement-ref",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "Edited app.txt."},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "Edited app.txt.",
        "session_id": "replacement-ref",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


def git(cwd: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *args],
        cwd=cwd,
        text=True,
        capture_output=True,
        check=check,
    )


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(
    master: int,
    needles: tuple[str, ...],
    timeout: float,
    transcript: bytearray,
    width: int,
    height: int,
) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        rendered = screen_text(transcript, width, height)
        for needle in needles:
            if needle in rendered:
                return needle
    return None


def wait_until_absent(
    master: int,
    needles: tuple[str, ...],
    timeout: float,
    transcript: bytearray,
    width: int,
    height: int,
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        rendered = screen_text(transcript, width, height)
        if all(needle not in rendered for needle in needles):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--label", required=True)
    parser.add_argument("--evidence-dir", required=True)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=42)
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir)
    evidence.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="baton-replacement-ref-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_config = root / "claude"
    for path in (home, workdir, bin_dir, claude_config):
        path.mkdir()

    (workdir / "app.txt").write_text("original\n")
    git(workdir, "init", "-q", "-b", "main")
    git(workdir, "add", "app.txt")
    git(
        workdir,
        "-c",
        "user.email=test@test",
        "-c",
        "user.name=test",
        "commit",
        "-q",
        "-m",
        "original",
    )
    tree = git(workdir, "rev-parse", "HEAD^{tree}").stdout.strip()
    blob = git(workdir, "rev-parse", "HEAD:app.txt").stdout.strip()
    git(workdir, "replace", "-f", tree, blob)
    plain_status = git(workdir, "status", "--porcelain=v2", "--branch", check=False)
    replacement_refs = git(
        workdir,
        "for-each-ref",
        "refs/replace",
        "--format=%(refname) %(objectname)",
    ).stdout

    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    fixture = {
        "tree": tree,
        "blob": blob,
        "replacement_refs": replacement_refs.splitlines(),
        "plain_git_status_exit": plain_status.returncode,
        "plain_git_status_stderr": plain_status.stderr.strip(),
    }
    (evidence / f"{args.label}-fixture.json").write_text(json.dumps(fixture, indent=2) + "\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_config)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    result: dict[str, object] = {"label": args.label, "binary": binary_identity(binary)}
    try:
        result["ready"] = wait_for_screen(
            master, ("Ask anything",), args.timeout, transcript, args.width, args.height
        ) is not None
        pump(master, 0.4, transcript)
        (evidence / f"{args.label}-ready.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        os.write(master, PROMPT.encode() + b"\r")
        deadline = time.time() + args.timeout
        edited = False
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if (workdir / "app.txt").read_text() == "agent changed\n":
                edited = True
                break
        result["edited"] = edited

        result["idle"] = wait_until_absent(
            master,
            ("enter steers the live turn", "Thinking"),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        pump(master, 0.6, transcript)

        os.write(master, b"/review\r")
        review_screen = wait_for_screen(
            master,
            ("review turn 1", "no turn diff yet"),
            5.0,
            transcript,
            args.width,
            args.height,
        )
        pump(master, 0.4, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        (evidence / f"{args.label}-review.txt").write_text(rendered + "\n")
        (evidence / f"{args.label}-transcript.raw").write_bytes(bytes(transcript))

        result["review_screen"] = review_screen
        result["review_opened"] = "review turn 1" in rendered
        result["diff_shown"] = "+ agent changed" in rendered and "- original" in rendered
        result["no_diff_notice"] = "no turn diff yet" in rendered

        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.4, transcript)
        result["exit_code"] = reap(pid, 5.0)

        conn = sqlite3.connect(home / "baton.sqlite")
        checkpoints = list(
            conn.execute("SELECT turn, git_ref FROM checkpoints ORDER BY turn")
        )
        conn.close()
        result["checkpoints"] = checkpoints
        result["passed"] = bool(
            result["ready"]
            and result["edited"]
            and result["idle"]
            and result["review_opened"]
            and result["diff_shown"]
            and len(checkpoints) == 1
            and result["exit_code"] == 0
        )
        result["key_path"] = [
            "wait for Ask anything",
            f"type {PROMPT!r}",
            "press Enter",
            "wait for app.txt to contain agent changed",
            "wait for Ask anything",
            "type /review",
            "press Enter",
            "press Esc",
            "type /quit",
            "press Enter",
        ]
        (evidence / f"{args.label}-summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result, indent=2))
        return 0 if result["passed"] else 1
    except Exception as error:  # noqa: BLE001 - preserve the screen before failing
        result["error"] = str(error)
        result["screen"] = screen_text(transcript, args.width, args.height)
        (evidence / f"{args.label}-summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result, indent=2))
        return 1
    finally:
        try:
            os.kill(pid, 9)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
