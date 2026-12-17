#!/usr/bin/env python3
"""Prove a code diff renders with syntax colors inside a change-tinted row."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

OLD = 'fn main() {\n    let answer = 1;\n    println!("{answer}");\n}\n'
NEW = 'fn main() {\n    let answer = 42; // proof\n    println!("{answer}");\n}\n'
ADDED = 'let answer = 42; // proof'
REMOVED = 'let answer = 1;'

# The TUI palette, as RGB foreground values.
SECONDARY = (196, 181, 253)
WARNING = (251, 191, 36)
SUCCESS = (134, 239, 172)
ERROR = (252, 165, 165)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time
from pathlib import Path

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    Path("src").mkdir(exist_ok=True)
    Path("src/lib.rs").write_text("""__NEW__""")
    Path("notes.txt").unlink()
    Path("src/new.rs").write_text("pub fn added() {}\n")
    Path("move-me.txt").rename("moved.txt")
    time.sleep(0.2)
    reply = "Edited src/lib.rs."
    print(json.dumps({
        "type": "stream_event",
        "session_id": "diff-typography",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "diff-typography",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
    break
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=56)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-diff-typography-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_config = root / "claude"
    for path in (home, workdir, bin_dir, claude_config):
        path.mkdir()
    (workdir / "src").mkdir()
    (workdir / "src/lib.rs").write_text(OLD)
    (workdir / "notes.txt").write_text("delete me\n")
    (workdir / "move-me.txt").write_text("move me\n")
    subprocess.run(["git", "init", "-q"], cwd=workdir, check=True)
    subprocess.run(
        ["git", "add", "src/lib.rs", "notes.txt", "move-me.txt"],
        cwd=workdir,
        check=True,
    )
    subprocess.run(
        [
            "git",
            "-c",
            "user.email=test@test",
            "-c",
            "user.name=test",
            "commit",
            "-q",
            "-m",
            "init",
        ],
        cwd=workdir,
        check=True,
    )
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE.replace("__NEW__", NEW))
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"diff-typography-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_config)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env.pop("NO_COLOR", None)
        env["VISUAL"] = "/bin/true"
        env["EDITOR"] = "/bin/true"
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--yolo",
                "--mode",
                "single",
                "-p",
                "claude",
                "-m",
                "claude-test",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        if not wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            raise RuntimeError("the TUI never became ready")
        os.write(master, b"update the answer\r")
        checks.append(
            (
                "diff header",
                wait_for_screen(master, "Edited 4 files", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.6, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        rendered = "\n".join(screen.lines())
        (evidence / "diff-screen.txt").write_text(rendered + "\n")
        (evidence / "transcript.bin").write_bytes(bytes(transcript))

        rows = screen.lines()
        added_row = next(
            (
                index
                for index, line in enumerate(rows)
                if "+" in line and ADDED in line
            ),
            None,
        )
        removed_row = next(
            (
                index
                for index, line in enumerate(rows)
                if "-" in line and REMOVED in line
            ),
            None,
        )
        checks.append(("added row", added_row is not None))
        checks.append(("removed row", removed_row is not None))
        checks.append(
            (
                "added file row",
                any("Added" in line and "new.rs" in line for line in rows),
            )
        )
        checks.append(
            (
                "deleted file row",
                any("Deleted" in line and "notes.txt" in line for line in rows),
            )
        )
        checks.append(("no dev null path", not any("/dev/null" in line for line in rows)))
        checks.append(
            (
                "moved file row",
                any(
                    "Moved" in line and "move-me.txt" in line and "moved.txt" in line
                    for line in rows
                ),
            )
        )
        checks.append(("reply once", rendered.count("Edited src/lib.rs.") == 1))

        if added_row is not None:
            line = rows[added_row]
            sign_x = line.index("+")
            keyword_x = line.index("let", sign_x + 1)
            number_x = line.index("42", keyword_x)
            checks.append(("added sign green", screen.cell_fg(sign_x, added_row) == SUCCESS))
            checks.append(("keyword color", screen.cell_fg(keyword_x, added_row) == SECONDARY))
            checks.append(("number color", screen.cell_fg(number_x, added_row) == WARNING))
            checks.append(
                (
                    "syntax colors differ",
                    len(
                        {
                            screen.cell_fg(keyword_x, added_row),
                            screen.cell_fg(number_x, added_row),
                            screen.cell_fg(sign_x, added_row),
                        }
                    )
                    == 3,
                )
            )
        if removed_row is not None:
            line = rows[removed_row]
            sign_x = line.index("-")
            checks.append(("removed sign red", screen.cell_fg(sign_x, removed_row) == ERROR))

        result = {"binary": binary_identity(binary), **dict(checks)}
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result))
        return 0 if all(flag for _, flag in checks) else 1
    finally:
        os.write(master, b"/quit\r")
        reap(pid, 5.0)


if __name__ == "__main__":
    sys.exit(main())
