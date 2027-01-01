#!/usr/bin/env python3
"""Prove /memory resolves Claude's local settings with the repository rule.

Scenario A starts the real TUI in a repository subdirectory whose repository
root has `.git` and `.claude` owned by this user: the effective auto-memory
state comes from the repository root's `settings.local.json`, and
`/memory --settings` opens that same file.

Scenario B starts in a repository subdirectory whose repository root has no
`.claude` entry: the local settings stay beside the working directory's
`.claude/settings.json`, for the effective state and the Memory settings row.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size, unique_suffix, wait_for  # noqa: E402


def screen_lines(transcript: bytearray, width: int, height: int) -> list[str]:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return [line.rstrip() for line in parsed.lines()]


def make_repo(repo: Path) -> None:
    repo.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["git", "init", "-q"],
        cwd=repo,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )


def scenario_a(
    binary: Path, root: Path, editor: Path, args: argparse.Namespace
) -> dict[str, bool]:
    home, claude, codex, repo = root / "home", root / "claude", root / "codex", root / "repo"
    for directory in (home, claude, codex):
        directory.mkdir(parents=True, exist_ok=True)
    make_repo(repo)
    (repo / ".claude").mkdir()
    repo_local = repo / ".claude" / "settings.local.json"
    repo_local.write_text('{"autoMemoryEnabled": false}\n')
    subdir = repo / "packages" / "api"
    (subdir / ".claude").mkdir(parents=True)
    (subdir / ".claude" / "settings.local.json").write_text(
        '{"autoMemoryEnabled": true}\n'
    )
    editor_out = root / "editor-a.txt"
    env = os.environ.copy()
    for key in (
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
        "CLAUDE_CODE_REMOTE_MEMORY_DIR",
        "CLAUDE_CODE_PROJECT_DIR_NAME",
        "CLAUDE_CODE_REMOTE",
    ):
        env.pop(key, None)
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude),
        CODEX_HOME=str(codex),
        BATON_PROBE_EDITOR_OUT=str(editor_out),
        TERM="xterm-256color",
        NO_COLOR="1",
        VISUAL=str(editor),
    )
    env.pop("EDITOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(subdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", args.timeout, transcript)
        pump(master, 1.5, transcript)
        os.write(master, b"/memory --settings\r")
        pump(master, 2.0, transcript)
        lines = screen_lines(transcript, args.width, args.height)
        checks["repository state"] = any(
            "effective off" in line and "local settings" in line for line in lines
        )
        checks["local row preselected"] = any(
            "❯" in line and "Local settings" in line for line in lines
        )
        os.write(master, b"\r")
        opened = ""
        for _ in range(30):
            pump(master, 0.2, transcript)
            if editor_out.exists():
                opened = editor_out.read_text().strip()
                if opened:
                    break
        checks["repository local file opened"] = (
            bool(opened) and Path(opened).resolve() == repo_local.resolve()
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    return checks


def scenario_b(
    binary: Path, root: Path, editor: Path, args: argparse.Namespace
) -> dict[str, bool]:
    home, claude, codex, repo = root / "home", root / "claude", root / "codex", root / "repo"
    for directory in (home, claude, codex):
        directory.mkdir(parents=True, exist_ok=True)
    make_repo(repo)
    subdir = repo / "packages" / "api"
    (subdir / ".claude").mkdir(parents=True)
    subdir_local = subdir / ".claude" / "settings.local.json"
    subdir_local.write_text('{"autoMemoryEnabled": false}\n')
    editor_out = root / "editor-b.txt"
    env = os.environ.copy()
    for key in (
        "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
        "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
        "CLAUDE_CODE_REMOTE_MEMORY_DIR",
        "CLAUDE_CODE_PROJECT_DIR_NAME",
        "CLAUDE_CODE_REMOTE",
    ):
        env.pop(key, None)
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude),
        CODEX_HOME=str(codex),
        BATON_PROBE_EDITOR_OUT=str(editor_out),
        TERM="xterm-256color",
        NO_COLOR="1",
        VISUAL=str(editor),
    )
    env.pop("EDITOR", None)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(subdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", args.timeout, transcript)
        pump(master, 1.5, transcript)
        os.write(master, b"/memory --settings\r")
        pump(master, 2.0, transcript)
        lines = screen_lines(transcript, args.width, args.height)
        checks["working directory state"] = any(
            "effective off" in line and "local settings" in line for line in lines
        )
        checks["local row preselected"] = any(
            "❯" in line and "Local settings" in line for line in lines
        )
        os.write(master, b"\r")
        opened = ""
        for _ in range(30):
            pump(master, 0.2, transcript)
            if editor_out.exists():
                opened = editor_out.read_text().strip()
                if opened:
                    break
        checks["working directory local file opened"] = (
            bool(opened) and Path(opened).resolve() == subdir_local.resolve()
        )
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.3, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
    return checks


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-memory-local-settings-"))
    editor = root / "editor.sh"
    editor.write_text("#!/bin/sh\nprintf '%s' \"$1\" > \"$BATON_PROBE_EDITOR_OUT\"\n")
    editor.chmod(0o755)
    checks: dict[str, bool] = {}
    try:
        for prefix, scenario in (("a", scenario_a), ("b", scenario_b)):
            checks.update(
                {
                    f"{prefix}: {name}": value
                    for name, value in scenario(
                        binary, root / prefix, editor, args
                    ).items()
                }
            )
    finally:
        shutil.rmtree(root, ignore_errors=True)
    evidence = Path(args.evidence_dir) / f"memory-local-settings-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    summary = {"checks": checks, "passed": all(checks.values()), "evidence": str(evidence)}
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
