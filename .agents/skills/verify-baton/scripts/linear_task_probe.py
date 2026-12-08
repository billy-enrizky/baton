#!/usr/bin/env python3
"""Prove /task linear fetches an issue and starts a task worktree in the TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

KEY_ENV = "BATON_PROBE_LINEAR_KEY"
ISSUE = {
    "identifier": "ENG-123",
    "title": "Fix parser",
    "description": "Body text",
    "url": "https://linear.app/example/issue/ENG-123",
    "state": {"name": "In Progress", "type": "started"},
}


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", 0))
        self.server.request_body = self.rfile.read(length).decode()
        self.server.authorization = self.headers.get("Authorization")
        body = json.dumps({"data": {"issue": ISSUE}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):  # noqa: D401
        return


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


def type_keys(master, keys, transcript):
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.02, transcript)


def git(cwd: Path, *args: str) -> str:
    result = __import__("subprocess").run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=True
    )
    return result.stdout


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-linear-task-"))
    home = root / "home"
    repo = root / "repo"
    origin = root / "origin.git"
    home.mkdir()
    repo.mkdir()

    git(root, "init", "--bare", "-q", str(origin))
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.email", "probe@example.com")
    git(repo, "config", "user.name", "probe")
    git(repo, "config", "commit.gpgsign", "false")
    (repo / "README.md").write_text("# linear task\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "init")
    git(repo, "remote", "add", "origin", str(origin))
    git(repo, "push", "-q", "-u", "origin", "main")

    server = HTTPServer(("127.0.0.1", 0), Handler)
    server.request_body = ""
    server.authorization = None
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    endpoint = f"http://127.0.0.1:{server.server_address[1]}/graphql"
    (home / "config.json").write_text(
        json.dumps({"linear": {"endpoint": endpoint, "apiKeyEnv": KEY_ENV}})
    )

    evidence = Path(args.evidence_dir) / f"linear-task-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env[KEY_ENV] = "probe-key"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/task linear ENG-123", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "task notice",
                wait_for_screen(master, "task ENG-123 ready", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("prompt prefilled", "Work on ENG-123: Fix parser" in screen))
        checks.append(("description prefilled", "Body text" in screen))
        checks.append(("issue url prefilled", "https://linear.app/example/issue/ENG-123" in screen))
        checks.append(("thread title visible", "ENG-123 Fix parser" in screen))
        (evidence / "screen.txt").write_text(screen)
        worktrees = git(repo, "worktree", "list")
        checks.append(("worktree branch created", "linear-eng-123" in worktrees))
        checks.append(("request carried the key", server.authorization == "probe-key"))
        checks.append(("request carried the identifier", "ENG-123" in server.request_body))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        server.shutdown()

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "linear-task-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
