#!/usr/bin/env python3
"""Prove /worktree can cancel a task folder while a checkout clones.

A post-checkout hook clones from a local HTTP server that accepts the request
and never answers. The probe sends Ctrl+C after the clone is waiting, then
checks the notice, the elapsed time, both checkouts, both branches, and the
Git worktree metadata. It spends no model tokens and never touches the real
store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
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


def git(repo: Path, *args: str, env=None) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", *args], cwd=repo, env=env, capture_output=True, text=True, check=False
    )


def init_repo(repo: Path, env) -> None:
    repo.mkdir(parents=True)
    for command in (
        ("init", "-q"),
        ("config", "user.email", "probe@example.com"),
        ("config", "user.name", "probe"),
        ("config", "commit.gpgsign", "false"),
    ):
        git(repo, *command, env=env)
    (repo / "a.txt").write_text("base\n")
    git(repo, "add", "a.txt", env=env)
    git(repo, "commit", "-qm", "init", env=env)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--cancel-limit", type=float, default=5.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-worktree-cancel-"))
    home, plain, hanging, hooks, bin_dir = (
        root / "home",
        root / "plain",
        root / "hanging",
        root / "hooks",
        root / "bin",
    )
    for directory in (home, hooks, bin_dir):
        directory.mkdir()
    gitconfig = root / "gitconfig"
    gitconfig.write_text("")
    env = os.environ.copy()
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = str(gitconfig)
    init_repo(plain, env)
    init_repo(hanging, env)

    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    port = listener.getsockname()[1]
    clone_open = threading.Event()
    server_done = threading.Event()

    def serve() -> None:
        try:
            connection, _ = listener.accept()
            clone_open.set()
            connection.settimeout(20)
            while connection.recv(4096):
                pass
        except OSError:
            pass
        finally:
            server_done.set()
            try:
                listener.close()
            except OSError:
                pass

    server = threading.Thread(target=serve, daemon=True)
    server.start()
    hook = hooks / "post-checkout"
    hook.write_text(
        f"#!/bin/sh\ngit clone http://127.0.0.1:{port}/sub.git .hook-clone\n"
    )
    hook.chmod(0o755)
    git(hanging, "config", "core.hooksPath", str(hooks), env=env)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(plain)
        child_env = os.environ.copy()
        child_env["BATON_HOME"] = str(home)
        child_env["TERM"] = "xterm-256color"
        child_env["GIT_CONFIG_NOSYSTEM"] = "1"
        child_env["GIT_CONFIG_GLOBAL"] = str(gitconfig)
        os.execvpe(str(binary), [str(binary)], child_env)
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"worktree-cancel-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    elapsed = None
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        command = f"/worktree cancel probe --repo {plain} --repo {hanging}\r"
        os.write(master, command.encode())
        checks["creating notice"] = wait_for(
            master,
            "creating task folder",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        checks["hook clone waiting"] = clone_open.wait(args.timeout)
        started = time.time()
        os.write(master, b"\x03")
        checks["cancelled notice"] = wait_for(
            master,
            "task folder creation cancelled",
            args.cancel_limit,
            transcript,
            args.width,
            args.height,
        )
        elapsed = time.time() - started
        checks["within limit"] = elapsed <= args.cancel_limit
        server.join(5)
        checks["clone closed"] = server_done.is_set()
        worktrees = list((home / "worktrees").rglob("*")) if (home / "worktrees").exists() else []
        checks["folder removed"] = not any(path.is_dir() for path in worktrees)
        for label, repo in (("plain", plain), ("hanging", hanging)):
            listed = git(repo, "worktree", "list", "--porcelain", env=env)
            checks[f"{label} worktrees clean"] = listed.stdout.count("worktree ") == 1
            branches = git(repo, "branch", "--list", "baton/*", env=env)
            checks[f"{label} branches clean"] = branches.stdout.strip() == ""
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {
            "checks": checks,
            "passed": passed,
            "cancel_seconds": elapsed,
            "evidence": str(evidence),
        }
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
