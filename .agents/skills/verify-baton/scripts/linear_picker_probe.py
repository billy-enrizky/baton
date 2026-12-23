#!/usr/bin/env python3
"""Prove bare /task linear lists assigned issues and starts the picked one."""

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

KEY_ENV = "BATON_PROBE_LINEAR_PICKER_KEY"
ISSUES = [
    {
        "identifier": "ENG-123",
        "title": "Fix parser",
        "description": "Parser body",
        "url": "https://linear.app/example/issue/ENG-123",
        "state": {"name": "In Progress", "type": "started"},
    },
    {
        "identifier": "ENG-124",
        "title": "Write tests",
        "description": "Test body",
        "url": "https://linear.app/example/issue/ENG-124",
        "state": {"name": "Todo", "type": "unstarted"},
    },
    {
        "identifier": "ENG-125",
        "title": "Already done",
        "description": "Settled body",
        "url": "https://linear.app/example/issue/ENG-125",
        "state": {"name": "Done", "type": "completed"},
    },
]


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", 0))
        payload = json.loads(self.rfile.read(length).decode())
        query = payload.get("query", "")
        self.server.queries.append(query)
        self.server.authorization = self.headers.get("Authorization")
        if "assignedIssues" in query:
            body = json.dumps(
                {"data": {"viewer": {"assignedIssues": {"nodes": ISSUES}}}}
            ).encode()
        else:
            identifier = payload.get("variables", {}).get("id", "")
            issue = next(
                (issue for issue in ISSUES if issue["identifier"] == identifier),
                ISSUES[0],
            )
            body = json.dumps({"data": {"issue": issue}}).encode()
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
    root = Path(tempfile.mkdtemp(prefix="baton-linear-picker-"))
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
    (repo / "README.md").write_text("# linear picker\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "init")
    git(repo, "remote", "add", "origin", str(origin))
    git(repo, "push", "-q", "-u", "origin", "main")

    server = HTTPServer(("127.0.0.1", 0), Handler)
    server.queries = []
    server.authorization = None
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    endpoint = f"http://127.0.0.1:{server.server_address[1]}/graphql"
    (home / "config.json").write_text(
        json.dumps({"linear": {"endpoint": endpoint, "apiKeyEnv": KEY_ENV}})
    )

    evidence = Path(args.evidence_dir) / f"linear-picker-{int(time.time())}"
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
        type_keys(master, "/task linear", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "picker heading",
                wait_for_screen(master, "Linear issues: 2", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.4, transcript)
        picker = screen_text(transcript, args.width, args.height)
        checks.append(("first identifier", "ENG-123" in picker))
        checks.append(("first title", "Fix parser" in picker))
        checks.append(("second identifier", "ENG-124" in picker))
        checks.append(("second title", "Write tests" in picker))
        checks.append(("assignment line", "assigned to you" in picker))
        checks.append(("state label", "Todo" in picker))
        checks.append(("settled issue hidden", "ENG-125" not in picker))
        checks.append(("actions visible", "↑↓ select, enter start, esc close" in picker))
        checks.append(("no pipe joins", "linear issues |" not in picker and "[Todo]" not in picker))
        (evidence / "picker-screen.txt").write_text(picker + "\n")

        os.write(master, b"\x1b[B")
        pump(master, 0.2, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "task notice",
                wait_for_screen(master, "task ENG-124 ready", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        started = screen_text(transcript, args.width, args.height)
        checks.append(("prompt prefilled", "Work on ENG-124: Write tests" in started))
        checks.append(("description prefilled", "Test body" in started))
        checks.append(("thread title visible", "ENG-124 Write tests" in started))
        (evidence / "started-screen.txt").write_text(started + "\n")
        worktrees = git(repo, "worktree", "list")
        checks.append(("worktree branch created", "linear-eng-124" in worktrees))
        checks.append(("request carried the key", server.authorization == "probe-key"))
        checks.append(
            (
                "list query sent",
                any("assignedIssues" in query for query in server.queries),
            )
        )
        checks.append(
            (
                "no second issue fetch",
                all("assignedIssues" in query for query in server.queries),
            )
        )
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
    latest = Path(args.evidence_dir) / "linear-picker-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
