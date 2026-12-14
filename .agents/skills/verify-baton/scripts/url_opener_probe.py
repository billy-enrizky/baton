#!/usr/bin/env python3
"""Prove F7 transcript selection opens the first URL through BATON_OPEN_COMMAND."""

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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    unique_suffix,
    wait_for,
)

URL = "https://example.com/baton/url-opener?slice=1"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

reply = os.environ["BATON_URL_OPENER_REPLY"]
for _line in sys.stdin:
    print(json.dumps({
        "type": "stream_event",
        "session_id": "url-opener-probe",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "url-opener-probe",
        "usage": {"input_tokens": 1, "output_tokens": 8},
    }), flush=True)
    break
'''

FAKE_OPENER = '''#!/usr/bin/env python3
import json
import sys
from pathlib import Path

Path({target}).write_text(json.dumps(sys.argv[1:]))
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def read_opener_args(path: Path, timeout: float) -> list[str]:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            value = json.loads(path.read_text())
        except (OSError, json.JSONDecodeError):
            time.sleep(0.05)
            continue
        if isinstance(value, list):
            return [str(item) for item in value]
        time.sleep(0.05)
    return []


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-url-opener-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_home = home / "claude"
    codex_home = home / "codex"
    cursor_home = home / "cursor"
    grok_home = home / "grok"
    xdg_home = home / "xdg"
    for path in (home, project, bin_dir, claude_home, codex_home, cursor_home, grok_home, xdg_home):
        path.mkdir(parents=True, exist_ok=True)
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    opener_args = root / "opener-args.json"
    opener = bin_dir / "fake-opener"
    opener.write_text(FAKE_OPENER.format(target=json.dumps(str(opener_args))))
    opener.chmod(0o755)
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("url opener probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
    project = project.resolve()
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        CODEX_HOME=str(codex_home),
        CURSOR_HOME=str(cursor_home),
        GROK_HOME=str(grok_home),
        XDG_CONFIG_HOME=str(xdg_home),
        BATON_OPEN_COMMAND=str(opener),
        BATON_URL_OPENER_REPLY=f"Read [the guide]({URL}).",
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
        VISUAL="/bin/true",
        EDITOR="/bin/true",
        BATON_CLIPBOARD_COMMAND="cat",
    )
    seeded = subprocess.run(
        [
            str(binary),
            "exec",
            "-p",
            "claude",
            "-C",
            str(project),
            "seed the transcript",
            "--json",
        ],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if seeded.returncode != 0:
        print(seeded.stderr, file=sys.stderr)
        shutil.rmtree(root, ignore_errors=True)
        return 1
    thread_id = json.loads(seeded.stdout)["thread_id"]

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "-C", str(project), "-t", thread_id],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    opened_after = None
    opened_screen = ""
    opener_received: list[str] = []
    error = None
    try:
        checks["composer"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 1.0, transcript)
        checks["reply visible"] = wait_screen(
            master, "url-opener?slice=1", 10, transcript, args.width, args.height
        )
        os.write(master, b"\x1b[18~")
        checks["select mode"] = wait_screen(
            master, "transcript select", 5, transcript, args.width, args.height
        )
        checks["open hint"] = "o open" in screen_text(
            transcript, args.width, args.height
        )
        for attempt in range(1, 5):
            os.write(master, b"o")
            if wait_screen(
                master,
                f"opened {URL}",
                1,
                transcript,
                args.width,
                args.height,
            ):
                opened_after = attempt
                break
            os.write(master, b"\x1b[A")
            pump(master, 0.2, transcript)
        checks["opened notice"] = opened_after is not None
        opened_screen = screen_text(transcript, args.width, args.height)
        opener_received = read_opener_args(opener_args, 5)
        checks["one opener argument"] = len(opener_received) == 1
        checks["exact url"] = opener_received == [URL]
        os.write(master, b"y")
        checks["selection stayed active"] = wait_screen(
            master, "1 transcript line", 5, transcript, args.width, args.height
        )
    except Exception as failure:
        error = str(failure)
    finally:
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        reap(pid, 5)

    evidence = Path(args.evidence_dir) / f"url-opener-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        (evidence / "opened-screen.txt").write_text(opened_screen + "\n")
        (evidence / "opener-args.json").write_text(
            json.dumps(opener_received, indent=2) + "\n"
        )
        summary = {
            "checks": checks,
            "error": error,
            "opened_after": opened_after,
            "opener_received": opener_received,
            "binary": binary_identity(binary),
            "passed": error is None and all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "url-opener-latest.path").write_text(str(evidence))
        print(json.dumps(summary))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
