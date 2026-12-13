#!/usr/bin/env python3
"""Prove /mcp list shows project-scoped servers from .mcp.json.

The probe writes a Claude-style project MCP file, starts the real TUI in that
directory, runs /mcp list, and checks the project row and its scope marker. It
spends no model tokens and never touches the real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = probe.Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        if needle in screen_text(transcript, width, height):
            return True
        time.sleep(0.02)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=15.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-mcp-project-"))
    home, repo = root / "home", root / "repo"
    home.mkdir()
    repo.mkdir()
    (repo / ".mcp.json").write_text(
        json.dumps(
            {
                "mcpServers": {
                    "proj": {"command": "npx", "args": ["-y", "project-server"]}
                }
            }
        )
        + "\n"
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary)], env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"mcp-project-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/mcp list\r")
        checks["project row"] = wait_for(
            master, "proj:", args.timeout, transcript, args.width, args.height
        )
        checks["scope marker"] = wait_for(
            master,
            "project .mcp.json",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"/mcp add --project added npx -y added-server\r")
        checks["add notice"] = wait_for(
            master,
            "added project MCP server added",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"/mcp list\r")
        checks["added row"] = wait_for(
            master,
            "added:",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        written = json.loads((repo / ".mcp.json").read_text())
        servers = written.get("mcpServers", {})
        checks["file keeps both"] = (
            set(servers) == {"proj", "added"}
            and servers["added"].get("args") == ["-y", "added-server"]
        )
        os.write(master, b"/mcp remove --project added\r")
        checks["remove notice"] = wait_for(
            master,
            "removed project MCP server added",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        after = json.loads((repo / ".mcp.json").read_text())
        checks["file removed"] = set(after.get("mcpServers", {})) == {"proj"}
        os.write(master, b"/mcp\r")
        checks["action picker"] = wait_for(
            master,
            "MCP servers | enter select",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        for _ in range(4):
            os.write(master, b"\x1b[B")
            probe.pump(master, 0.05, transcript)
        os.write(master, b"\r")
        checks["toggle picker"] = wait_for(
            master,
            "toggle MCP server | enter flip",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks["toggle project row"] = wait_for(
            master,
            "proj | project .mcp.json",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"\x1b")
        checks["toggle closed"] = wait_for(
            master,
            "Ask anything",
            2.0,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"/mcp\r")
        checks["remove action"] = wait_for(
            master,
            "remove a server",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        for _ in range(2):
            os.write(master, b"\x1b[B")
            probe.pump(master, 0.05, transcript)
        os.write(master, b"\r")
        checks["remove picker"] = wait_for(
            master,
            "remove MCP server |",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks["remove project row"] = wait_for(
            master,
            "proj | project .mcp.json",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"\r")
        checks["remove picker notice"] = wait_for(
            master,
            "removed project MCP server proj",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        final = json.loads((repo / ".mcp.json").read_text())
        checks["remove picker emptied the file"] = final.get("mcpServers") == {}
        os.write(master, b"/mcp\r")
        checks["add menu"] = wait_for(
            master,
            "MCP servers | enter select",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"\x1b[B")
        probe.pump(master, 0.05, transcript)
        os.write(master, b"\r")
        checks["add prefill"] = wait_for(
            master,
            "/mcp add",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks["add hint"] = wait_for(
            master,
            "type a name and a command",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {"checks": checks, "passed": passed, "evidence": str(evidence)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary))
        return 0 if passed else 1
    finally:
        try:
            os.write(master, b"/quit\r")
            probe.pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            probe.reap(pid, 5)
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
