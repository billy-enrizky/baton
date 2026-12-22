#!/usr/bin/env python3
"""Prove a terminal pane is offered and reopened after a restart."""

from __future__ import annotations

import argparse
import codecs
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

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size, unique_suffix  # noqa: E402


def start(binary: Path, home: Path, repo: Path, thread_id: str | None = None):
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["TERM"] = "xterm-256color"
        env.pop("NO_COLOR", None)
        argv = [str(binary), "--yolo", "-C", str(repo)]
        if thread_id:
            argv.extend(["-t", thread_id])
        os.execvpe(str(binary), argv, env)
    set_size(master, 120, 36)
    transcript = bytearray()
    screen = Screen(120, 36)
    state = {"offset": 0}
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read() -> str:
        if state["offset"] < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[state["offset"]:]), final=False))
            state["offset"] = len(transcript)
        return "\n".join(screen.lines())

    def wait(predicate, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.01, transcript)
            read()
            if predicate():
                return True
        return False

    return pid, master, screen, transcript, read, wait


def stop(pid: int, master: int) -> None:
    for _ in range(2):
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        time.sleep(0.2)
    try:
        reap(pid, 5)
    except Exception:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    home = Path(tempfile.mkdtemp(prefix="baton-pane-home-"))
    repo = Path(tempfile.mkdtemp(prefix="baton-pane-repo-"))
    evidence = Path(args.evidence_dir) / f"pane-reopen-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, object] = {"binary": binary_identity(binary)}
    passed = False
    try:
        (home / "config.json").write_text(json.dumps({
            "terminal": {
                "shell": "/bin/sh",
                "args": ["-c", (
                    'if [ -f .pane-history-marker ]; then '
                    'printf \'REOPENED_OK:%s\' "$PANE_REOPEN_ENV"; '
                    'else : > .pane-history-marker; echo OLDEST_SCROLLBACK_LINE; '
                    'i=1; while [ $i -le 140 ]; do echo SCROLL_$i; '
                    'i=$((i+1)); done; printf SCROLLBACK_OK; fi; sleep 30'
                )],
                "env": {"PANE_REOPEN_ENV": "env-restored"},
            }
        }))
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
        subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
        (repo / "README.md").write_text("pane probe\n")
        subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

        pid, master, screen, transcript, read, wait = start(binary, home, repo)
        assert wait(lambda: "Ask anything" in read(), 20), "composer missing"
        os.write(master, b"\x02")
        checks["pane opened"] = wait(lambda: "SCROLLBACK_OK" in read(), 20)
        (evidence / "screen-open.txt").write_text(read())
        os.write(master, b"\x07")
        checks["pane closed"] = wait(lambda: "terminal closed" in read(), 10)
        stop(pid, master)
        stride = home / "terminal-panes.json"
        checks["pane recorded"] = stride.is_file()
        recorded = json.loads(stride.read_text()) if stride.is_file() else {}
        checks["recorded program"] = any(
            row.get("program") == "/bin/sh" for row in recorded.values()
        )
        history = "\n".join(
            row.get("scrollback", "") for row in recorded.values() if isinstance(row, dict)
        )
        checks["scrollback recorded"] = (
            "OLDEST_SCROLLBACK_LINE" in history and "SCROLLBACK_OK" in history
        )

        pid, master, screen, transcript, read, wait = start(binary, home, repo)
        checks["pane auto-reopened"] = wait(lambda: "REOPENED_OK:env-restored" in read(), 20)
        checks["environment restored"] = "REOPENED_OK:env-restored" in read()
        checks["reopen note"] = "reopened" in read()
        os.write(master, b"\x1b[17~")
        wait(lambda: False, 0.4)
        os.write(master, b"/OLDEST_SCROLLBACK_LINE\r")
        checks["restored history search"] = wait(
            lambda: (
                "case: insensitive" in read()
                and "no match" not in read()
                and "OLDEST_SCROLLBACK_LINE" in read()
                and "SCROLL_2" in read()
            ),
            10,
        )
        (evidence / "screen-reopened.txt").write_text(read())
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        stop(pid, master)
        passed = all(
            checks[key] is True
            for key in (
                "pane opened",
                "pane closed",
                "pane recorded",
                "recorded program",
                "scrollback recorded",
                "pane auto-reopened",
                "environment restored",
                "reopen note",
                "restored history search",
            )
        )
    finally:
        for path in (home, repo):
            shutil.rmtree(path, ignore_errors=True)

    checks["passed"] = passed
    (evidence / "summary.json").write_text(json.dumps(checks, indent=2))
    (Path(args.evidence_dir) / "pane-reopen-latest.path").write_text(str(evidence))
    print(json.dumps(checks))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
