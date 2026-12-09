#!/usr/bin/env python3
"""Prove /limits reads Cursor plan usage from the dashboard summary."""

from __future__ import annotations

import argparse
import base64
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

FAKE_CURSOR = r'''#!/usr/bin/env python3
import sys

if "--version" in sys.argv:
    print("cursor-agent 0.0.0")
    sys.exit(0)
if "status" in sys.argv:
    print("logged in")
    sys.exit(0)
sys.exit(0)
'''

SUMMARY = {
    "billingCycleStart": 1893456000,
    "billingCycleEnd": 1896048000,
    "membershipType": "pro",
    "individualUsage": {
        "plan": {
            "enabled": True,
            "totalPercentUsed": 42,
            "autoPercentUsed": 30,
            "apiPercentUsed": 12,
        },
        "onDemand": {"enabled": True, "totalPercentUsed": 5},
    },
}


def jwt(subject: str, exp: int) -> str:
    payload = json.dumps({"sub": subject, "exp": exp}, separators=(",", ":")).encode()
    encoded = base64.urlsafe_b64encode(payload).rstrip(b"=").decode()
    return f"e30.{encoded}.probe"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    requests: list[dict] = []

    def log_message(self, *_args):
        return

    def do_GET(self):
        body = json.dumps(SUMMARY).encode()
        self.requests.append(
            {
                "path": self.path,
                "cookie": self.headers.get("cookie"),
                "origin": self.headers.get("origin"),
                "referer": self.headers.get("referer"),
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
    parser.add_argument("--height", type=int, default=42)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-cursor-usage-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    cursor_home = root / "cursor"
    for path in (home, workdir, bin_dir, cursor_home):
        path.mkdir()
    fake = bin_dir / "cursor-agent"
    fake.write_text(FAKE_CURSOR)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    token = jwt("auth0|probe-user", 1893456000)
    (cursor_home / "auth.json").write_text(json.dumps({"accessToken": token}))
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()

    evidence = Path(args.evidence_dir) / f"cursor-usage-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["CURSOR_HOME"] = str(cursor_home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_CURSOR_USAGE_URL"] = f"http://127.0.0.1:{port}/api/usage-summary"
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "cursor", "-m", "cursor-test"],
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
                "plan window",
                wait_for_screen(master, "42% used", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(rendered + "\n")
        checks.append(("plan label", "cursor | pro | reported" in rendered))
        checks.append(("plan window label", "Plan | 720h | 42% used" in rendered))
        checks.append(("cursor models", "Cursor models | 720h | 30% used" in rendered))
        checks.append(("other models", "Other models | 720h | 12% used" in rendered))
        checks.append(("on demand", "On-demand | 720h | 5% used" in rendered))
        request = Handler.requests[0] if Handler.requests else {}
        (evidence / "request.json").write_text(json.dumps(Handler.requests, indent=2) + "\n")
        checks.append(
            (
                "session cookie",
                request.get("cookie")
                == f"WorkosCursorSessionToken=auth0%7Cprobe-user%3A%3A{token}",
            )
        )
        checks.append(("origin header", request.get("origin") == "https://cursor.com"))
        checks.append(("referer header", request.get("referer") == "https://cursor.com/dashboard"))
        checks.append(("summary path", request.get("path") == "/api/usage-summary"))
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
    (Path(args.evidence_dir) / "cursor-usage-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
