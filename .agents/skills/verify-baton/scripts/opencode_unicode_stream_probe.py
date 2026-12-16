#!/usr/bin/env python3
"""Prove an OpenCode SSE delta split mid-character still renders correctly."""

from __future__ import annotations

import argparse
import json
import os
import pty
import stat
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FAKE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue

port = int(sys.argv[sys.argv.index("--port") + 1])
log = os.environ.get("BATON_OPENCODE_UNICODE_LOG")
events = Queue()


def note(message):
    if log:
        try:
            with open(log, "a", encoding="utf-8") as handle:
                handle.write(message + "\n")
        except OSError:
            pass


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        return

    def json(self, code, value):
        body = json.dumps(value).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        self.rfile.read(length)
        note("POST " + self.path)
        if self.path == "/api/session":
            self.json(200, {"data": {"id": "ses_probe"}})
        elif self.path == "/api/session/ses_probe/model":
            self.send_response(204)
            self.end_headers()
        elif self.path == "/api/session/ses_probe/prompt":
            self.json(200, {"data": {"id": "msg_probe"}})
            note("prompt signalled")
            events.put(True)
        elif self.path.endswith("/interrupt") or self.path.endswith("/revert/clear"):
            self.json(200, {})
        else:
            self.json(404, {})

    def do_GET(self):
        if self.path == "/api/info":
            self.json(200, {"version": "probe"})
        elif self.path.startswith("/api/model"):
            self.json(200, {"data": [{"providerID": "myprovider", "id": "model-a"}]})
        elif self.path == "/api/event":
            note("GET /api/event")
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.end_headers()
            self.wfile.flush()
            events.get()
            note("event unblocked")
            frame = json.dumps(
                {
                    "type": "session.next.text.delta",
                    "data": {"sessionID": "ses_probe", "delta": "UNICODE_OPENCODE_你好🪐"},
                },
                ensure_ascii=False,
            )
            payload = ("data: " + frame + "\n\n").encode("utf-8")
            marker = "你好".encode("utf-8")
            begin = payload.index(marker)
            split = begin + 1
            note(f"split at {split} of {len(payload)}")
            self.wfile.write(payload[:split])
            self.wfile.flush()
            time.sleep(0.3)
            self.wfile.write(payload[split:])
            self.wfile.flush()
            final = json.dumps(
                {
                    "type": "session.next.text.ended",
                    "data": {"sessionID": "ses_probe", "text": "UNICODE_OPENCODE_你好🪐"},
                },
                ensure_ascii=False,
            )
            self.wfile.write(("data: " + final + "\n\n").encode("utf-8"))
            self.wfile.flush()
            ended = json.dumps({
                "type": "session.next.step.ended",
                "data": {
                    "sessionID": "ses_probe",
                    "finish": "stop",
                    "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                },
            })
            self.wfile.write(("data: " + ended + "\n\n").encode())
            self.wfile.flush()
            time.sleep(5)
        else:
            self.json(404, {})


server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
print(f"server listening on http://127.0.0.1:{port}", flush=True)
server.serve_forever()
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


def type_keys(master, keys, transcript):
    for character in keys:
        os.write(master, character.encode())
        pump(master, 0.02, transcript)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-opencode-unicode-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    fake = bin_dir / "opencode"
    fake.write_text(FAKE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = (Path(args.evidence_dir) / f"opencode-unicode-{int(time.time())}").resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        env["BATON_OPENCODE_UNICODE_LOG"] = str(evidence / "server.log")
        os.execvpe(
            str(binary),
            [
                str(binary),
                "--yolo",
                "--mode",
                "single",
                "-p",
                "opencode",
                "-m",
                "myprovider/model-a",
            ],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    try:
        checks.append(
            (
                "composer",
                wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height),
            )
        )
        type_keys(master, "hi", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "reply prefix visible",
                wait_for_screen(master, "UNICODE_OPENCODE_", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        compact = "".join(screen.split())
        checks.append(("unicode reply visible", "UNICODE_OPENCODE_你好🪐" in compact))
        checks.append(("no replacement glyph", "\ufffd" not in screen))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
    passed = all(ok for _, ok in checks)
    summary = {
        "passed": passed,
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
