#!/usr/bin/env python3
"""Prove a long composer line wraps instead of scrolling sideways."""

from __future__ import annotations

import argparse
import json
import os
import pty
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


FAKE_CODEX = '''#!/usr/bin/env python3
import json
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-wrap", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(width: int, height: int, transcript: bytearray) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(fd, needle, timeout, width, height, transcript):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        if needle in screen_text(width, height, transcript):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=60)
    parser.add_argument("--height", type=int, default=24)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-composer-wrap-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"composer-wrap-probe-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    fake_bin.mkdir(parents=True, exist_ok=True)
    codex = fake_bin / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    exit_code = None
    reaped = False
    error = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        text = "WRAPSTART" + ("x" * 70) + "WRAPEND"
        for character in text:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        if not wait_for_screen(
            master, "WRAPEND", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the typed tail did not render")
        screen = screen_text(args.width, args.height, transcript)
        lines = screen.splitlines()
        start_row = next(
            (index for index, line in enumerate(lines) if "WRAPSTART" in line), None
        )
        end_row = next(
            (index for index, line in enumerate(lines) if "WRAPEND" in line), None
        )
        checks.append(("start visible", start_row is not None))
        checks.append(("end visible", end_row is not None))
        checks.append(
            (
                "tail on a later row",
                start_row is not None and end_row is not None and end_row > start_row,
            )
        )
        status_row = next(
            (index for index, line in enumerate(lines) if "cache n/a" in line), None
        )
        checks.append(
            (
                "composer grew above the status row",
                end_row is not None and status_row is not None and end_row < status_row,
            )
        )
        (evidence / "wrap-screen.txt").write_text(screen + "\n")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        wide = "界" * 40
        for character in wide:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        deadline = time.time() + args.timeout
        wide_screen = screen_text(args.width, args.height, transcript)
        while wide_screen.count("界") < len(wide) and time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            wide_screen = screen_text(args.width, args.height, transcript)
            time.sleep(0.05)
        if wide_screen.count("界") < 1:
            raise RuntimeError("the wide composer line did not render")
        wide_rows = [line for line in wide_screen.splitlines() if "界" in line]
        checks.append(("wide glyphs wrap", len(wide_rows) >= 2))
        (evidence / "wide-screen.txt").write_text(wide_screen + "\n")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        os.write(master, b"\x03")
        pump(master, 0.2, transcript)
        os.write(master, b"\x03")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        reaped = True
        passed = exit_code == 0 and all(ok for _, ok in checks)
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        passed = False
    finally:
        if not reaped:
            try:
                os.write(master, b"\x1b/quit\r")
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
    summary = {
        "checks": {name: ok for name, ok in checks},
        "passed": passed,
        "error": error,
        "exit_code": exit_code,
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    (Path(args.evidence_dir) / "composer-wrap-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
