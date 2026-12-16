#!/usr/bin/env python3
"""Prove a configured OpenCode command override launches the wrapper.

The fake wrapper is absent from PATH, so only `commandOverrides.opencode` can
start it. It records its argv and serves just enough HTTP and SSE to answer
one small turn. Zero network and zero key.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import stat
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


FAKE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue

log = os.environ.get("BATON_OVERRIDE_LOG")
if log:
    with open(log, "w", encoding="utf-8") as handle:
        json.dump(sys.argv, handle)

if "serve" not in sys.argv:
    print("wrapper 1.0.0")
    sys.exit(0)

port = int(sys.argv[sys.argv.index("--port") + 1])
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
        self.rfile.read(length)
        if self.path == "/api/session":
            self.json(200, {"data": {"id": "ses_override"}})
        elif self.path == "/api/session/ses_override/model":
            self.send_response(204)
            self.end_headers()
        elif self.path == "/api/session/ses_override/prompt":
            self.json(200, {"data": {"id": "msg_override"}})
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
            send({"type": "session.next.text.ended", "data": {"sessionID": "ses_override", "text": "OVERRIDE_OK"}})
            send({"type": "session.next.step.ended", "data": {"sessionID": "ses_override", "finish": "stop", "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}}}})
            time.sleep(5)
        else:
            self.json(404, {})


server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
print(f"server listening on http://127.0.0.1:{port}", flush=True)
server.serve_forever()
'''


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-opencode-override-"))
    home = root / "home"
    workdir = root / "project"
    tools = root / "tools"
    log = root / "wrapper-argv.json"
    evidence = Path(args.evidence_dir) / f"opencode-command-override-{int(time.time())}"
    for path in (home, workdir, tools, evidence):
        path.mkdir(parents=True, exist_ok=True)
    wrapper = tools / "wrapper"
    wrapper.write_text(FAKE)
    wrapper.chmod(wrapper.stat().st_mode | stat.S_IXUSR)
    (home / "config.json").write_text(
        json.dumps({
            "defaultProvider": "opencode",
            "defaultMode": "single",
            "defaultModels": {"opencode": "myprovider/model-a"},
            "commandOverrides": {"opencode": [str(wrapper), "lead-arg"]},
        })
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_OVERRIDE_LOG"] = str(log)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    # The wrapper is not on PATH, so a build without the override cannot run it.
    env["PATH"] = "/usr/bin:/bin"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    served = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"hello\r")
        if not wait_for_screen(
            master, "OVERRIDE_OK", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the override wrapper did not answer the turn")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen-passed.txt").write_text("\n".join(screen.lines()) + "\n")
        if not log.is_file():
            raise RuntimeError("the wrapper recorded no argv")
        served = json.loads(log.read_text())
        if served[:3] != [str(wrapper), "lead-arg", "serve"]:
            raise RuntimeError(f"unexpected wrapper argv: {served[:6]}")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            if passed:
                os.write(master, b"\x1b")
                pump(master, 0.3, transcript)
                os.write(master, b"/quit\r")
                pump(master, 0.5, transcript)
            else:
                os.write(master, b"\x03\x03")
                pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "wrapper_argv": served,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
