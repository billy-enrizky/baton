#!/usr/bin/env python3
"""Prove ${secret:NAME} expansion through the real /mcp sync path."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FAKE_SECURITY = r'''#!/bin/sh
cmd="$1"; shift
account=''
while [ $# -gt 0 ]; do
  case "$1" in
    -a) account="$2"; shift 2 ;;
    -w) shift ;;
    *) shift ;;
  esac
done
case "$cmd" in
  add-generic-password)
    IFS= read -r first
    IFS= read -r second
    [ "$first" = "$second" ] || exit 1
    printf '%s' "$first" > "$STORE/$account" ;;
  find-generic-password)
    [ -f "$STORE/$account" ] || exit 44
    cat "$STORE/$account" ;;
  delete-generic-password)
    [ -f "$STORE/$account" ] || exit 44
    rm -f "$STORE/$account" ;;
  *) exit 2 ;;
esac
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.05, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


class Env:
    def __init__(self, root: Path):
        self.root = root
        self.home = root / "baton"
        self.user_home = root / "user"
        self.claude = root / "claude"
        self.codex = root / "codex"
        self.xdg = root / "xdg"
        self.store = root / "store"
        self.bin = root / "bin"
        for path in (
            self.home,
            self.user_home,
            self.claude,
            self.codex,
            self.xdg,
            self.store,
            self.bin,
        ):
            path.mkdir(parents=True)
        self.security = self.bin / "security"
        self.security.write_text(FAKE_SECURITY)
        self.security.chmod(self.security.stat().st_mode | stat.S_IXUSR)
        (self.home / "mcp.json").write_text(
            json.dumps(
                {
                    "remote": {
                        "url": "https://example.test/mcp",
                        "headers": {"Authorization": "Bearer ${secret:TOKEN}"},
                        "enabled": True,
                    }
                }
            )
            + "\n"
        )

    def child_env(self) -> dict[str, str]:
        env = os.environ.copy()
        env["BATON_HOME"] = str(self.home)
        env["HOME"] = str(self.user_home)
        env["CURSOR_HOME"] = str(self.user_home / ".cursor")
        env["GROK_HOME"] = str(self.user_home / ".grok")
        env["CLAUDE_CONFIG_DIR"] = str(self.claude)
        env["CODEX_HOME"] = str(self.codex)
        env["XDG_CONFIG_HOME"] = str(self.xdg)
        env["BATON_KEYCHAIN_COMMAND"] = str(self.security)
        env["STORE"] = str(self.store)
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        return env


def run_sync(binary: Path, env: Env, workdir: Path, args) -> tuple[bool, str]:
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env.child_env())
    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        if not wait_for(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            return False, screen_text(transcript, args.width, args.height)
        os.write(master, b"/mcp\r")
        wait_for(master, "MCP servers", args.timeout, transcript, args.width, args.height)
        # The MCP action picker's last row is "sync to all harnesses".
        for _ in range(6):
            os.write(master, b"\x1b[B")
            pump(master, 0.05, transcript)
        os.write(master, b"\r")
        synced = wait_for(
            master, "MCP sync complete", args.timeout, transcript, args.width, args.height
        )
        pump(master, 0.3, transcript)
        return synced, screen_text(transcript, args.width, args.height)
    finally:
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except Exception:
            pass


def run_manager(
    binary: Path,
    env: Env,
    workdir: Path,
    args,
    set_value: str | None = None,
    remove: bool = False,
) -> tuple[bool, str]:
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env.child_env())
    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        if not wait_for(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            return False, screen_text(transcript, args.width, args.height)
        os.write(master, b"/mcp\r")
        wait_for(master, "MCP servers", args.timeout, transcript, args.width, args.height)
        for _ in range(3):
            os.write(master, b"\x1b[B")
            pump(master, 0.05, transcript)
        os.write(master, b"\r")
        if not wait_for(master, "MCP secrets:", args.timeout, transcript, args.width, args.height):
            return False, screen_text(transcript, args.width, args.height)
        wait_for(master, "TOKEN  ", args.timeout, transcript, args.width, args.height)
        if set_value is not None:
            os.write(master, b"s")
            if not wait_for(master, "MCP secret: TOKEN", args.timeout, transcript, args.width, args.height):
                return False, screen_text(transcript, args.width, args.height)
            # The activation key stays guarded for a second after the view
            # changes, so wait it out before typing a value that starts with s.
            pump(master, 1.1, transcript)
            os.write(master, set_value.encode())
            pump(master, 0.2, transcript)
            os.write(master, b"\r")
            if not wait_for(master, "stored MCP secret TOKEN", args.timeout, transcript, args.width, args.height):
                return False, screen_text(transcript, args.width, args.height)
        if remove:
            os.write(master, b"d")
            if not wait_for(master, "removed MCP secret TOKEN", args.timeout, transcript, args.width, args.height):
                return False, screen_text(transcript, args.width, args.height)
        rendered = screen_text(transcript, args.width, args.height)
        os.write(master, b"\x1b")
        wait_for(master, "Ask anything", 2.0, transcript, args.width, args.height)
        return True, rendered
    finally:
        try:
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except Exception:
            pass


def run_manager_reload(binary: Path, env: Env, workdir: Path, args) -> tuple[bool, str]:
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env.child_env())
    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        if not wait_for(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            return False, screen_text(transcript, args.width, args.height)
        os.write(master, b"/mcp\r")
        wait_for(master, "MCP servers", args.timeout, transcript, args.width, args.height)
        for _ in range(3):
            os.write(master, b"\x1b[B")
            pump(master, 0.05, transcript)
        os.write(master, b"\r")
        if not wait_for(master, "TOKEN  missing", args.timeout, transcript, args.width, args.height):
            return False, screen_text(transcript, args.width, args.height)
        result = subprocess.run(
            [str(binary), "secret", "set", "TOKEN"],
            input="sk-secret\n",
            text=True,
            capture_output=True,
            env=env.child_env(),
            timeout=30,
        )
        if result.returncode != 0:
            return False, screen_text(transcript, args.width, args.height)
        os.write(master, b"r")
        ok = wait_for(master, "TOKEN  stored", args.timeout, transcript, args.width, args.height)
        return ok, screen_text(transcript, args.width, args.height)
    finally:
        try:
            os.write(master, b"\x1b")
            pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except Exception:
            pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-mcp-secret-"))
    workdir = root / "project"
    workdir.mkdir()
    checks: dict[str, bool] = {}
    try:
        missing = Env(root / "missing")
        ok, screen = run_manager(binary, missing, workdir, args)
        checks["manager missing picker"] = ok and "TOKEN  missing" in screen
        ok, screen = run_sync(binary, missing, workdir, args)
        checks["missing sync ran"] = ok
        checks["missing secret named"] = "missing MCP secret TOKEN" in screen
        claude_state = missing.claude / ".claude.json"
        state = json.loads(claude_state.read_text()) if claude_state.is_file() else {}
        checks["missing server not written"] = "remote" not in state.get("mcpServers", {})

        stored = Env(root / "stored")
        ok, screen = run_manager(binary, stored, workdir, args, set_value="sk-secret")
        checks["manager stored"] = ok and "stored MCP secret TOKEN" in screen
        result = subprocess.run(
            [str(binary), "secret", "list"],
            text=True,
            capture_output=True,
            env=stored.child_env(),
            timeout=30,
        )
        checks["cli list sees stored"] = "TOKEN | stored" in result.stdout
        ok, screen = run_sync(binary, stored, workdir, args)
        checks["stored sync ran"] = ok
        checks["stored sync notice"] = "MCP sync complete" in screen
        state = json.loads((stored.claude / ".claude.json").read_text())
        server = state.get("mcpServers", {}).get("remote", {})
        checks["claude header expanded"] = (
            server.get("headers", {}).get("Authorization") == "Bearer sk-secret"
        )
        codex = (stored.codex / "config.toml").read_text() if (stored.codex / "config.toml").is_file() else ""
        checks["codex header expanded"] = "Bearer sk-secret" in codex
        opencode = stored.xdg / "opencode" / "opencode.json"
        text = opencode.read_text() if opencode.is_file() else ""
        checks["opencode header expanded"] = "Bearer sk-secret" in text
        checks["stored registry keeps reference"] = "${secret:TOKEN}" in (stored.home / "mcp.json").read_text()

        reload_env = Env(root / "reload")
        ok, screen = run_manager_reload(binary, reload_env, workdir, args)
        checks["manager reload sees a cli set"] = ok

        ok, screen = run_manager(binary, stored, workdir, args, remove=True)
        checks["manager removed"] = ok and "removed MCP secret TOKEN" in screen
        ok, screen = run_sync(binary, stored, workdir, args)
        checks["removed sync ran"] = ok
        checks["removed secret named"] = "missing MCP secret TOKEN" in screen

        evidence = Path(args.evidence_dir) / f"mcp-secret-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        summary = {
            "checks": checks,
            "passed": all(checks.values()),
            "binary": binary_identity(binary),
            "evidence": str(evidence),
            "screen": screen,
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (evidence / "screen.txt").write_text(screen + "\n")
        print(json.dumps({key: checks[key] for key in checks}))
        return 0 if summary["passed"] else 1
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
