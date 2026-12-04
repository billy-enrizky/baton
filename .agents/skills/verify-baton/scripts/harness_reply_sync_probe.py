#!/usr/bin/env python3
"""Measure harness-output to screen latency for every adapter family."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

MARKER = "SYNC_OK"
PROMPT = "Reply with a short confirmation. Do not use tools."
CASES = ("codex", "claude", "acp", "opencode")
GIT_REPOSITORY_ENV = (
    "GIT_ALT_OBJECT_DIRECTORIES",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
)

WRAPPER = """#!/bin/sh
printf '%s\\n' "$*" >> {calls}
exec {python} {agent} "$@" 2>> {errors}
"""

SYNC_GATE_HELPERS = r'''

def sync_gate(name, timeout=30.0):
    root = os.environ.get("BATON_SYNC_GATE_DIR")
    if not root:
        return True
    path = Path(root) / name
    deadline = time.time() + timeout
    while not path.exists() and time.time() < deadline:
        time.sleep(0.02)
    return path.exists()


def sync_ready():
    root = os.environ.get("BATON_SYNC_GATE_DIR")
    if root:
        Path(root, "ready").write_text("ready")


def sync_tool_emit():
    path = os.environ.get("BATON_SYNC_TOOL_EMIT_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))


def sync_turn_start():
    path = os.environ.get("BATON_SYNC_TURN_START_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))
'''


FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record_emit():
    path = os.environ.get("BATON_SYNC_EMIT_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))


native_id = f"fake-sync-{os.getpid()}"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        sync_turn_start()
        turn_id = "fake-sync-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        sync_ready()
        sync_gate("tool_release")
        sync_tool_emit()
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "item": {
                    "id": "sync-tool",
                    "type": "commandExecution",
                    "command": "echo SYNC_TOOL",
                    "status": "inProgress",
                },
            },
        })
        sync_gate("text_release")
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {
                "threadId": native_id,
                "turnId": turn_id,
                "itemId": "fake-sync-message",
                "delta": "SYNC_OK",
            },
        })
        record_emit()
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "fake-sync-message", "text": "SYNC_OK"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from pathlib import Path

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    sync_ready()
    sync_gate("tool_release")
    sync_tool_emit()
    tool_event = {
        "type": "assistant",
        "session_id": "fake-sync-claude",
        "message": {
            "content": [
                {
                    "type": "tool_use",
                    "id": "sync-tool",
                    "name": "shell",
                    "input": {"command": "echo SYNC_TOOL"},
                }
            ]
        },
    }
    sys.stdout.write(json.dumps(tool_event) + "\n")
    sys.stdout.flush()
    sync_gate("text_release")
    event = {
        "type": "stream_event",
        "session_id": "fake-sync-claude",
        "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "SYNC_OK"}},
    }
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()
    path = os.environ.get("BATON_SYNC_EMIT_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))
    result = {
        "type": "result",
        "subtype": "success",
        "result": "SYNC_OK",
        "session_id": "fake-sync-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }
    sys.stdout.write(json.dumps(result) + "\n")
    sys.stdout.flush()
    break
'''

FAKE_ACP = r'''#!/usr/bin/env python3
import json
import os
import sys
import time
from pathlib import Path

session_id = "fake-sync-acp"


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record_emit():
    path = os.environ.get("BATON_SYNC_EMIT_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": session_id}})
    elif method in ("session/set_model", "session/set_config_option", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        sync_ready()
        sync_gate("tool_release")
        sync_tool_emit()
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "sync-tool",
                    "title": "shell echo SYNC_TOOL",
                    "status": "in_progress",
                },
            },
        })
        sync_gate("text_release")
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "SYNC_OK"},
                },
            },
        })
        record_emit()
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"},
            },
        })
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
'''

FAKE_OPENCODE = r'''#!/usr/bin/env python3
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

if "--version" in sys.argv:
    print("opencode 2.0.0")
    sys.exit(0)


def arg_value(name, default):
    try:
        return sys.argv[sys.argv.index(name) + 1]
    except (ValueError, IndexError):
        return default


port = int(arg_value("--port", "0"))
prompt_ready = threading.Event()
session_id = "ses_sync"


def record_emit():
    path = os.environ.get("BATON_SYNC_EMIT_FILE")
    if path:
        Path(path).write_text(str(time.time_ns()))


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

    def do_GET(self):
        if self.path == "/api/info":
            self.reply(200, '{"version":"fake"}')
        elif self.path == "/api/event":
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("connection", "keep-alive")
            self.end_headers()
            if not prompt_ready.wait(10):
                return
            def send_event(event):
                payload = f"data: {json.dumps(event)}\n\n".encode()
                self.wfile.write(payload)
                self.wfile.flush()

            sync_ready()
            sync_gate("tool_release")
            sync_tool_emit()
            send_event({
                "type": "session.next.tool.called",
                "data": {
                    "sessionID": session_id,
                    "callID": "sync-tool",
                    "tool": "shell",
                    "input": {"command": "echo SYNC_TOOL"},
                },
            })
            sync_gate("text_release")
            send_event({"type": "session.next.text.delta", "data": {"sessionID": session_id, "delta": "SYNC_OK"}})
            record_emit()
            send_event({"type": "session.next.text.ended", "data": {"sessionID": session_id, "text": "SYNC_OK"}})
            send_event({
                "type": "session.next.step.ended",
                "data": {
                    "sessionID": session_id,
                    "finish": "stop",
                    "tokens": {"input": 1, "output": 1, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                },
            })
            time.sleep(0.25)
        else:
            self.reply(404, "{}")

    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        if length:
            self.rfile.read(length)
        if self.path == "/api/session":
            self.reply(200, json.dumps({"data": {"id": session_id}}))
        elif self.path == f"/api/session/{session_id}/revert/clear":
            self.reply(204)
        elif self.path == f"/api/session/{session_id}/model":
            self.reply(204)
        elif self.path == f"/api/session/{session_id}/prompt":
            prompt_ready.set()
            self.reply(200, json.dumps({"data": {"id": "msg_sync"}}))
        else:
            self.reply(404, "{}")


server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
print(f"server listening on http://127.0.0.1:{port}", flush=True)
server.serve_forever()
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def write_fake(bin_dir: Path, name: str, source: str) -> None:
    agent = bin_dir / f"{name}.py"
    source = source.replace(
        "#!/usr/bin/env python3\n",
        "#!/usr/bin/env python3\n" + SYNC_GATE_HELPERS,
        1,
    )
    agent.write_text(source)
    agent.chmod(0o755)
    calls = bin_dir / f"{name}.calls"
    errors = bin_dir / f"{name}.errors"
    wrapper = bin_dir / name
    wrapper.write_text(
        WRAPPER.format(
            calls=shlex.quote(str(calls)),
            python=shlex.quote(sys.executable),
            agent=shlex.quote(str(agent)),
            errors=shlex.quote(str(errors)),
        )
    )
    wrapper.chmod(0o755)


def fixture_env() -> dict[str, str]:
    return {
        key: value
        for key, value in os.environ.items()
        if key not in GIT_REPOSITORY_ENV
    }


def run_git(workdir: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(workdir), *args],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=fixture_env(),
    )


def case_env(case: str, root: Path, home: Path, bin_dir: Path) -> tuple[list[str], dict[str, str]]:
    env = fixture_env()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["VISUAL"] = "/bin/true"
    env["EDITOR"] = "/bin/true"
    env["BATON_SYNC_EMIT_FILE"] = str(root / "emit_at")
    env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
    if case == "codex":
        write_fake(bin_dir, "codex", FAKE_CODEX)
        return ["-p", "codex", "-m", "gpt-test"], env
    if case == "claude":
        write_fake(bin_dir, "claude", FAKE_CLAUDE)
        env["CLAUDE_CONFIG_DIR"] = str(root / "claude-config")
        return ["-p", "claude", "-m", "claude-test"], env
    if case == "acp":
        write_fake(bin_dir, "grok", FAKE_ACP)
        return ["-p", "grok", "-m", "grok-test"], env
    if case == "opencode":
        write_fake(bin_dir, "opencode", FAKE_OPENCODE)
        return ["-p", "opencode", "-m", "test/model"], env
    raise ValueError(f"unknown case {case}")


def run_case(
    case: str,
    binary: Path,
    evidence_root: Path,
    timeout: float,
    max_sync_ms: int,
    max_spinner_ms: int,
) -> dict:
    root = Path(tempfile.mkdtemp(prefix=f"baton-sync-{case}-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    gate_dir = root / "gate"
    for path in (home, workdir, bin_dir, gate_dir):
        path.mkdir()
    (workdir / "README.md").write_text("sync probe\n")
    run_git(workdir, "init", "-q")
    run_git(workdir, "config", "user.email", "probe@example.com")
    run_git(workdir, "config", "user.name", "probe")
    run_git(workdir, "config", "commit.gpgsign", "false")
    run_git(workdir, "add", "README.md")
    run_git(workdir, "commit", "-qm", "init")
    (workdir / "dirty.txt").write_text("checkpointed before the turn\n")
    args, env = case_env(case, root, home, bin_dir)
    env["BATON_SYNC_GATE_DIR"] = str(gate_dir)
    env["BATON_SYNC_TOOL_EMIT_FILE"] = str(root / "tool_emit_at")
    env["BATON_SYNC_TURN_START_FILE"] = str(root / "turn_start_at")
    evidence = evidence_root / f"harness-reply-sync-{case}-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single", *args], env)
    set_size(master, 120, 36)
    transcript = bytearray()
    marks: dict[str, float] = {}
    metrics: dict[str, object] = {"case": case}

    def wait_for(needle: str, limit: float, key: str) -> bool:
        deadline = time.time() + limit
        while time.time() < deadline:
            pump(master, 0.05, transcript)
            if needle in screen_text(transcript, 120, 36):
                marks[key] = time.time()
                return True
        return False

    def wait_for_file(path: Path, limit: float) -> bool:
        deadline = time.time() + limit
        while time.time() < deadline:
            pump(master, 0.02, transcript)
            if path.exists():
                return True
            time.sleep(0.01)
        return False

    try:
        if not wait_for("Ask anything", 20, "composer"):
            raise RuntimeError("composer missing")
        time.sleep(1.0)
        for character in PROMPT:
            os.write(master, character.encode())
            pump(master, 0.005, transcript)
        sent = time.time()
        os.write(master, b"\r")
        spinner = wait_for("Thinking", max_spinner_ms / 1000, "spinner")
        turn_start_seen = case != "codex" or wait_for_file(
            root / "turn_start_at", max_sync_ms / 1000
        )
        ready = wait_for_file(gate_dir / "ready", 5.0)
        if ready:
            (gate_dir / "tool_release").write_text("release")
        tool_emit_path = root / "tool_emit_at"
        tool_emit_seen = wait_for_file(tool_emit_path, 5.0)
        tool_emit_ns_live = None
        if tool_emit_seen:
            for _ in range(50):
                try:
                    tool_emit_ns_live = int(tool_emit_path.read_text())
                    break
                except (OSError, ValueError):
                    time.sleep(0.01)
        tool = False
        if tool_emit_ns_live:
            remaining = (
                tool_emit_ns_live / 1_000_000_000 + max_sync_ms / 1000 - time.time()
            )
            tool = wait_for("SYNC_TOOL", max(remaining, 0.001), "tool")
        (gate_dir / "text_release").write_text("release")
        seen = wait_for(MARKER, timeout, "marker")
        if seen:
            time.sleep(1.0)
            pump(master, 0.2, transcript)
    finally:
        for name in ("tool_release", "text_release"):
            try:
                (gate_dir / name).write_text("release")
            except OSError:
                pass
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
            os.write(master, b"/quit\r")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        command = {"codex": "codex", "claude": "claude", "acp": "grok", "opencode": "opencode"}[case]
        for name in ("calls", "errors"):
            source = bin_dir / f"{command}.{name}"
            if source.exists():
                shutil.copyfile(source, evidence / f"{command}.{name}")
        emit_source = root / "emit_at"
        emit_ns = int(emit_source.read_text()) if emit_source.exists() else None
        turn_start_source = root / "turn_start_at"
        turn_start_ns = (
            int(turn_start_source.read_text()) if turn_start_source.exists() else None
        )
        tool_emit_source = root / "tool_emit_at"
        tool_emit_ns = (
            int(tool_emit_source.read_text()) if tool_emit_source.exists() else None
        )
        shutil.rmtree(root, ignore_errors=True)

    screen = screen_text(transcript, 120, 36)
    (evidence / "screen.txt").write_text(screen)
    (evidence / "transcript.raw").write_bytes(bytes(transcript))
    seen_at = marks.get("marker")
    metrics.update(
        {
            "composer": "composer" in marks,
            "marker": MARKER in screen,
            "marker_in_prompt": MARKER in PROMPT,
            "submit_to_screen_ms": int((seen_at - sent) * 1000) if seen_at else None,
            "emit_to_screen_ms": int((seen_at - emit_ns / 1_000_000_000) * 1000)
            if seen_at and emit_ns
            else None,
            "spinner_ms": int((marks["spinner"] - sent) * 1000)
            if "spinner" in marks
            else None,
            "tool_visible_ms": int((marks["tool"] - sent) * 1000)
            if "tool" in marks
            else None,
            "tool_emit_to_screen_ms": int(
                (marks["tool"] - tool_emit_ns / 1_000_000_000) * 1000
            )
            if "tool" in marks and tool_emit_ns
            else None,
            "submit_to_harness_start_ms": int(
                turn_start_ns / 1_000_000 - sent * 1000
            )
            if turn_start_ns
            else None,
            "spinner": spinner,
            "tool": tool,
            "tool_marker_in_prompt": "SYNC_TOOL" in PROMPT,
            "emit_at_present": emit_ns is not None,
            "tool_emit_at_present": tool_emit_ns is not None,
            "turn_start_at_present": turn_start_ns is not None,
            "turn_start_seen": turn_start_seen,
        }
    )
    (evidence / "summary.json").write_text(json.dumps(metrics, indent=2))
    (evidence_root / "harness-reply-sync-latest.path").write_text(str(evidence))
    return metrics


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--max-sync-ms", type=int, default=1000)
    parser.add_argument("--max-spinner-ms", type=int, default=500)
    parser.add_argument("--case", choices=CASES, action="append", dest="cases")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence_root = Path(args.evidence_dir)
    evidence_root.mkdir(parents=True, exist_ok=True)
    cases = args.cases or list(CASES)
    results = []
    for case in cases:
        try:
            results.append(
                run_case(
                    case,
                    binary,
                    evidence_root,
                    args.timeout,
                    args.max_sync_ms,
                    args.max_spinner_ms,
                )
            )
        except Exception as error:  # noqa: BLE001
            results.append({"case": case, "error": str(error)})
    summary = {
        "cases": results,
        "max_sync_ms": args.max_sync_ms,
        "max_spinner_ms": args.max_spinner_ms,
        "passed": all(
            result.get("emit_to_screen_ms") is not None
            and result["emit_to_screen_ms"] <= args.max_sync_ms
            and (
                result["case"] != "codex"
                or (
                    result.get("submit_to_harness_start_ms") is not None
                    and result["submit_to_harness_start_ms"] <= args.max_sync_ms
                )
            )
            and result.get("tool_emit_to_screen_ms") is not None
            and result["tool_emit_to_screen_ms"] <= args.max_sync_ms
            and result.get("spinner_ms") is not None
            and result["spinner_ms"] <= args.max_spinner_ms
            and result.get("marker") is True
            and result.get("spinner") is True
            and result.get("tool") is True
            and result.get("marker_in_prompt") is False
            and result.get("tool_marker_in_prompt") is False
            for result in results
        ),
    }
    (evidence_root / f"harness-reply-sync-{int(time.time())}.json").write_text(
        json.dumps(summary, indent=2)
    )
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
