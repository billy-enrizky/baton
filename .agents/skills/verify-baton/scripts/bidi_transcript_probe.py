#!/usr/bin/env python3
"""Prove RTL transcript display keeps logical copy text in a real TUI.

The probe seeds a fake Claude reply with Hebrew and a balanced-parenthesis URL,
opens the TUI with BATON_BIDI=1, checks the visible screen is reordered, then
copies the transcript with F7 and reads the clipboard capture file. The copied
text must keep the original logical order rather than the reordered display.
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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size, wait_for  # noqa: E402

REPLY = (
    "שלום עולם\n\n"
    "שלום https://example.com/Foo_(bar) עולם"
)
VISUAL_LINE = "םלוע םולש"
VISUAL_URL_LINE = "םלוע https://example.com/Foo_(bar) םולש"
LOGICAL_LINE = "שלום עולם"
LOGICAL_URL_LINE = "שלום https://example.com/Foo_(bar) עולם"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

reply = __REPLY__
for _line in sys.stdin:
    print(json.dumps({
        "type": "stream_event",
        "session_id": "bidi-transcript-probe",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "bidi-transcript-probe",
        "usage": {"input_tokens": 1, "output_tokens": 10},
    }), flush=True)
    break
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


def wait_clipboard(path: Path, timeout: float) -> str:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if path.is_file():
            text = path.read_text(encoding="utf-8", errors="replace")
            if text:
                return text
        time.sleep(0.05)
    return ""


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=110)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-bidi-transcript-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    clipboard_file = root / "clipboard.txt"
    for path in (home, project, bin_dir, claude_home):
        path.mkdir(parents=True, exist_ok=True)

    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE.replace("__REPLY__", repr(REPLY)))
    fake.chmod(0o755)
    capture = root / "clipboard-capture"
    capture.write_text(
        "#!/usr/bin/env python3\n"
        "import sys\n"
        "from pathlib import Path\n"
        f"Path({str(clipboard_file)!r}).write_bytes(sys.stdin.buffer.read())\n"
    )
    capture.chmod(0o755)

    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("bidi transcript probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
    project = project.resolve()

    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        BATON_TEST_NO_AUTO_IMPORT="1",
        BATON_BIDI="1",
        CLAUDE_CONFIG_DIR=str(claude_home),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
        VISUAL="/bin/true",
        EDITOR="/bin/true",
        BATON_CLIPBOARD_COMMAND=str(capture),
    )
    seeded = subprocess.run(
        [
            str(binary),
            "exec",
            "-p",
            "claude",
            "-C",
            str(project),
            "seed the bidi transcript",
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
    accepted = json.loads(seeded.stdout)
    thread_id = accepted["thread_id"]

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
    copied = ""
    try:
        checks["ready"] = wait_for(master, "Ask anything", 20, transcript)
        pump(master, 1.0, transcript)
        checks["visual reorder"] = wait_screen(
            master, VISUAL_LINE, 5, transcript, args.width, args.height
        )
        checks["visual url line"] = wait_screen(
            master, VISUAL_URL_LINE, 5, transcript, args.width, args.height
        )
        os.write(master, b"\x1b[18~")
        checks["select mode"] = wait_screen(
            master, "transcript select", 5, transcript, args.width, args.height
        )
        os.write(master, b"v")
        pump(master, 0.2, transcript)
        os.write(master, b"\x1b[H")
        pump(master, 0.2, transcript)
        os.write(master, b"Y")
        checks["copy notice"] = wait_screen(
            master, "copied", 5, transcript, args.width, args.height
        )
        copied = wait_clipboard(clipboard_file, 5)
        checks["clipboard logical line"] = LOGICAL_LINE in copied
        checks["clipboard logical url"] = LOGICAL_URL_LINE in copied
        checks["clipboard has no visual text"] = VISUAL_LINE not in copied
    finally:
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        reap(pid, 5)

    try:
        evidence = Path(args.evidence_dir) / f"bidi-transcript-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        (evidence / "clipboard.txt").write_text(copied)
        summary = {
            "checks": checks,
            "binary": binary_identity(binary),
            "passed": all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "bidi-transcript-latest.path").write_text(
            str(evidence)
        )
        print(json.dumps(checks))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
