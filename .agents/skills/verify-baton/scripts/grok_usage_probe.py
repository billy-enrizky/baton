#!/usr/bin/env python3
"""Prove /limits reads Grok plan usage from the CLI billing proxy."""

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

FAKE_GROK = r'''#!/usr/bin/env python3
import sys

if "--version" in sys.argv:
    print("grok 0.0.0")
    sys.exit(0)

# The usage read does not need a live ACP runtime; exit so the warm attempt
# finishes and the adapter returns to idle.
sys.exit(0)
'''

BILLING = {
    "config": {
        "creditUsagePercent": 63,
        "subscriptionTier": "grok-pro",
        "billingPeriodEnd": "2030-01-01T00:00:00Z",
        "monthlyLimit": {"val": "100"},
        "used": {"val": "25"},
    }
}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    requests: list[dict] = []

    def log_message(self, *_args):
        return

    def do_GET(self):
        body = json.dumps(BILLING).encode()
        self.requests.append(
            {
                "path": self.path,
                "authorization": self.headers.get("authorization"),
                "token_auth": self.headers.get("x-xai-token-auth"),
                "user_id": self.headers.get("x-userid"),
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
    root = Path(tempfile.mkdtemp(prefix="baton-grok-usage-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    grok_home = root / "grok"
    for path in (home, workdir, bin_dir, grok_home):
        path.mkdir()
    fake = bin_dir / "grok"
    fake.write_text(FAKE_GROK)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    (grok_home / "auth.json").write_text(
        json.dumps(
            {
                "https://auth.x.ai": {
                    "key": "probe-grok-token",
                    "user_id": "probe-user",
                    "expires_at": "2999-01-01T00:00:00Z",
                }
            }
        )
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    threading.Thread(target=server.serve_forever, daemon=True).start()

    evidence = Path(args.evidence_dir) / f"grok-usage-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["GROK_HOME"] = str(grok_home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["GROK_CLI_CHAT_PROXY_BASE_URL"] = f"http://127.0.0.1:{port}/v1"
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "grok", "-m", "grok-test"],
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
                "weekly window",
                wait_for_screen(master, "63% used", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        rendered = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(rendered + "\n")
        checks.append(("plan label", "grok | grok-pro | reported" in rendered))
        checks.append(("weekly label", "primary | 168h window | 63% used" in rendered))
        checks.append(("monthly label", "secondary | 720h window | 25% used" in rendered))
        request = Handler.requests[0] if Handler.requests else {}
        (evidence / "request.json").write_text(json.dumps(Handler.requests, indent=2) + "\n")
        checks.append(("bearer token", request.get("authorization") == "Bearer probe-grok-token"))
        checks.append(("cli auth header", request.get("token_auth") == "xai-grok-cli"))
        checks.append(("user id header", request.get("user_id") == "probe-user"))
        checks.append(("billing path", request.get("path") == "/v1/billing?format=credits"))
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
    (Path(args.evidence_dir) / "grok-usage-latest.path").write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
