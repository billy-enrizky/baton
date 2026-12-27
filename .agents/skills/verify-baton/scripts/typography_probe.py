#!/usr/bin/env python3
"""Prove the transcript typography in a real TUI turn."""

from __future__ import annotations

import argparse
import json
import os
import pty
import re
import sqlite3
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

LONG_WORD = "hypercalifragilisticexpialidocious"
LONG_PARAGRAPH = ("alpha " * 18).strip() + " " + LONG_WORD + " tail"
LONG_LIST = (
    "- alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu "
    "xi omicron pi rho sigma tau upsilon phi chi psi omega"
)
REPLY = """# Formatting

## Result

### Use `baton` and **models**

This paragraph was wrapped early
by the fake harness.

__LONG_PARAGRAPH__

| Name | Value |
| --- | --- |
| **alpha** | `1` |
| 浙江 | [docs](docs) |

- **fast** response
__LONG_LIST__
- [x] syntax highlighting
- [src/main.rs](src/main.rs)
- top bullet
  - nested bullet
    - deep bullet
1. first numbered
2. second numbered
  1. sub numbered

**run `baton` now** and ***strong emphasis*** and [the `guide` page](https://baton.openbrowser.me)

Read <https://baton.openbrowser.me/docs> now.

```rust
fn main() {
    let answer = 42; // proof
    let long_code = "START_OF_LONG_CODE___________________________________________________________END_OF_LONG_CODE";
}
```
"""

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

reply = """__REPLY__"""

for _line in sys.stdin:
    time.sleep(1.2)
    print(json.dumps({
        "type": "stream_event",
        "session_id": "typography-claude",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    }), flush=True)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "typography-claude",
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


def composer_tinted(transcript, prefix, color, length, width, height):
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    for y, line in enumerate(screen.lines()):
        if line.startswith("│" + prefix):
            values = [screen.cell_fg(1 + offset, y) for offset in range(length)]
            return values == [color] * length
    return False


def screen_tinted(transcript, needle, offset, length, color, width, height, occurrence=0):
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    seen = 0
    for y, line in enumerate(screen.lines()):
        start = 0
        while True:
            x = line.find(needle, start)
            if x < 0:
                break
            if seen == occurrence:
                values = [screen.cell_fg(x + offset + index, y) for index in range(length)]
                return values == [color] * length
            seen += 1
            start = x + 1
    return False


def wait_for_screen_tint(
    master, transcript, needle, offset, length, color, width, height, timeout, occurrence=0
):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if screen_tinted(
            transcript, needle, offset, length, color, width, height, occurrence
        ):
            return True
    return False


