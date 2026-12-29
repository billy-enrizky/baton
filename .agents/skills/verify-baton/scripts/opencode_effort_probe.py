#!/usr/bin/env python3
"""Prove OpenCode reasoning effort through the real TUI and a fake server.

The fake `opencode` speaks the v2 API: `/config/providers` lists
`myprovider/model-a` with the variants `low` and `high`, `/api/session` and
`/api/session/{id}/model` record the model reference they receive, and
`/api/session/{id}` reads the stored model back. The real TUI must:

1. walk `/switch opencode` -> profile -> model and open the effort step with
   only the variants the model reports (`default`, `low`, `high`, three rows);
2. commit the effort with the switch and persist it on the thread;
3. send `model.variant: high` on session create and model select, read the
   session back, and stay quiet when the server echoes the variant;
4. name the valid choices when `/effort max` is not offered for the model;
5. accept `max` on a model with no reported variants, switch back to the
   listing model, and drop `max` on the next turn with a notice and no variant.

Zero network, zero provider tokens.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)

FAKE_OPENCODE = r'''#!/usr/bin/env python3
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Queue

port = int(sys.argv[sys.argv.index("--port") + 1])
log = os.environ.get("BATON_OPENCODE_EFFORT_LOG")
events = Queue()
state = {"model": {}, "prompt": ""}
lock = threading.Lock()


def record(method, path, body=None):
    if not log:
        return
    with lock:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps({"method": method, "path": path, "body": body}) + "\n")


def send_frames(handler):
    with lock:
        prompt = state.get("prompt", "")
    text = "EFFORT_OK" + (f" {prompt}" if prompt else "")
    frames = [
        {"type": "session.next.step.started", "data": {"sessionID": "ses_probe"}},
        {"type": "session.next.text.ended", "data": {"sessionID": "ses_probe", "text": text}},
        {
            "type": "session.next.step.ended",
            "data": {
                "sessionID": "ses_probe",
                "finish": "stop",
                "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}},
            },
        },
    ]
    for frame in frames:
        handler.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
        handler.wfile.flush()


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

    def do_GET(self):
        record("GET", self.path)
        if self.path == "/api/info":
            self.json(200, {"version": "probe"})
        elif self.path.startswith("/config/providers"):
            self.json(200, {
                "providers": [
                    {
                        "id": "myprovider",
                        "models": {
                            "model-a": {"variants": {"low": {}, "high": {}}},
                            "model-b": {},
                        },
                    },
                    {"id": "opencode", "models": {"free": {}}},
                ]
            })
        elif self.path.startswith("/api/model"):
            self.json(200, {
                "data": [
                    {"providerID": "myprovider", "id": "model-a", "variants": [{"id": "low"}, {"id": "high"}]},
                    {"providerID": "myprovider", "id": "model-b", "variants": []},
                    {"providerID": "opencode", "id": "free", "variants": []},
                ]
            })
        elif self.path == "/api/session/ses_probe":
            with lock:
                model = dict(state["model"])
            self.json(200, {"data": {"id": "ses_probe", "model": model}})
        elif self.path == "/api/session/ses_probe/message":
            self.json(200, {"data": [{
                "type": "assistant",
                "time": {"created": 1, "completed": 2},
                "finish": "stop",
                "content": [{"type": "text", "text": "EFFORT_OK " + state.get("prompt", "")}],
            }]})
        elif self.path == "/api/event":
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("connection", "keep-alive")
            self.end_headers()
            self.wfile.flush()
            try:
                while True:
                    events.get()
                    send_frames(self)
            except (BrokenPipeError, ConnectionResetError, OSError):
                return
        else:
            self.json(404, {})

    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        raw = self.rfile.read(length).decode("utf-8", "replace") if length else ""
        try:
            body = json.loads(raw) if raw else None
        except json.JSONDecodeError:
            body = raw
        record("POST", self.path, body)
        if self.path == "/api/session":
            model = (body or {}).get("model") or {}
            with lock:
                state["model"] = model
            self.json(200, {"data": {"id": "ses_probe", "model": model}})
        elif self.path == "/api/session/ses_probe/model":
            model = (body or {}).get("model") or {}
            with lock:
                state["model"] = model
            self.send_response(204)
            self.send_header("content-length", "0")
            self.end_headers()
        elif self.path == "/api/session/ses_probe/revert/clear":
            self.json(200, {})
        elif self.path == "/api/session/ses_probe/prompt":
            text = ((body or {}).get("prompt") or {}).get("text") or ""
            with lock:
                state["prompt"] = text
            self.json(200, {"data": {"id": "msg_probe"}})
            events.put(True)
        else:
            self.json(404, {})


server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
print(f"server listening on http://127.0.0.1:{port}", flush=True)
server.serve_forever()
'''


class TuiSession:
    def __init__(self, binary: Path, workdir: Path, env: dict[str, str], width: int, height: int):
        self.width = width
        self.height = height
        self.transcript = bytearray()
        self.pid, self.master = pty.fork()
        if self.pid == 0:
            os.chdir(workdir)
            os.execvpe(str(binary), [str(binary)], env)
        set_size(self.master, width, height)

    def screen_text(self) -> str:
        screen = Screen(self.width, self.height)
        screen.feed(bytes(self.transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(self.master, 0.1, self.transcript)
            if needle in self.screen_text():
                return True
        return False

    def wait_gone(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle not in self.screen_text():
                return True
            time.sleep(0.05)
        return False

    def type(self, keys: bytes, seconds: float = 0.4) -> None:
        os.write(self.master, keys)
        pump(self.master, seconds, self.transcript)

    def quit(self) -> int:
        try:
            self.type(b"/quit\r", 0.4)
        except OSError:
            pass
        return reap(self.pid, 5)


def read_log(path: Path) -> list[dict]:
    if not path.exists():
        return []
    entries = []
    for line in path.read_text(encoding="utf-8").splitlines():
        try:
            entries.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return entries


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-opencode-effort-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    no_hooks = root / "no-hooks"
    log = root / "server.jsonl"
    evidence = Path(args.evidence_dir) / f"opencode-effort-{int(time.time())}-{os.getpid()}"
    for directory in (home, project, bin_dir, no_hooks, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    fake = bin_dir / "opencode"
    fake.write_text(FAKE_OPENCODE)
    fake.chmod(0o755)

    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True, capture_output=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=project, check=True, capture_output=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True, capture_output=True)
    subprocess.run(["git", "config", "commit.gpgsign", "false"], cwd=project, check=True, capture_output=True)
    subprocess.run(["git", "config", "core.hooksPath", str(no_hooks)], cwd=project, check=True, capture_output=True)
    (project / "README.md").write_text("# opencode effort probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True, capture_output=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True, capture_output=True)

    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '/usr/bin:/bin')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_TEST_NO_AUTO_IMPORT="1",
        BATON_OPENCODE_EFFORT_LOG=str(log),
    )

    checks: list[tuple[str, bool]] = []
    session: TuiSession | None = None
    try:
        subprocess.run(
            [str(binary), "threads", "-C", str(project)],
            env=env,
            check=True,
            capture_output=True,
            text=True,
            timeout=30,
        )
        session = TuiSession(binary, project, env, args.width, args.height)
        if not session.wait("Ask anything", args.timeout):
            raise RuntimeError("TUI did not show the composer")
        pump(session.master, 1.0, session.transcript)

        # 1. `/switch opencode` -> default profile -> live catalog -> model.
        session.type(b"/switch opencode\r", 0.5)
        checks.append(("profile step for opencode", session.wait("Switch profile: opencode", args.timeout)))
        # The Enter that opened the profile step arms the held-key guard; the
        # Down/Up pair disarms it so Enter confirms the preselected row.
        session.type(b"\x1b[B\x1b[A\r", 0.5)
        checks.append(("model step lists opencode", session.wait("Model: opencode", args.timeout)))
        checks.append(("live catalog model visible", session.wait("myprovider/model-a", args.timeout)))
        session.type(b"model-a", 0.5)
        session.type(b"\r", 0.5)

        # 2. The effort step offers only what the model reports.
        checks.append((
            "effort step lists the reported variants",
            session.wait("Effort: opencode/myprovider/model-a, 1/3", args.timeout),
        ))
        screen = session.screen_text()
        (evidence / "effort-step-screen.txt").write_text(screen + "\n")
        checks.append((
            "effort row default",
            "default (harness/model default)" in screen,
        ))
        checks.append((
            "effort rows low and high",
            " low" in screen and " high" in screen,
        ))
        checks.append((
            "effort step omits unlisted max",
            "\n  max" not in screen and "❯ max" not in screen,
        ))

        # 3. Pick `high` (default, low, high -> two rows down) and commit.
        session.type(b"\x1b[B\x1b[B\r", 0.6)
        checks.append((
            "switch notice names the effort",
            session.wait("opencode/myprovider/model-a (default, effort high)", args.timeout),
        ))
        connection = sqlite3.connect(home / "baton.sqlite")
        try:
            row = connection.execute(
                "SELECT current_provider, current_model, reasoning_effort FROM threads ORDER BY updated_at DESC LIMIT 1"
            ).fetchone()
        finally:
            connection.close()
        checks.append((
            "thread stores the chosen variant",
            row is not None and row[0] == "opencode" and row[1] == "myprovider/model-a" and row[2] == "high",
        ))

        # 4. A turn sends the variant and reads the session back quietly.
        session.type(b"hi\r", 0.4)
        checks.append(("first turn completes", session.wait("EFFORT_OK hi", args.timeout)))
        pump(session.master, 0.6, session.transcript)
        entries = read_log(log)
        created = [e for e in entries if e["method"] == "POST" and e["path"] == "/api/session"]
        model_posts = [
            e for e in entries if e["method"] == "POST" and e["path"] == "/api/session/ses_probe/model"
        ]
        session_gets = [
            e for e in entries if e["method"] == "GET" and e["path"] == "/api/session/ses_probe"
        ]
        checks.append((
            "session create carries variant high",
            bool(created) and (created[-1]["body"] or {}).get("model", {}).get("variant") == "high",
        ))
        checks.append((
            "model select carries variant high",
            bool(model_posts)
            and (model_posts[-1]["body"] or {}).get("model", {}).get("variant") == "high",
        ))
        checks.append(("session is read back", bool(session_gets)))
        screen = session.screen_text()
        checks.append(("matching read-back stays quiet", "opencode reports variant" not in screen))

        # 5. `/effort max` is not a variant model-a lists: the command names
        #    the valid levels and opens the picker instead of setting it.
        session.type(b"/effort max\r", 0.5)
        checks.append((
            "effort command names the valid choices",
            session.wait("unknown effort max; choose default, low, high", args.timeout),
        ))
        session.type(b"\x1b", 0.4)

        # 6. A model with no reported variants falls back to the provider
        #    ladder, so `/effort max` is accepted there; moving back to model-a
        #    keeps the thread effort, and the next turn drops max, sends no
        #    variant, and says so.
        session.type(b"/model myprovider/model-b\r", 0.5)
        checks.append((
            "model command moves to model-b",
            session.wait("model set to myprovider/model-b", args.timeout),
        ))
        session.type(b"/effort max\r", 0.5)
        checks.append((
            "effort max accepted on a model with no reported variants",
            session.wait("reasoning effort set to max", args.timeout),
        ))
        session.type(b"/model myprovider/model-a\r", 0.5)
        checks.append((
            "model command moves back to model-a",
            session.wait("model set to myprovider/model-a", args.timeout),
        ))
        session.type(b"again\r", 0.4)
        checks.append(("second turn completes", session.wait("EFFORT_OK again", args.timeout)))
        checks.append((
            "dropped variant is named",
            session.wait(
                "opencode model myprovider/model-a has no variant max; using its default",
                args.timeout,
            ),
        ))
        pump(session.master, 0.5, session.transcript)
        entries = read_log(log)
        model_posts = [
            e for e in entries if e["method"] == "POST" and e["path"] == "/api/session/ses_probe/model"
        ]
        checks.append((
            "unlisted variant is not sent",
            bool(model_posts)
            and "variant" not in json.dumps((model_posts[-1]["body"] or {}).get("model", {})),
        ))
        (evidence / "final-screen.txt").write_text(session.screen_text() + "\n")
        (evidence / "server.jsonl").write_text(log.read_text(encoding="utf-8") if log.exists() else "")
    except Exception as error:  # noqa: BLE001
        checks.append((f"probe error: {error}", False))
    finally:
        if session is not None:
            exit_code = session.quit()
            checks.append(("clean /quit exit", exit_code == 0))

    passed = sum(1 for _, ok in checks if ok)
    summary = {
        "probe": "opencode_effort",
        "verified": bool(checks) and passed == len(checks),
        "checks": [{"name": name, "ok": ok} for name, ok in checks],
        "binary": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
