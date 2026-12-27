#!/usr/bin/env python3
"""Prove a harness thought is live during the turn and stored after it.

A fake Codex app-server streams a thought, runs one command, streams a second
thought, then answers, holding at each stage. The probe drives a real
`baton serve` host over its socket: while the first thought streams the
`messages` page reports it under `live.reasoning` with an empty `live.text`;
the first tool start persists it and clears the live copy so the pre-tool
thought is not duplicated; the post-tool thought stays live beside the answer
until the turn ends; after settlement the stored transcript carries the
reasoning rows around the tool row and before the answer, in order.
"""

from __future__ import annotations

import argparse
import json
import os
import select
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import parse_qs, urlparse

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import binary_identity, unique_suffix  # noqa: E402

FIRST_THOUGHT = "Weighing the parser first. "
SECOND_THOUGHT = "Checking the loader."
ANSWER = "answer"

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import sys
import time


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


if "app-server" not in sys.argv:
    print("wrapper 1.0.0")
    sys.exit(0)


native_id = "fake-reasoning-row"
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
        turn_id = "fake-reasoning-row-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "item/reasoning/summaryTextDelta",
            "params": {"threadId": native_id, "delta": "Weighing the parser first. "},
        })
        time.sleep(2.0)
        send({
            "jsonrpc": "2.0",
            "method": "item/started",
            "params": {"threadId": native_id, "item": {"type": "commandExecution", "id": "call-1", "command": "echo hi", "cwd": "."}},
        })
        send({
            "jsonrpc": "2.0",
            "method": "item/completed",
            "params": {"threadId": native_id, "item": {"type": "commandExecution", "id": "call-1", "command": "echo hi", "cwd": ".", "status": "completed", "exitCode": 0, "aggregatedOutput": "hi"}},
        })
        time.sleep(2.0)
        send({
            "jsonrpc": "2.0",
            "method": "item/reasoning/summaryTextDelta",
            "params": {"threadId": native_id, "delta": "Checking the loader."},
        })
        time.sleep(2.0)
        send({
            "jsonrpc": "2.0",
            "method": "item/agentMessage/delta",
            "params": {"threadId": native_id, "turnId": turn_id, "itemId": "fake-answer", "delta": "answer"},
        })
        time.sleep(2.0)
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": native_id,
                "turn": {
                    "id": turn_id,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "fake-answer", "text": "answer"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def read_line(stream, timeout: float) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([stream], [], [], max(0.0, deadline - time.time()))
        if not ready:
            return None
        line = stream.readline()
        if not line:
            return None
        return line.rstrip("\n")
    return None


def wait_for_host(process: subprocess.Popen[str], timeout: float) -> list[str]:
    assert process.stderr is not None
    lines: list[str] = []
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stderr, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        lines.append(line)
        if "host ready" in line:
            return lines
    raise RuntimeError("host did not become ready: " + "\n".join(lines))


def wait_for_url(process: subprocess.Popen[str], timeout: float) -> str:
    assert process.stdout is not None
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = read_line(process.stdout, min(0.5, max(0.0, deadline - time.time())))
        if line is None:
            if process.poll() is not None:
                break
            continue
        if line.startswith("baton://local#"):
            return line
    raise RuntimeError("pair printed no URL")


def socket_request(
    home: Path,
    grant_id: str,
    secret: str,
    request_id: int,
    command: str,
    args: dict,
    timeout: float = 20.0,
) -> dict:
    body = json.dumps(
        {
            "v": 1,
            "kind": "request",
            "id": request_id,
            "command": command,
            "grant_id": grant_id,
            "secret": secret,
            "args": args,
        }
    ) + "\n"
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(timeout)
        client.connect(str(home / "serve.sock"))
        client.sendall(body.encode())
        response = bytearray()
        while not response.endswith(b"\n"):
            chunk = client.recv(65536)
            if not chunk:
                break
            response.extend(chunk)
    assert response, f"{command} returned no response"
    return json.loads(response.decode())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-reasoning-row-"))
    home, repo = root / "home", root / "repo"
    evidence = Path(args.evidence_dir) / f"reasoning-row-{unique_suffix()}"
    for directory in (home, repo, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / "README.md").write_text("reasoning row probe\n")
    wrapper = home / "fake_codex.py"
    wrapper.write_text(FAKE_CODEX)
    wrapper.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "codex",
                "defaultMode": "single",
                "commandOverrides": {"codex": [str(wrapper)]},
            }
        )
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["NO_COLOR"] = "1"
    for key in ("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CODEX_API_KEY"):
        env.pop(key, None)

    checks: dict[str, object] = {}
    summary: dict[str, object] = {
        "binary": binary_identity(binary),
        "checks": checks,
        "passed": False,
    }
    proc: subprocess.Popen[str] | None = None
    try:
        proc = subprocess.Popen(
            [str(binary), "serve"],
            cwd=repo,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        assert proc.stdin is not None
        wait_for_host(proc, args.timeout)
        proc.stdin.write("pair --label reasoning-row --scope read --scope operate\n")
        proc.stdin.flush()
        url = wait_for_url(proc, args.timeout)
        query = parse_qs(urlparse(url).fragment)
        grant_id = query["grant"][0]
        secret = query["secret"][0]
        summary["url_redacted"] = url.split("secret=", 1)[0] + "secret=<redacted>"

        request_id = 1
        created = socket_request(
            home,
            grant_id,
            secret,
            request_id,
            "thread-create",
            {
                "cwd": str(repo),
                "provider": "codex",
                "model": "fake-model",
                "permission_mode": "default",
                "title": "reasoning row probe",
            },
        )
        checks["thread create"] = created.get("ok") is True
        if not created.get("ok"):
            raise RuntimeError(f"thread-create failed: {created}")
        thread_id = created["result"]["thread"]["id"]
        summary["thread_id"] = thread_id

        request_id += 1
        submitted_at = time.time()
        submitted = socket_request(
            home,
            grant_id,
            secret,
            request_id,
            "submit",
            {
                "thread": thread_id,
                "text": "reason",
                "permission_mode": "default",
                "idempotency_key": "reasoning-row-probe-submit",
            },
        )
        checks["submit accepted"] = submitted.get("ok") is True
        if not checks["submit accepted"]:
            raise RuntimeError(f"submit failed: {submitted}")

        live_reasoning = None
        live_seen_ms = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            request_id += 1
            page = socket_request(
                home, grant_id, secret, request_id, "messages", {"thread": thread_id}
            )
            live = page.get("result", {}).get("live")
            if live and live.get("reasoning"):
                live_reasoning = live
                live_seen_ms = round((time.time() - submitted_at) * 1000, 1)
                break
            time.sleep(0.05)
        checks["live reasoning observed"] = live_reasoning is not None
        if live_reasoning is None:
            raise RuntimeError("messages never reported live.reasoning")
        checks["live reasoning text is the first thought"] = (
            live_reasoning.get("reasoning") == FIRST_THOUGHT
        )
        checks["live reasoning leaves live.text empty"] = live_reasoning.get("text") == ""
        checks["live reasoning is streaming"] = live_reasoning.get("streaming") is True
        summary["live_reasoning"] = live_reasoning
        summary["live_seen_ms"] = live_seen_ms

        def read_page() -> dict:
            nonlocal request_id
            request_id += 1
            return socket_request(
                home, grant_id, secret, request_id, "messages", {"thread": thread_id}
            )

        # The first tool start persists the pre-tool thought. Wait for the
        # stored row and for the live copy to clear, so polling never shows
        # the same text as both a stored Thought and a live Reasoning row.
        cleared_live = None
        pre_tool_rows = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            page = read_page()
            result = page.get("result", {})
            messages = result.get("messages", [])
            if any(
                message.get("role") == "reasoning"
                and message.get("text") == FIRST_THOUGHT.strip()
                for message in messages
            ):
                pre_tool_rows = messages
                live = result.get("live")
                if not live or (not live.get("reasoning") and not live.get("text")):
                    cleared_live = result
                    break
            time.sleep(0.05)
        checks["live reasoning clears at the pre-tool flush"] = cleared_live is not None
        checks["live block disappears while the tool runs"] = (
            cleared_live is not None
            and cleared_live.get("live") is None
            and cleared_live.get("running_turns") == 1
        )
        checks["pre-tool thought is stored once"] = (
            pre_tool_rows is not None
            and sum(1 for message in pre_tool_rows if message.get("role") == "reasoning")
            == 1
        )
        if cleared_live is None:
            raise RuntimeError(
                "messages never reported the stored thought with live.reasoning cleared"
            )

        # After the tool, the second thought streams live and is not stored
        # until the turn-end write.
        post_tool_live = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            page = read_page()
            result = page.get("result", {})
            live = result.get("live")
            if (
                live
                and live.get("reasoning") == SECOND_THOUGHT
                and live.get("text") == ""
            ):
                post_tool_live = result
                break
            time.sleep(0.05)
        checks["post-tool reasoning streams live after the tool"] = post_tool_live is not None
        checks["post-tool thought waits for the turn-end write"] = (
            post_tool_live is not None
            and sum(
                1
                for message in post_tool_live.get("messages", [])
                if message.get("role") == "reasoning"
            )
            == 1
        )
        if post_tool_live is None:
            raise RuntimeError("messages never reported the post-tool thought live")

        # The answer delta keeps the post-tool reasoning live beside live.text.
        answer_live = None
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            page = read_page()
            result = page.get("result", {})
            live = result.get("live")
            if (
                live
                and live.get("text") == ANSWER
                and live.get("reasoning") == SECOND_THOUGHT
            ):
                answer_live = result
                break
            time.sleep(0.05)
        checks["answer streams beside post-tool live reasoning"] = answer_live is not None
        checks["late reasoning is not stored before the turn ends"] = (
            answer_live is not None
            and sum(
                1
                for message in answer_live.get("messages", [])
                if message.get("role") == "reasoning"
            )
            == 1
            and not any(
                message.get("role") == "assistant"
                for message in answer_live.get("messages", [])
            )
        )
        if answer_live is None:
            raise RuntimeError("messages never reported live.text beside live.reasoning")
        summary["stages"] = {
            "pre_tool_clear": cleared_live.get("live"),
            "post_tool_live": post_tool_live.get("live"),
            "answer_live": answer_live.get("live"),
        }

        settled: list[dict] = []
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            request_id += 1
            page = socket_request(
                home, grant_id, secret, request_id, "messages", {"thread": thread_id}
            )
            result = page.get("result", {})
            settled = result.get("messages", [])
            if (
                result.get("live") is None
                and result.get("running_turns") == 0
                and any(message.get("role") == "assistant" for message in settled)
            ):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("the turn never settled")

        roles = [message.get("role") for message in settled]
        texts = [message.get("text") for message in settled]
        checks["stored roles are ordered around the tool row"] = roles == [
            "user",
            "reasoning",
            "tool",
            "reasoning",
            "assistant",
        ]
        checks["first reasoning row keeps its own text"] = texts[1] == FIRST_THOUGHT.strip()
        checks["second reasoning row follows the tool"] = texts[3] == SECOND_THOUGHT
        checks["assistant row keeps the answer"] = texts[4] == ANSWER
        checks["reasoning rows carry the provider"] = (
            settled[1].get("provider") == "codex" and settled[3].get("provider") == "codex"
        )
        checks["reasoning rows carry the turn"] = (
            settled[1].get("turn") == 1 and settled[3].get("turn") == 1
        )
        summary["stored"] = [
            {
                "role": message.get("role"),
                "text": message.get("text"),
                "turn": message.get("turn"),
                "provider": message.get("provider"),
            }
            for message in settled
        ]
        (evidence / "messages.json").write_text(json.dumps(settled, indent=2) + "\n")
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    except Exception as caught:  # noqa: BLE001
        summary["error"] = str(caught)
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
        summary["passed"] = (
            "error" not in summary
            and bool(checks)
            and all(bool(value) for value in checks.values())
        )
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
