#!/usr/bin/env python3
"""Prove /limits reads Claude subscription windows from the OAuth endpoint."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "ok",
        "session_id": "claude-usage-probe",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }), flush=True)
'''

USAGE = {
    "five_hour": {"utilization": 42.0, "resets_at": "2030-01-01T00:00:00Z"},
    "seven_day": {"used_percentage": 17.0, "resets_at": 1893456000},
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    requests: list[dict] = []

    def log_message(self, *_args):
        return

    def do_GET(self):
        body = json.dumps(USAGE).encode()
        self.requests.append(
            {
                "path": self.path,
                "authorization": self.headers.get("authorization"),
                "beta": self.headers.get("anthropic-beta"),
                "user_agent": self.headers.get("user-agent"),
            }
        )
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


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
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-claude-usage-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    claude_dir = root / "claude"
    for path in (home, workdir, bin_dir, claude_dir):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (claude_dir / ".credentials.json").write_text(
        json.dumps(
            {
                "claudeAiOauth": {
                    "accessToken": "probe-token",
                    "subscriptionType": "max",
                    "rateLimitTier": "default_claude_max_20x",
                }
            }
        )
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    evidence = Path(args.evidence_dir) / f"claude-usage-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CLAUDE_CONFIG_DIR"] = str(claude_dir)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_CLAUDE_USAGE_URL"] = f"http://127.0.0.1:{port}/usage"
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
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
        for character in "/limits":
            os.write(master, character.encode())
            pump(master, 0.03, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "five hour window",
                wait_for_screen(master, "42% used", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        os.write(master, b"r")
        checks.append(
            (
                "refresh picker",
                wait_for_screen(
                    master, "refresh limits |", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        os.write(master, b"\r")
        checks.append(
            (
                "second refresh",
                wait_for_screen(
                    master,
                    "refreshing rate limits from claude",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        deadline = time.time() + args.timeout
        while time.time() < deadline and len(Handler.requests) < 2:
            pump(master, 0.1, transcript)
        checks.append(("second usage request", len(Handler.requests) >= 2))
        rendered = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(rendered + "\n")
        checks.append(("plan label", "claude | max_20x | reported" in rendered))
        checks.append(("five hour label", "primary | 5h window | 42% used" in rendered))
        checks.append(("seven day label", "secondary | 168h window | 17% used" in rendered))
        checks.append(("reset countdown", "(in " in rendered and "resets " in rendered))
        checks.append(("reset roll-up", "next reset | claude 5h" in rendered))
        request = Handler.requests[0] if Handler.requests else {}
        (evidence / "request.json").write_text(json.dumps(Handler.requests, indent=2) + "\n")
        checks.append(("bearer token", request.get("authorization") == "Bearer probe-token"))
        checks.append(("oauth beta header", request.get("beta") == "oauth-2025-04-20"))
        checks.append(("claude user agent", request.get("user_agent") == "claude-code/2.1.0"))
        checks.append(("usage path", request.get("path") == "/usage"))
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
    latest = Path(args.evidence_dir) / "claude-usage-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
