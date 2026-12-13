#!/usr/bin/env python3
"""Fake TUI native rewind: two failed OpenCode turns, /rewind --native, one left.

The fake OpenCode server admits each prompt, records its message id, then fails
the turn. The native revert endpoints succeed, so the probe spends no model
tokens, needs no credentials, and never touches the real store.
"""

import argparse
import importlib.util
import json
import os
import pty
import shlex
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)



FAKE_OPENCODE = r'''#!/usr/bin/env python3
import json
import queue
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

if "--version" in sys.argv:
    print("opencode 2.0.0")
    sys.exit(0)


def arg_value(name, default):
    try:
        return sys.argv[sys.argv.index(name) + 1]
    except (ValueError, IndexError):
        return default


port = int(arg_value("--port", "0"))
session_id = "ses_probe"
turn_queue = queue.Queue()
turn_count = 0


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        return

    def reply(self, status, body="", content_type="application/json"):
        data = body.encode()
        self.send_response(status)
        self.send_header("content-type", content_type)
        self.send_header("content-length", str(len(data)))
        self.send_header("connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.wfile.flush()

    def read_body(self):
        length = int(self.headers.get("content-length", "0"))
        raw = self.rfile.read(length) if length else b""
        try:
            return json.loads(raw or b"{}")
        except json.JSONDecodeError:
            return {}

    def do_GET(self):
        if self.path == "/api/info":
            self.reply(200, '{"version":"fake"}')
        elif self.path.startswith("/api/model"):
            self.reply(200, '{"data":[{"providerID":"fake","id":"model"}]}')
        elif self.path == "/api/event":
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("connection", "keep-alive")
            self.end_headers()
            while True:
                turn = turn_queue.get()
                event = {
                    "type": "session.execution.failed",
                    "data": {
                        "sessionID": session_id,
                        "turn": turn,
                        "error": {"message": "fake turn failed"},
                    },
                }
                self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
                self.wfile.flush()
        else:
            self.reply(404, "{}")

    def do_POST(self):
        global turn_count
        body = self.read_body()
        if self.path == "/api/session":
            self.reply(200, json.dumps({"data": {"id": session_id}}))
        elif self.path == f"/api/session/{session_id}/model":
            self.reply(204)
        elif self.path == f"/api/session/{session_id}/prompt":
            turn_count += 1
            message_id = f"msg_user_{turn_count}"
            self.reply(200, json.dumps({"data": {"id": message_id}}))
            turn_queue.put(turn_count)
        elif self.path == f"/api/session/{session_id}/revert/stage":
            message_id = body.get("messageID", "msg_user_1")
            self.reply(200, json.dumps({"data": {"messageID": message_id}}))
        elif self.path == f"/api/session/{session_id}/revert/commit":
            self.reply(200, "{}")
        elif self.path == f"/api/session/{session_id}/revert/clear":
            self.reply(204)
        else:
            self.reply(404, "{}")


server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
print(f"server listening on http://127.0.0.1:{port}", flush=True)
server.serve_forever()
'''


def write_fake(bin_dir: Path) -> None:
    agent = bin_dir / "fake_opencode.py"
    agent.write_text(FAKE_OPENCODE)
    agent.chmod(0o755)
    wrapper = bin_dir / "opencode"
    wrapper.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    wrapper.chmod(0o755)

def run(binary: str, timeout: float, evidence: Path) -> dict:
    binary = str(Path(binary).resolve())
    if not Path(binary).is_file():
        raise SystemExit(f"missing binary: {binary}")
    root = Path(tempfile.mkdtemp(prefix="baton-rewind-"))
    repo = root / "repo"
    home = root / "home"
    bin_dir = root / "bin"
    for directory in (repo, home, bin_dir):
        directory.mkdir()
    write_fake(bin_dir)
    (home / "config.json").write_text(json.dumps({"defaultProvider": "opencode"}))
    (repo / "app.txt").write_text("alpha\n")
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "add", "app.txt"], cwd=repo, check=True)
    subprocess.run(
        ["git", "-c", "user.email=test@test", "-c", "user.name=test", "commit", "-q", "-m", "init"],
        cwd=repo,
        check=True,
    )

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(binary, [binary], env)

    probe.set_size(master, 120, 34)
    transcript = bytearray()

    def screen_text() -> str:
        screen = probe.Screen(120, 34)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_idle(timeout: float) -> str:
        deadline = time.time() + timeout
        saw_running = False
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            text = screen_text()
            if "enter steers the live turn" in text or "Thinking" in text:
                saw_running = True
            elif saw_running or "turn failed" in text or "401" in text:
                probe.pump(master, 0.6, transcript)
                return screen_text()
            time.sleep(0.2)
        raise RuntimeError("a turn never finished")

    try:
        if not probe.wait_for(master, "Ask anything", 15, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 3.0, transcript)
        os.write(master, b"/orchestrate off\r")
        probe.pump(master, 0.8, transcript)

        os.write(master, b"first\r")
        first = wait_idle(timeout)
        if "fake turn failed" not in first and "failed" not in first:
            raise RuntimeError("the first fake OpenCode turn did not fail")
        os.write(master, b"second\r")
        wait_idle(timeout)

        os.write(master, b"/rewind --native\r")
        probe.pump(master, 0.8, transcript)
        picker = screen_text()
        os.write(master, b"\r")

        deadline = time.time() + 45
        done = False
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            text = screen_text()
            if "rewound to before turn 2 natively" in text:
                done = True
                break
            if "native rewind failed" in text:
                raise RuntimeError(text[-400:])
            time.sleep(0.2)
        final = screen_text()
        (evidence / "rewind-screen.txt").write_text(final + "\n")

        result = {
            "picker_showed_user_messages": "first" in picker and "second" in picker,
            "picker_newest_first": picker.find("turn 2") < picker.find("turn 1"),
            "rewind_reported": done,
            "composer_prefilled": "second" in final,
        }
        os.write(master, b"\x1b")
        probe.pump(master, 0.3, transcript)
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        result["exit_code"] = probe.reap(pid, 5)

        conn = sqlite3.connect(home / "baton.sqlite")
        turns = list(conn.execute("SELECT turn, phase, provider_turn_id FROM turns ORDER BY turn"))
        users = list(conn.execute("SELECT turn, text FROM messages WHERE role = 'user' ORDER BY turn"))
        conn.close()
        result["turns"] = turns
        result["user_messages"] = users
        passed = (
            all(
                result[key]
                for key in [
                    "picker_showed_user_messages",
                    "picker_newest_first",
                    "rewind_reported",
                    "composer_prefilled",
                ]
            )
            and result["exit_code"] == 0
            and len(turns) == 1
            and len(users) == 1
        )
        result["passed"] = passed
        (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
        return result
    finally:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".cargo/bin/baton"))
    parser.add_argument("--timeout", type=float, default=90.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    evidence = Path(args.evidence_dir) / f"rewind-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(os.path.expanduser(args.binary), args.timeout, evidence)
    except (RuntimeError, subprocess.CalledProcessError) as error:
        print(json.dumps({"passed": False, "error": str(error), "evidence": str(evidence)}, indent=2))
        return 1
    print(json.dumps({**result, "evidence": str(evidence)}, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
