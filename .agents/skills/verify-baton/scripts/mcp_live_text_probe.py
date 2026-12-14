#!/usr/bin/env python3
"""Prove a standalone MCP reader sees a serve host's live reply."""

from __future__ import annotations

import argparse
import json
import os
import pty
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from mcp_probe import Rpc  # noqa: E402
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import sys
import time

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    for text in ("LIVE_PARTIAL ", "LIVE_FINAL"):
        print(json.dumps({
            "type": "stream_event",
            "session_id": "mcp-live-text",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": text},
            },
        }), flush=True)
    time.sleep(4)
    print(json.dumps({
        "type": "result",
        "subtype": "success",
        "result": "LIVE_PARTIAL LIVE_FINAL",
        "session_id": "mcp-live-text",
        "usage": {"input_tokens": 1, "output_tokens": 2},
    }), flush=True)
    break
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-mcp-live-text-"))
    home = root / "home"
    project = root / "project"
    bin_dir = root / "bin"
    claude_home = root / "claude"
    for path in (home, project, bin_dir, claude_home):
        path.mkdir()
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=project, check=True)
    subprocess.run(
        ["git", "config", "user.email", "probe@example.com"], cwd=project, check=True
    )
    subprocess.run(["git", "config", "user.name", "probe"], cwd=project, check=True)
    (project / "README.md").write_text("mcp live text probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=project, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=project, check=True)
    project = project.resolve()
    env = {
        **os.environ,
        "BATON_HOME": str(home),
        "CLAUDE_CONFIG_DIR": str(claude_home),
        "PATH": f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
        "TERM": "xterm-256color",
        "VISUAL": "/bin/true",
        "EDITOR": "/bin/true",
    }
    subprocess.run(
        [str(binary), "new", "-p", "claude", "-C", str(project), "live thread"],
        env=env,
        check=True,
        capture_output=True,
        text=True,
        timeout=30,
    )
    listed = subprocess.run(
        [str(binary), "threads", "-C", str(project), "--json"],
        env=env,
        check=True,
        capture_output=True,
        text=True,
        timeout=30,
    )
    thread_id = json.loads(listed.stdout)[0]["thread_id"]

    host_pid, host_master = pty.fork()
    if host_pid == 0:
        os.chdir(root)
        os.execvpe(str(binary), [str(binary), "serve"], env)
    set_size(host_master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    live_result: dict = {}
    final_result: dict = {}
    error = None
    mcp = None
    try:
        checks["host ready"] = wait_screen(
            host_master, "host ready", 20, transcript, args.width, args.height
        )
        os.write(
            host_master,
            f"pair --scope read --scope operate --project {project}\r".encode(),
        )
        url = None
        deadline = time.time() + 15
        while url is None and time.time() < deadline:
            pump(host_master, 0.1, transcript)
            match = re.search(rb"baton://local#[^\s\x1b]+", bytes(transcript))
            if match:
                url = match.group(0).decode()
        if not url:
            raise RuntimeError("host printed no pairing URL")
        submitted = subprocess.run(
            [
                str(binary),
                "attach",
                "--url",
                url,
                "--thread",
                thread_id,
                "--submit",
                "stream please",
            ],
            env={**os.environ, "BATON_HOME": str(home)},
            capture_output=True,
            text=True,
            timeout=10,
        )
        checks["submit accepted"] = submitted.returncode == 0

        mcp = subprocess.Popen(
            [str(binary), "mcp"],
            cwd=project,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        rpc = Rpc(mcp)
        rpc.call(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "live-probe", "version": "1"},
            },
            timeout=8,
        )
        deadline = time.time() + 5
        while time.time() < deadline:
            _, live_result = rpc.tool(
                "baton_messages", {"thread": thread_id}, timeout=8
            )
            live = live_result.get("live")
            if isinstance(live, dict) and "LIVE_PARTIAL" in str(live.get("text", "")):
                break
            time.sleep(0.1)
        live = live_result.get("live")
        checks["mcp live text visible"] = (
            isinstance(live, dict)
            and live.get("streaming") is True
            and "LIVE_PARTIAL" in str(live.get("text", ""))
        )
        checks["mcp live names the harness"] = (
            isinstance(live, dict)
            and live.get("provider") == "claude"
            and live.get("model") is not None
        )
        deadline = time.time() + 15
        while time.time() < deadline:
            _, final_result = rpc.tool(
                "baton_messages", {"thread": thread_id}, timeout=8
            )
            messages = final_result.get("messages") or []
            if final_result.get("live") is None and any(
                "LIVE_PARTIAL LIVE_FINAL" in str(message.get("text", ""))
                for message in messages
            ):
                break
            time.sleep(0.2)
        checks["mcp live clears after the turn"] = final_result.get("live") is None
        checks["mcp final reply is stored"] = any(
            "LIVE_PARTIAL LIVE_FINAL" in str(message.get("text", ""))
            for message in (final_result.get("messages") or [])
        )
    except Exception as failure:
        error = str(failure)
    finally:
        if mcp is not None:
            try:
                mcp.terminate()
                mcp.wait(timeout=5)
            except Exception:
                mcp.kill()
        try:
            os.write(host_master, b"\x03")
            pump(host_master, 0.3, transcript)
        except OSError:
            pass
        reap(host_pid, 5)
    try:
        evidence = Path(args.evidence_dir) / f"mcp-live-text-{int(time.time())}-{os.getpid()}"
        evidence.mkdir(parents=True, exist_ok=True)
        (evidence / "live.json").write_text(json.dumps(live_result, indent=2) + "\n")
        (evidence / "final.json").write_text(json.dumps(final_result, indent=2) + "\n")
        (evidence / "host-screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        summary = {
            "checks": checks,
            "error": error,
            "binary": binary_identity(binary),
            "passed": error is None and len(checks) == 6 and all(checks.values()),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "mcp-live-text-latest.path").write_text(str(evidence))
        print(json.dumps(summary))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