def wait_for_tint(master, transcript, prefix, color, length, width, height, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if composer_tinted(transcript, prefix, color, length, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=60)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-typography-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude = root / "claude"
    for path in (home, workdir, bin_dir, claude):
        path.mkdir()
    fake = bin_dir / "claude"
    fake_script = (
        FAKE_CLAUDE.replace("__REPLY__", REPLY)
        .replace("__LONG_PARAGRAPH__", LONG_PARAGRAPH)
        .replace("__LONG_LIST__", LONG_LIST)
    )
    fake.write_text(fake_script)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (workdir / "README.md").write_text("typography probe\n")

    evidence = Path(args.evidence_dir) / f"typography-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["CLAUDE_CONFIG_DIR"] = str(claude)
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
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        for character in "/goal":
            os.write(master, character.encode())
            pump(master, 0.05, transcript)
        checks.append(
            (
                "composer command tint",
                wait_for_tint(
                    master,
                    transcript,
                    "/goal",
                    (240, 198, 116),
                    5,
                    args.width,
                    args.height,
                    args.timeout,
                ),
            )
        )
        for _ in range(5):
            os.write(master, b"\x7f")
            pump(master, 0.05, transcript)
        for character in "@README.md":
            os.write(master, character.encode())
            pump(master, 0.05, transcript)
        checks.append(
            (
                "composer mention tint",
                wait_for_tint(
                    master,
                    transcript,
                    "@README.md",
                    (196, 181, 253),
                    9,
                    args.width,
                    args.height,
                    args.timeout,
                ),
            )
        )
        for _ in range(10):
            os.write(master, b"\x7f")
            pump(master, 0.05, transcript)
        for character in "https://baton.openbrowser.me":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        checks.append(
            (
                "composer link tint",
                wait_for_tint(
                    master,
                    transcript,
                    "https://baton.openbrowser.me",
                    (196, 181, 253),
                    len("https://baton.openbrowser.me"),
                    args.width,
                    args.height,
                    args.timeout,
                ),
            )
        )
        for _ in range(len("https://baton.openbrowser.me")):
            os.write(master, b"\x7f")
            pump(master, 0.02, transcript)
        for character in "`cargo test`":
            os.write(master, character.encode())
            pump(master, 0.02, transcript)
        checks.append(
            (
                "composer backtick delimiter tint",
                wait_for_screen_tint(
                    master,
                    transcript,
                    "`cargo",
                    0,
                    1,
                    (148, 163, 184),
                    args.width,
                    args.height,
                    args.timeout,
                ),
            )
        )
        checks.append(
            (
                "composer inline code tint",
                wait_for_screen_tint(
                    master,
                    transcript,
                    "cargo test",
                    0,
                    len("cargo test"),
                    (196, 181, 253),
                    args.width,
                    args.height,
                    args.timeout,
                ),
            )
        )
        for _ in range(len("`cargo test`")):
            os.write(master, b"\x7f")
            pump(master, 0.02, transcript)
        for character in "show the formatting":
            os.write(master, character.encode())
            pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks.append(("turn completed", wait_for_screen(master, "let answer = 42; // proof", args.timeout, transcript, args.width, args.height)))
        time.sleep(1.0)
        pump(master, 0.2, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        checks.append(("user gutter", "› show the formatting" in rendered))
        checks.append(
            (
                "heading level colors",
                screen_tinted(transcript, "Formatting", 0, 10, (240, 198, 116), args.width, args.height)
                and screen_tinted(transcript, "Result", 0, 6, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "Use baton", 0, 3, (229, 231, 235), args.width, args.height)
                and screen_tinted(transcript, "Use baton", 4, 5, (196, 181, 253), args.width, args.height),
            )
        )
        checks.append(
            (
                "nested bullet colors",
                screen_tinted(transcript, "• fast", 0, 1, (240, 198, 116), args.width, args.height)
                and screen_tinted(transcript, "◦ nested", 0, 1, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "▪ deep", 0, 1, (148, 163, 184), args.width, args.height),
            )
        )
        checks.append(
            (
                "ordered and sub-numbered colors",
                screen_tinted(transcript, "1. first", 0, 2, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "2. second", 0, 2, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "1. sub", 0, 2, (240, 198, 116), args.width, args.height),
            )
        )
        checks.append(
            (
                "link and table colors",
                screen_tinted(transcript, "the guide page", 0, len("the guide page"), (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "Name", 0, 4, (240, 198, 116), args.width, args.height),
            )
        )
        checks.append(
            (
                "code block token colors",
                screen_tinted(transcript, "rust ", 0, 4, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "let answer", 0, 3, (196, 181, 253), args.width, args.height)
                and screen_tinted(transcript, "42", 0, 2, (251, 191, 36), args.width, args.height)
                and screen_tinted(transcript, "// proof", 0, 8, (148, 163, 184), args.width, args.height),
            )
        )
        checks.append(("assistant label", rendered.count("claude claude-test") == 1))
        checks.append(
            (
                "assistant body gutter",
                any(line.startswith("  This paragraph was wrapped early") for line in rendered.splitlines()),
            )
        )
        checks.append(
            (
                "paragraph reflow once",
                rendered.count("This paragraph was wrapped early by the fake harness.") == 1,
            )
        )
        checks.append(
            (
                "long word stays whole",
                any(LONG_WORD in line for line in rendered.splitlines()),
            )
        )
        checks.append(
            (
                "list continuation indents",
                any(
                    line.startswith("    ") and "psi omega" in line
                    for line in rendered.splitlines()
                ),
            )
        )
        checks.append(("heading marker stripped", "## Result" not in rendered and "# Formatting" not in rendered))
        checks.append(
            (
                "heading levels visible",
                "Formatting" in rendered and "Result" in rendered,
            )
        )
        checks.append(
            (
                "heading inline markup",
                "Use baton and models" in rendered
                and "`baton`" not in rendered
                and "**models**" not in rendered,
            )
        )
        checks.append(("task checkbox", "☑ syntax highlighting" in rendered))
        checks.append(("inline table header", "Name" in rendered and "Value" in rendered))
        checks.append(("inline table grid", "┼" in rendered))
        checks.append(("inline table bold", "alpha" in rendered and "**" not in rendered))
        checks.append(("inline table code", "1" in rendered and "`" not in rendered))
        checks.append(
            (
                "inline table unicode",
                any("浙" in line and "江" in line for line in rendered.splitlines()),
            )
        )
        checks.append((
            "inline table link once",
            "docs" in rendered and "docs)" not in rendered and "](" not in rendered,
        ))
        checks.append(("file link once", rendered.count("src/main.rs") == 1 and "(src/main.rs)" not in rendered))
        checks.append(("nested emphasis plain", "run baton now" in rendered and "strong emphasis" in rendered))
        checks.append(("nested emphasis strips markers", "***" not in rendered and "`baton`" not in rendered))
        checks.append(
            (
                "link label parses inline code",
                "the guide page (https://baton.openbrowser.me)" in rendered,
            )
        )
        checks.append(
            (
                "autolink drops its brackets",
                "read https://baton.openbrowser.me/docs now" in rendered.lower()
                and "<https" not in rendered,
            )
        )
        checks.append(
            (
                "code language",
                any(line.strip().startswith("rust ") for line in rendered.splitlines()),
            )
        )
        checks.append(("code body once", rendered.count("let answer = 42; // proof") == 1))
        checks.append(("long code line wraps", "END_OF_LONG_CODE" in rendered))
        status = rendered.splitlines()[-1] if rendered.splitlines() else ""
        checks.append(("status keeps the project leaf", "project" in status))
        checks.append(("status names the thread", "show the" in status))
        checks.append(("status labels the input count", " input" in status))
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    (evidence / "transcript.bin").write_bytes(bytes(transcript))
    assistant_messages = None
    try:
        connection = sqlite3.connect(f"file:{home / 'baton.sqlite'}?mode=ro", uri=True)
        try:
            assistant_messages = int(
                connection.execute(
                    "SELECT count(*) FROM messages WHERE role = 'assistant'"
                ).fetchone()[0]
            )
        finally:
            connection.close()
    except sqlite3.Error:
        assistant_messages = None
    # The footer is covered by the unit test
    # `tui::tests::an_assistant_turn_shows_how_long_it_worked`. The PTY screen
    # can settle on the live suffix before the stored row that carries it.
    checks.append(("one stored assistant message", assistant_messages == 1))
    summary = {
        "checks": {name: ok for name, ok in checks},
        "assistant_messages": assistant_messages,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "typography-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
