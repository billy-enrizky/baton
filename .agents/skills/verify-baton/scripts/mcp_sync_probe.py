#!/usr/bin/env python3
"""Prove `/mcp sync` writes a config each harness CLI accepts.

The probe seeds a stdio server and a remote HTTP server in an isolated
`BATON_HOME`, drives `/mcp sync` in the real TUI, then checks the Antigravity,
Codex, Claude Code, Cursor, Grok, and OpenCode configs the sync wrote and asks
the installed CLIs to read their own config. A missing harness CLI is reported
as skipped, not failed. No model call is made.
"""

import argparse
import importlib.util
import json
import os
import pty
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-mcp-sync-"))
    home, cwd = root / "home", root / "cwd"
    claude_dir, codex_home, xdg = root / "claude" / ".claude", root / "codex", root / "xdg"
    for directory in (home, cwd, claude_dir, codex_home, xdg):
        directory.mkdir(parents=True)
    (home / "mcp.json").write_text(
        json.dumps(
            {
                "stdio-probe": {"command": "/bin/echo", "args": ["ok"]},
                "remote-probe": {
                    "url": "http://127.0.0.1:1/mcp",
                    "headers": {"Authorization": "Bearer probe"},
                },
            },
            indent=2,
        )
    )
    env = os.environ.copy()
    env.update(
        {
            "BATON_HOME": str(home),
            "HOME": str(home),
            "CURSOR_HOME": str(home / ".cursor"),
            "GROK_HOME": str(home / ".grok"),
            "GEMINI_HOME": str(home / ".gemini"),
            "CLAUDE_CONFIG_DIR": str(claude_dir),
            "CODEX_HOME": str(codex_home),
            "XDG_CONFIG_HOME": str(xdg),
            "TERM": "xterm-256color",
        }
    )
    result: dict = {"binary": binary, "harnesses": {}, "skipped": []}
    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(binary, [binary], env)

        transcript = bytearray()

        def screen_text() -> str:
            screen = probe.Screen(120, 34)
            screen.feed(bytes(transcript).decode("utf-8", "replace"))
            return "\n".join(screen.lines())

        probe.set_size(master, 120, 34)
        if not probe.wait_for(master, "Ask anything", 15, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 2.0, transcript)
        os.write(master, b"/mcp sync\r")
        deadline = time.time() + timeout
        final = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            final = screen_text()
            if "MCP sync complete" in final:
                break
            time.sleep(0.1)
        probe.pump(master, 0.5, transcript)
        final = screen_text()
        (evidence / "mcp-sync-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        if "MCP sync complete" not in final:
            raise RuntimeError("MCP sync never finished")

        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        exit_code = probe.reap(pid, 5)
        if exit_code != -1:
            pid = None
        result["exit_code"] = exit_code

        opencode_config = xdg / "opencode" / "opencode.json"
        assert opencode_config.is_file(), opencode_config
        parsed = json.loads(opencode_config.read_text())
        servers = parsed.get("mcp", {}).get("servers", {})
        local = servers.get("stdio-probe", {})
        remote = servers.get("remote-probe", {})
        assert local.get("command") == ["/bin/echo", "ok"], local
        assert local.get("type") == "local", local
        assert remote.get("type") == "remote", remote
        assert remote.get("url") == "http://127.0.0.1:1/mcp", remote
        assert remote.get("headers", {}).get("Authorization") == "Bearer probe", remote
        result["harnesses"]["opencode_config"] = "ok"

        codex_config = codex_home / "config.toml"
        assert codex_config.is_file(), codex_config
        text = codex_config.read_text()
        assert 'url = "http://127.0.0.1:1/mcp"' in text, text
        assert "http_headers" in text, text
        assert "Authorization" in text, text
        result["harnesses"]["codex_config"] = "ok"

        claude_config = claude_dir / ".claude.json"
        assert claude_config.is_file(), claude_config
        parsed = json.loads(claude_config.read_text())
        servers = parsed.get("mcpServers", {})
        assert servers["remote-probe"]["type"] == "http", servers
        assert servers["remote-probe"]["url"] == "http://127.0.0.1:1/mcp", servers
        assert (
            servers["remote-probe"]["headers"]["Authorization"] == "Bearer probe"
        ), servers
        assert servers["stdio-probe"]["command"] == "/bin/echo", servers
        result["harnesses"]["claude_config"] = "ok"

        cursor_config = home / ".cursor" / "mcp.json"
        assert cursor_config.is_file(), cursor_config
        parsed = json.loads(cursor_config.read_text())
        servers = parsed.get("mcpServers", {})
        assert servers["stdio-probe"]["command"] == "/bin/echo", servers
        assert servers["stdio-probe"]["args"] == ["ok"], servers
        assert servers["remote-probe"]["url"] == "http://127.0.0.1:1/mcp", servers
        assert (
            servers["remote-probe"]["headers"]["Authorization"] == "Bearer probe"
        ), servers
        assert "type" not in servers["remote-probe"], servers
        result["harnesses"]["cursor_config"] = "ok"

        grok_config = home / ".grok" / "config.toml"
        assert grok_config.is_file(), grok_config
        text = grok_config.read_text()
        assert 'command = "/bin/echo"' in text, text
        assert 'url = "http://127.0.0.1:1/mcp"' in text, text
        assert "headers" in text and "Authorization" in text, text
        result["harnesses"]["grok_config"] = "ok"

        antigravity_config = home / ".gemini" / "config" / "mcp_config.json"
        assert antigravity_config.is_file(), antigravity_config
        parsed = json.loads(antigravity_config.read_text())
        servers = parsed.get("mcpServers", {})
        assert servers["stdio-probe"]["command"] == "/bin/echo", servers
        assert servers["stdio-probe"]["args"] == ["ok"], servers
        assert servers["remote-probe"]["url"] == "http://127.0.0.1:1/mcp", servers
        assert (
            servers["remote-probe"]["headers"]["Authorization"] == "Bearer probe"
        ), servers
        assert "type" not in servers["remote-probe"], servers
        result["harnesses"]["antigravity_config"] = "ok"

        checks = {
            "antigravity": (["agy", "mcp", "list"], "stdio-probe", "remote-probe"),
            "codex": (["codex", "mcp", "list", "--json"], "stdio-probe", "remote-probe"),
            "claude": (["claude", "mcp", "list"], "stdio-probe", "remote-probe"),
            "cursor": (["cursor-agent", "mcp", "list"], "stdio-probe", "remote-probe"),
            "grok": (["grok", "mcp", "list"], "stdio-probe", "remote-probe"),
            "opencode": (["opencode", "mcp", "list"], "stdio-probe", "remote-probe"),
        }
        for name, (command, first, second) in checks.items():
            if shutil.which(command[0]) is None:
                result["skipped"].append(name)
                continue
            completed = subprocess.run(
                command, env=env, capture_output=True, text=True, timeout=30
            )
            output = completed.stdout + completed.stderr
            assert completed.returncode == 0, output
            if command[0] == "codex":
                names = [row["name"] for row in json.loads(completed.stdout)]
                assert first in names and second in names, output
            else:
                assert first in output and second in output, output
            result["harnesses"][name] = "parsed"
        result["passed"] = exit_code == 0
        return result
    finally:
        if pid is not None:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except OSError:
                pass
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()

    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"mcp-sync-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, args.timeout, evidence)
    except Exception as error:  # noqa: BLE001 - a probe reports, it does not raise
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
