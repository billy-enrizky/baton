#!/usr/bin/env python3
"""Prove an OpenCode edit tool result shows its operation and line counts."""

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
            def send(frame):
                self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
                self.wfile.flush()
            def called(call_id, tool, tool_input):
                send({"type": "session.next.tool.called", "data": {"sessionID": "ses_probe", "callID": call_id, "tool": tool, "input": tool_input}})
            called("call_1", "edit", {"filePath": "src/a.rs"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_1", "metadata": {"files": [{"filePath": "src/a.rs", "patch": "@@ -1 +1 @@\n-a\n+b\n", "additions": 3, "deletions": 2, "status": "modified"}]}}})
            called("call_2", "write", {"filePath": "src/new.rs", "content": "hello\n"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_2", "provider": {"executed": True, "metadata": {"filepath": "/repo/src/new.rs", "exists": False}}}})
            called("call_3", "write", {"filePath": "src/old.rs", "content": "hello\n"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_3", "provider": {"executed": True, "metadata": {"filepath": "/repo/src/old.rs", "exists": True}}}})
            called("call_4", "edit", {"filePath": "src/b.rs", "oldString": "old", "newString": "new"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_4", "provider": {"executed": True, "metadata": {"diff": "@@ -1 +1 @@\n-old\n+new\n", "filediff": {"file": "src/b.rs", "patch": "@@ -1 +1 @@\n-old\n+new\n", "additions": 1, "deletions": 1}}}}})
            called("call_5", "edit", {"filePath": "src/c.rs", "oldString": "old", "newString": "new"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_5", "provider": {"executed": True}}})
            called("call_6", "edit", {"filePath": "src/unknown.rs", "oldString": "", "newString": "new"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_6", "provider": {"executed": True}}})
            called("call_7", "write", {"filePath": "src/prec.rs", "content": "hello\n"})
            send({"type": "session.next.tool.success", "data": {"sessionID": "ses_probe", "callID": "call_7", "metadata": {"output": "written"}, "provider": {"executed": True, "metadata": {"filepath": "/repo/src/prec.rs", "exists": False}}}})
            called("call_8", "edit", {"filePath": "src/fail.rs", "oldString": "old", "newString": "new"})
            send({"type": "session.next.tool.failed", "data": {"sessionID": "ses_probe", "callID": "call_8"}})
            send({"type": "session.next.text.ended", "data": {"sessionID": "ses_probe", "text": "EDIT_DONE"}})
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


def line_contains(screen, needle):
    return any(needle in " ".join(line.split()) for line in screen.splitlines())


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
    root = Path(tempfile.mkdtemp(prefix="baton-opencode-edit-"))
    home = root / "home"
    workdir = root / "project"
    bin_dir = root / "bin"
    for path in (home, workdir, bin_dir):
        path.mkdir()
    fake = bin_dir / "opencode"
    fake.write_text(FAKE)
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)

    evidence = (Path(args.evidence_dir) / f"opencode-edit-summary-{int(time.time())}").resolve()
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
        started = time.monotonic()
        os.write(master, b"\r")
        expected = [
            ("edit line counts visible", "edit updated src/a.rs +3 -2"),
            ("write create summary", "write created src/new.rs"),
            ("write update summary", "write updated src/old.rs"),
            ("filediff edit summary", "edit updated src/b.rs +1 -1"),
            ("patchless edit summary", "edit updated src/c.rs"),
            ("unknown edit stays plain", "edit src/unknown.rs"),
            ("write ignores unrelated top-level metadata", "write created src/prec.rs"),
            ("failed edit keeps its path", "edit src/fail.rs"),
        ]
        seen: dict[str, float] = {}
        screen = ""
        done_at = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            screen = screen_text(transcript, args.width, args.height)
            now_ms = round((time.monotonic() - started) * 1000, 1)
            for name, needle in expected:
                if name not in seen and line_contains(screen, needle):
                    seen[name] = now_ms
            if done_at is None and "EDIT_DONE" in screen:
                done_at = now_ms
            if len(seen) == len(expected) and done_at is not None:
                break
        checks.extend((name, name in seen) for name, _ in expected)
        checks.append(("turn text visible", done_at is not None))
        checks.append(
            (
                "unknown edit is not labeled",
                not any(
                    label in screen
                    for label in [
                        "updated src/unknown.rs",
                        "created src/unknown.rs",
                        "deleted src/unknown.rs",
                    ]
                ),
            )
        )
        checks.append(
            (
                "failed edit does not claim an update",
                not any(
                    label in screen
                    for label in ["updated src/fail.rs", "created src/fail.rs", "deleted src/fail.rs"]
                ),
            )
        )
        (evidence / "screen.txt").write_text(screen + "\n")
        type_keys(master, "/review", transcript)
        os.write(master, b"\r")
        review_expected = ["src/a.rs:1 + b", "src/b.rs:1 + new"]
        review = ""
        found_review: set[str] = set()
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            review = screen_text(transcript, args.width, args.height)
            found_review = {needle for needle in review_expected if needle in review}
            if len(found_review) == len(review_expected):
                break
        (evidence / "review.txt").write_text(review + "\n")
        checks.append(("review shows the first patch", "src/a.rs:1 + b" in found_review))
        checks.append(("review shows the filediff patch", "src/b.rs:1 + new" in found_review))
        checks.append(
            (
                "review names both files",
                all(name in review for name in ["src/a.rs", "src/b.rs"]),
            )
        )
        pump(master, 0.2, transcript)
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
        "timings_ms": {
            "first_row": min(seen.values()) if seen else None,
            "all_rows": max(seen.values()) if len(seen) == len(expected) else None,
            "turn_done": done_at,
        },
        "model_tokens": 0,
        "evidence": str(evidence),
    }
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
