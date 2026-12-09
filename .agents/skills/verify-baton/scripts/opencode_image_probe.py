#!/usr/bin/env python3
"""Prove OpenCode receives a staged image as a file prompt part."""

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

PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
    "0000000d49444154789c6360000002000100e221bc330000000049454e44ae426082"
)

FAKE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue

port = int(sys.argv[sys.argv.index("--port") + 1])
log = os.environ.get("BATON_OPENCODE_IMAGE_LOG")
events = Queue()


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
        body = self.rfile.read(length).decode()
        if self.path == "/api/session":
            self.json(200, {"data": {"id": "ses_probe"}})
        elif self.path == "/api/session/ses_probe/model":
            self.send_response(204)
            self.end_headers()
        elif self.path == "/api/session/ses_probe/prompt":
            if log:
                with open(log, "a", encoding="utf-8") as handle:
                    handle.write(body + "\n")
            self.json(200, {"data": {"id": "msg_probe"}})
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
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.end_headers()
            self.wfile.flush()
            events.get()
            def send(frame):
                self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
                self.wfile.flush()
            send({"type": "session.next.text.delta", "data": {"sessionID": "ses_probe", "delta": "IMAGE_OPENCODE_OK"}})
            send({"type": "session.next.step.ended", "data": {"sessionID": "ses_probe", "finish": "stop", "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}})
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
    root = Path(tempfile.mkdtemp(prefix="baton-opencode-image-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    image = workdir / "shot.png"
    image.write_bytes(PNG)
    log = root / "prompt-body.jsonl"
    fake = bin_dir / "opencode"
    fake.write_text(FAKE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = Path(args.evidence_dir) / f"opencode-image-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        env["BATON_OPENCODE_IMAGE_LOG"] = str(log)
        env["TERM"] = "xterm-256color"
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
        assert wait_for_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height), "composer"
        type_keys(master, "/image shot.png", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "image staged",
                wait_for_screen(master, "image attached", args.timeout, transcript, args.width, args.height),
            )
        )
        type_keys(master, "describe this", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "turn completed",
                wait_for_screen(master, "IMAGE_OPENCODE_OK", args.timeout, transcript, args.width, args.height),
            )
        )
        pump(master, 0.5, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        checks.append(("attachment row", "image: shot.png" in screen))
        body = {}
        if log.is_file():
            for line in log.read_text().splitlines():
                if line.strip():
                    body = json.loads(line)
        (evidence / "prompt-body.json").write_text(json.dumps(body, indent=2) + "\n")
        prompt = body.get("prompt", {})
        checks.append(("text kept", prompt.get("text") == "describe this"))
        files = prompt.get("files") or []
        checks.append(("one file part", len(files) == 1))
        if files:
            checks.append(("image mime", files[0].get("mime") == "image/png"))
            checks.append(("image name", files[0].get("name") == "shot.png"))
            checks.append(
                (
                    "file uri",
                    str(files[0].get("uri", "")).startswith("file://")
                    and str(files[0].get("uri", "")).endswith("/shot.png"),
                )
            )
        checks.append(("marker stripped", "[image: " not in json.dumps(body)))
    finally:
        try:
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    summary = {
        "checks": {name: ok for name, ok in checks},
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "opencode-image-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
