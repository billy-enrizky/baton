#!/usr/bin/env python3
"""Drive a baton TUI through a PTY, capture a full screen, and preserve evidence."""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

def unique_suffix() -> str:
    """Parallel probes in the same second must not share an evidence folder."""
    return f"{int(time.time())}-{os.getpid()}"


def binary_identity(binary: Path) -> dict[str, str | bool | None]:
    identity: dict[str, str | bool | None] = {
        "path": str(binary),
        "sha256": None,
        "version": None,
        "binary_commit": None,
        "repo_commit": None,
        "provenance_match": None,
    }
    try:
        identity["sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
    except OSError:
        pass
    try:
        version = subprocess.run(
            [str(binary), "--version"],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if version.returncode == 0:
            rendered = version.stdout.strip()
            identity["version"] = rendered or None
            match = re.search(r"\(([0-9a-f]{40})\)", rendered)
            identity["binary_commit"] = match.group(1) if match else None
    except (OSError, subprocess.SubprocessError):
        pass
    root = Path(__file__).resolve().parents[4]
    try:
        commit = subprocess.run(
            ["git", "-C", str(root), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if commit.returncode == 0:
            identity["repo_commit"] = commit.stdout.strip() or None
    except (OSError, subprocess.SubprocessError):
        pass
    binary_commit = identity["binary_commit"]
    repo_commit = identity["repo_commit"]
    if isinstance(binary_commit, str) and isinstance(repo_commit, str):
        identity["provenance_match"] = binary_commit == repo_commit
    return identity


class Screen:
    def __init__(self, width: int, height: int, wide_bullets: bool = False) -> None:
        self.width = width
        self.height = height
        self.wide_bullets = wide_bullets
        self.grid = [[" "] * width for _ in range(height)]
        self.fg_grid: list[list[tuple[int, ...] | None]] = [
            [None] * width for _ in range(height)
        ]
        self.current_fg: tuple[int, ...] | None = None
        self.row = 0
        self.col = 0
        self.pending = ""

    def clear(self) -> None:
        self.grid = [[" "] * self.width for _ in range(self.height)]
        self.fg_grid = [[None] * self.width for _ in range(self.height)]
        self.row = 0
        self.col = 0
        self.pending = ""

    def scroll(self) -> None:
        self.grid.pop(0)
        self.grid.append([" "] * self.width)
        self.fg_grid.pop(0)
        self.fg_grid.append([None] * self.width)
        self.row = self.height - 1

    def put(self, char: str) -> None:
        if char == "\r":
            self.col = 0
            return
        if char == "\n":
            self.row += 1
            if self.row >= self.height:
                self.scroll()
            return
        if char == "\b":
            self.col = max(0, self.col - 1)
            return
        if char == "\t":
            self.col = min(self.width - 1, (self.col // 8 + 1) * 8)
            return
        if ord(char) < 32 or ord(char) == 127:
            return
        if self.col >= self.width:
            self.col = 0
            self.row += 1
            if self.row >= self.height:
                self.scroll()
        self.grid[self.row][self.col] = char
        self.fg_grid[self.row][self.col] = self.current_fg
        if self.wide_bullets and char == "•":
            if self.col + 1 < self.width:
                self.grid[self.row][self.col + 1] = ""
                self.fg_grid[self.row][self.col + 1] = self.current_fg
            self.col = min(self.width, self.col + 2)
        else:
            self.col += 1

    def sgr(self, params: str) -> None:
        parts = params.split(";") if params else ["0"]
        index = 0
        while index < len(parts):
            part = parts[index] or "0"
            code = int(part) if part.isdigit() else 0
            if code == 0 or code == 39:
                self.current_fg = None
            elif code == 38 and index + 1 < len(parts):
                mode = parts[index + 1]
                if mode == "5" and index + 2 < len(parts):
                    self.current_fg = ("idx", int(parts[index + 2]))
                    index += 2
                elif mode == "2" and index + 4 < len(parts):
                    self.current_fg = (
                        int(parts[index + 2]),
                        int(parts[index + 3]),
                        int(parts[index + 4]),
                    )
                    index += 4
            index += 1

    def csi(self, params: str, final: str) -> None:
        if final == "m":
            self.sgr(params)
            return
        values = [int(part) if part.isdigit() else 0 for part in params.replace("?", "").replace(">", "").split(";") if part != ""]
        first = values[0] if values else 0
        if final in ("H", "f"):
            self.row = max(0, min(self.height - 1, (values[0] if values else 1) - 1))
            self.col = max(0, min(self.width - 1, (values[1] if len(values) > 1 else 1) - 1))
        elif final == "A":
            self.row = max(0, self.row - (first or 1))
        elif final == "B":
            self.row = min(self.height - 1, self.row + (first or 1))
        elif final == "C":
            self.col = min(self.width - 1, self.col + (first or 1))
        elif final == "D":
            self.col = max(0, self.col - (first or 1))
        elif final == "J":
            if first in (2, 3):
                self.clear()
            elif first == 0:
                for x in range(self.col, self.width):
                    self.grid[self.row][x] = " "
                for y in range(self.row + 1, self.height):
                    self.grid[y] = [" "] * self.width
        elif final == "K":
            if first in (0, 1, 2):
                start = 0 if first == 2 else self.col
                for x in range(start, self.width):
                    self.grid[self.row][x] = " "
        elif final == "X":
            for x in range(self.col, min(self.width, self.col + (first or 1))):
                self.grid[self.row][x] = " "
        elif final == "G":
            self.col = max(0, min(self.width - 1, (first or 1) - 1))
        elif final == "d":
            self.row = max(0, min(self.height - 1, (first or 1) - 1))

    def feed(self, text: str) -> None:
        if self.pending:
            text = self.pending + text
            self.pending = ""
        index = 0
        while index < len(text):
            char = text[index]
            if char != "\x1b":
                self.put(char)
                index += 1
                continue
            if index + 1 >= len(text):
                self.pending = text[index:]
                return
            following = text[index + 1]
            if following == "[":
                match = re.match(r"\x1b\[([0-9;?<>]*)([@-~])", text[index:])
                if match:
                    self.csi(match.group(1), match.group(2))
                    index += len(match.group(0))
                    continue
                rest = text[index:]
                if re.fullmatch(r"\x1b\[[0-9;?<>]*", rest):
                    self.pending = rest
                    return
                index += 2
                continue
            if following == "]":
                match = re.match(r"\x1b\][^\x07]*(?:\x07|\x1b\\)", text[index:])
                if match:
                    index += len(match.group(0))
                    continue
                self.pending = text[index:]
                return
            index += 2

    def lines(self) -> list[str]:
        return ["".join(row).rstrip() for row in self.grid]

    def cell_fg(self, x: int, y: int) -> tuple[int, ...] | None:
        """The last SGR foreground written to one cell, if the probe saw one."""
        if 0 <= x < self.width and 0 <= y < self.height:
            return self.fg_grid[y][x]
        return None


def set_size(
    fd: int, width: int, height: int, pixel_width: int = 0, pixel_height: int = 0
) -> None:
    fcntl.ioctl(
        fd,
        termios.TIOCSWINSZ,
        struct.pack("HHHH", height, width, pixel_width, pixel_height),
    )


def read_available(fd: int) -> bytes:
    chunks = []
    while True:
        ready, _, _ = select.select([fd], [], [], 0)
        if not ready:
            break
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if not data:
            break
        chunks.append(data)
    return b"".join(chunks)


def pump(fd: int, duration: float, transcript: bytearray) -> None:
    deadline = time.time() + duration
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        time.sleep(0.02)


def wait_for(fd: int, needle: str, timeout: float, transcript: bytearray) -> bool:
    deadline = time.time() + timeout
    text = ""
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
            text += data.decode("utf-8", "replace")
            if needle in text:
                return True
        time.sleep(0.05)
    return False


def walk_switch_flow(
    fd: int,
    harness: str,
    transcript: bytearray,
    effort: bool = True,
    settle: float = 0.3,
) -> None:
    """Run `/switch <harness>` and confirm the profile, model, and effort rows.

    The Down/Up pair before each Enter disarms the held-key view-transition
    guard, so the walk confirms the preselected row without waiting out the
    one-second window after every picker.
    """
    os.write(fd, f"/switch {harness}\r".encode())
    pump(fd, settle, transcript)
    for _ in range(3 if effort else 2):
        os.write(fd, b"\x1b[B\x1b[A\r")
        pump(fd, settle, transcript)


def debug(message: str) -> None:
    if os.environ.get("BATON_VERIFY_DEBUG"):
        print(f"[probe] {message}", file=sys.stderr, flush=True)


def reap(pid: int, timeout: float) -> int:
    deadline = time.time() + timeout
    while time.time() < deadline:
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.05)
    debug("child did not exit after quit; sending SIGTERM")
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        pass
    deadline = time.time() + 2
    while time.time() < deadline:
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.05)
    debug("child ignored SIGTERM; sending SIGKILL")
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass
    deadline = time.time() + 2
    while time.time() < deadline:
        done, status = os.waitpid(pid, os.WNOHANG)
        if done:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.05)
    return -1


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--command", default="/status")
    parser.add_argument(
        "--key",
        action="append",
        default=[],
        help="Extra key after the command: enter, esc, up, down, left, right, wait:<seconds>, or a literal string.",
    )
    parser.add_argument("--expect", action="append", default=[])
    parser.add_argument("--reject", action="append", default=[])
    parser.add_argument("--arg", action="append", default=[])
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--ready", default="Ask anything")
    parser.add_argument("--after-escape", action="count", default=0)
    parser.add_argument(
        "--no-submit",
        action="store_true",
        help="Type the command without Enter, so keys land in the composer.",
    )
    parser.add_argument("--home", default=None)
    parser.add_argument("--cwd", default=None)
    parser.add_argument("--warmup", type=float, default=3.0)
    parser.add_argument("--timeout", type=float, default=12.0)
    parser.add_argument("--settle", type=float, default=0.5)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    created_home = args.home is None
    created_workdir = args.cwd is None
    home = args.home or tempfile.mkdtemp(prefix="baton-verify-home-")
    workdir = args.cwd or tempfile.mkdtemp(prefix="baton-verify-cwd-")
    Path(home).mkdir(parents=True, exist_ok=True)
    Path(workdir).mkdir(parents=True, exist_ok=True)
    evidence = Path(args.evidence_dir) / f"verify-baton-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = home
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary), *args.arg], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    try:
        if not wait_for(master, args.ready, args.timeout, transcript):
            raise RuntimeError(f"TUI did not show ready text: {args.ready}")
        debug("ready")
        # The ready text is painted before crossterm finishes entering raw
        # mode. Typing immediately loses all but the first byte at the tty
        # layer, which leaves a bare slash suggestion list.
        pump(master, args.warmup, transcript)
        if args.no_submit:
            if args.command:
                os.write(master, args.command.encode())
            pump(master, 0.3, transcript)
        else:
            os.write(master, f"{args.command}\r".encode())
            pump(master, 0.8, transcript)
        debug("command sent")
        for key in args.key:
            if key.startswith("wait:"):
                pump(master, float(key.split(":", 1)[1]), transcript)
                continue
            sequence = {
                "enter": b"\r",
                "esc": b"\x1b",
                "up": b"\x1b[A",
                "down": b"\x1b[B",
                "left": b"\x1b[D",
                "right": b"\x1b[C",
                "f6": b"\x1b[17~",
                "f7": b"\x1b[18~",
                "home": b"\x1b[H",
                "end": b"\x1b[F",
                "pageup": b"\x1b[5~",
                "pagedown": b"\x1b[6~",
            }.get(key, key.encode())
            os.write(master, sequence)
            pump(master, 0.3, transcript)
        debug(f"sent {len(args.key)} extra key(s)")
        # The screen parser consumes the whole ANSI stream from startup, so it
        # reconstructs the final screen without a forced resize.
        pump(master, args.settle, transcript)
        screen_text = bytes(transcript).decode("utf-8", "replace")
        screen = Screen(args.width, args.height)
        screen.feed(screen_text)
        lines = screen.lines()
        joined = "\n".join(lines)
        expectations = args.expect or ["thread:", "adapters:"]
        missing = [expect for expect in expectations if expect not in joined]
        rejected = [reject for reject in args.reject if reject in joined]
        passed = not missing and not rejected
        (evidence / "screen.txt").write_text(joined + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        debug("screen captured")
        if args.command.startswith("/term"):
            # The pane owns every key except ctrl+g, which is how a user closes
            # it. Without this, the teardown below types into the child.
            os.write(master, b"\x07")
            pump(master, 0.5, transcript)
        for _ in range(args.after_escape):
            os.write(master, b"\x1b")
            pump(master, 0.4, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        (evidence / "summary.json").write_text(json.dumps({
            "command": args.command,
            "keys": args.key,
            "expect": expectations,
            "missing": missing,
            "rejected": rejected,
            "exit_code": exit_code,
            "passed": passed and exit_code == 0,
            "evidence": str(evidence),
        }, indent=2) + "\n")
        print(json.dumps({
            "passed": passed and exit_code == 0,
            "missing": missing,
            "rejected": rejected,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }, indent=2))
        if not passed:
            print(joined, file=sys.stderr)
        return 0 if passed and exit_code == 0 else 1
    except Exception as error:
        try:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
        except OSError:
            pass
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        print(json.dumps({"passed": False, "error": str(error), "evidence": str(evidence)}, indent=2))
        return 1
    finally:
        try:
            os.close(master)
        except OSError:
            pass
        import shutil
        if created_home:
            shutil.rmtree(home, ignore_errors=True)
        if created_workdir:
            shutil.rmtree(workdir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
