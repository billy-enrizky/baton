#!/usr/bin/env python3
"""Prove /copy offers Codex-style response targets and copies their exact bytes.

The fake Codex app server returns one Markdown response with prose, a fenced
Python block carrying an info string, a nested blockquote with its own fenced
Shell block, a CRLF PowerShell block, and a tilde fence carrying an ANSI color.
The probe opens `/copy`, checks the labels and 72-grapheme previews, then
copies every target through the real TUI and verifies the clipboard script's
exact bytes. It also proves Escape cancels without copying and a clipboard
failure keeps the picker open without losing the selection.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shlex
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

CYAN = "\u001b[32m"
RESET = "\u001b[0m"
RESPONSE = (
    "Intro paragraph with **bold** text.\n\n"
    "```python title=example\nprint('hello')\nprint('world')\n```\n\n"
    "> outer **bold**\n> > inner *quote*\n> ```sh\n> echo nested\n> ```\n\n"
    "```powershell\r\nGet-Item .\r\nWrite-Output ok\r\n```\r\n\r\n"
    f"~~~\nplain({CYAN}ok{RESET})\n~~~\n"
)
WHOLE = RESPONSE.replace(CYAN, "").replace(RESET, "")
PYTHON_CODE = "print('hello')\nprint('world')\n"
BLOCKQUOTE = "outer **bold**\n> inner *quote*\n```sh\necho nested\n```\n"
SHELL_CODE = "echo nested\n"
POWERSHELL_CODE = "Get-Item .\r\nWrite-Output ok\r\n"
PLAIN_CODE = "plain(ok)\n"

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

reply = __REPLY__


def send(value):
    print(json.dumps(value), flush=True)


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn_id = "turn-" + str(os.getpid())
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-t1",
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "m-copy", "text": reply}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_screen_without(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
        if needle not in screen_text(transcript, width, height):
            return True
        time.sleep(0.05)
    return False


def wait_for_stable_screen(master, needles, timeout, transcript, width, height, settle=0.15):
    """Wait until every needle is on screen and no new frame bytes arrive for settle seconds."""
    deadline = time.time() + timeout
    last_change = time.time()
    while time.time() < deadline:
        data = read_available(master)
        if data:
            transcript.extend(data)
            last_change = time.time()
        text = screen_text(transcript, width, height)
        if all(needle in text for needle in needles) and time.time() - last_change >= settle:
            return text
        time.sleep(0.02)
    return None


def open_picker(master, transcript, args):
    os.write(master, b"/copy\r")
    return (
        wait_for_stable_screen(
            master,
            ("copy to clipboard (6)", "Code block | plain(ok)"),
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        is not None
    )


def select_and_copy(master, transcript, args, downs: int | None = None, ups: int = 0, expect=()):
    if not open_picker(master, transcript, args):
        raise RuntimeError("copy picker did not open")
    for _ in range(downs or 0):
        os.write(master, b"\x1b[B")
        pump(master, 0.03, transcript)
    for _ in range(ups):
        os.write(master, b"\x1b[A")
        pump(master, 0.03, transcript)
    os.write(master, b"\r")
    for needle in expect:
        if not wait_for_screen(
            master, needle, args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError(f"missing notice: {needle}")


def read_capture(path: Path) -> bytes:
    return path.read_bytes() if path.exists() else b""


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-copy-targets-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (home / "config.json").write_text(
        '{"defaultProvider":"codex","defaultMode":"single"}\n'
    )

    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX.replace("__REPLY__", json.dumps(RESPONSE)))
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        f"#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)

    capture = root / "clipboard.capture"
    fail_flag = root / "clipboard.fail"
    clipboard = root / "clipboard-capture.sh"
    clipboard.write_text(
        "#!/bin/sh\n"
        'if [ -f "$BATON_CLIPBOARD_FAIL" ]; then exit 1; fi\n'
        'cat > "$BATON_CLIPBOARD_CAPTURE"\n'
    )
    clipboard.chmod(0o755)

    (repo / "a.txt").write_text("base\n")
    git_env = dict(os.environ)
    git_env["GIT_CONFIG_NOSYSTEM"] = "1"
    git_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
    (root / "gitconfig").write_text("")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess.run(command, cwd=repo, env=git_env, check=True, capture_output=True)

    evidence = Path(args.evidence_dir) / f"copy-targets-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["BATON_CLIPBOARD_COMMAND"] = str(clipboard)
        env["BATON_CLIPBOARD_CAPTURE"] = str(capture)
        env["BATON_CLIPBOARD_FAIL"] = str(fail_flag)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error: str | None = None
    exit_code: int | None = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 0.4, transcript)

        for character in "show the copy targets":
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "assistant response renders before /copy",
                wait_for_screen(
                    master,
                    "Intro paragraph with bold text.",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        pump(master, 0.4, transcript)

        if not open_picker(master, transcript, args):
            raise RuntimeError("copy picker did not open")
        picker_screen = screen_text(transcript, args.width, args.height)
        (evidence / "picker-screen.txt").write_text(picker_screen + "\n")
        checks.append(
            (
                "picker lists whole response, languages, blockquote, and plain fence",
                all(
                    needle in picker_screen
                    for needle in (
                        "copy to clipboard (6) | enter copies | esc close",
                        "❯ Whole response | Intro paragraph with **bold** text.",
                        "python code | print('hello')",
                        "Blockquote | outer **bold**",
                        "sh code | echo nested",
                        "powershell code | Get-Item .",
                        "Code block | plain(ok)",
                    )
                ),
            )
        )
        checks.append(
            (
                "picker paints one cursor on the selected row",
                picker_screen.count("❯") == 1,
            )
        )

        os.write(master, b"\x1b[A")
        pump(master, 0.05, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "Up wraps to the plain fence and copies it with ANSI stripped",
                wait_for_screen(
                    master,
                    "copied code block",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and read_capture(capture) == PLAIN_CODE.encode(),
            )
        )

        capture.unlink(missing_ok=True)
        select_and_copy(
            master,
            transcript,
            args,
            downs=1,
            expect=("copied python code",),
        )
        checks.append(
            (
                "python code copies exact fence bytes without metadata",
                read_capture(capture) == PYTHON_CODE.encode(),
            )
        )

        capture.unlink(missing_ok=True)
        select_and_copy(
            master,
            transcript,
            args,
            downs=2,
            expect=("copied blockquote",),
        )
        checks.append(
            (
                "blockquote strips one top-level prefix and keeps nested Markdown",
                read_capture(capture) == BLOCKQUOTE.encode(),
            )
        )

        capture.unlink(missing_ok=True)
        select_and_copy(
            master,
            transcript,
            args,
            downs=3,
            expect=("copied sh code",),
        )
        checks.append(
            (
                "nested code inside the quote copies its own source",
                read_capture(capture) == SHELL_CODE.encode(),
            )
        )

        capture.unlink(missing_ok=True)
        select_and_copy(
            master,
            transcript,
            args,
            downs=4,
            expect=("copied powershell code",),
        )
        checks.append(
            (
                "CRLF fenced code preserves both line endings",
                read_capture(capture) == POWERSHELL_CODE.encode(),
            )
        )

        capture.unlink(missing_ok=True)
        select_and_copy(
            master,
            transcript,
            args,
            downs=1,
            ups=1,
            expect=("copied whole response",),
        )
        whole = read_capture(capture)
        checks.append(
            (
                "whole response copies sanitized Markdown with original order",
                whole == WHOLE.encode() and b"\x1b" not in whole,
            )
        )
        (evidence / "whole-response.md").write_bytes(whole)

        capture.unlink(missing_ok=True)
        if not open_picker(master, transcript, args):
            raise RuntimeError("copy picker did not reopen for Escape")
        os.write(master, b"\x1b")
        checks.append(
            (
                "Escape closes the picker without writing the clipboard",
                wait_for_screen_without(
                    master,
                    "copy to clipboard (6)",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and not capture.exists(),
            )
        )

        capture.unlink(missing_ok=True)
        fail_flag.write_text("fail\n")
        if not open_picker(master, transcript, args):
            raise RuntimeError("copy picker did not reopen for failure")
        os.write(master, b"\x1b[B")
        pump(master, 0.05, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "clipboard failure reports the target and keeps the picker open",
                wait_for_screen(
                    master,
                    "cannot copy python code",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and "copy to clipboard (6)" in screen_text(
                    transcript, args.width, args.height
                )
                and not capture.exists(),
            )
        )
        fail_flag.unlink(missing_ok=True)
        os.write(master, b"\r")
        checks.append(
            (
                "retry after the clipboard failure copies the same selection",
                wait_for_screen(
                    master,
                    "copied python code",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                )
                and read_capture(capture) == PYTHON_CODE.encode(),
            )
        )
        (evidence / "final-screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        try:
            os.write(master, b"\x03\x03")
            pump(master, 0.5, transcript)
        except OSError:
            pass
    finally:
        if exit_code is None:
            try:
                os.write(master, b"/quit\r")
                pump(master, 0.3, transcript)
            except OSError:
                pass
            try:
                exit_code = reap(pid, 5)
            except (ChildProcessError, OSError):
                pass
        try:
            os.close(master)
        except OSError:
            pass
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        (evidence / "transcript.raw").write_bytes(transcript)
        failed = [name for name, ok in checks if not ok]
        passed = error is None and exit_code == 0 and not failed
        if error is None and failed:
            error = "failed checks: " + ", ".join(failed)
        summary = {
            "passed": passed,
            "binary": binary_identity(binary),
            "checks": [{"name": name, "ok": ok} for name, ok in checks],
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
