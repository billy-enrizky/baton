#!/usr/bin/env python3
"""Prove Tab leaves the settled orchestration report and opens the next worker tab."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shlex
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from orchestrate_worker_probe import FAKE_CODEX  # noqa: E402
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--max-tab-ms", type=int, default=250)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-report-tab-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"report-tab-probe-{int(time.time())}"
    for directory in (home, repo, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)

    agent = fake_bin / "fake_codex.py"
    agent.write_text(FAKE_CODEX)
    agent.chmod(0o755)
    codex = fake_bin / "codex"
    codex.write_text(
        "#!/bin/sh\n"
        f"exec {shlex.quote(sys.executable)} {shlex.quote(str(agent))} \"$@\"\n"
    )
    codex.chmod(0o755)
    (repo / "README.md").write_text("report tab probe\n")
    env_git = os.environ.copy()
    env_git["GIT_AUTHOR_NAME"] = "probe"
    env_git["GIT_AUTHOR_EMAIL"] = "probe@example.com"
    env_git["GIT_COMMITTER_NAME"] = "probe"
    env_git["GIT_COMMITTER_EMAIL"] = "probe@example.com"
    import subprocess
    subprocess.run(["git", "init", "-q"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "add", "README.md"], cwd=repo, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, env=env_git, check=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            os.environ,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
    marks: dict[str, float] = {}

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def pump_screen(seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.05)

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump_screen(0.05)
            if needle in read_screen():
                marks[key] = time.time()
                return True
        return False

    passed = False
    error = None
    summary: dict[str, object] = {}
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("TUI did not show the composer")
        for character in "/orchestrate say ok":
            os.write(master, character.encode())
            pump_screen(0.01)
        os.write(master, b"\r")
        if not wait_for("enter run", args.timeout, "preview"):
            raise RuntimeError("the orchestration preview did not appear")
        os.write(master, b"\r")
        if not wait_for("enter open", args.timeout, "report"):
            raise RuntimeError("the settled orchestration report did not appear")
        pump_screen(1.0)
        (evidence / "report-screen.txt").write_text(read_screen() + "\n")
        sent = time.time()
        os.write(master, b"\t")
        moved = wait_for("/answer", args.max_tab_ms / 1000, "tab_worker")
        switch_ms = int((marks["tab_worker"] - sent) * 1000) if moved else None
        pump_screen(0.3)
        worker_text = read_screen()
        report_closed = "enter open" not in worker_text
        (evidence / "worker-tab-screen.txt").write_text(worker_text + "\n")

        os.write(master, b"\x1b[Z")
        back_sent = time.time()
        back = wait_for("single | codex/gpt-6.2-sol", args.max_tab_ms / 1000, "backtab")
        back_ms = int((marks["backtab"] - back_sent) * 1000) if back else None
        (evidence / "orchestrator-screen.txt").write_text(read_screen() + "\n")

        summary = {
            "binary_sha256": binary_identity(binary),
            "report_seen": True,
            "worker_tab_seen": moved,
            "tab_worker_seen": moved,
            "tab_worker_ms": switch_ms,
            "report_closed": report_closed,
            "backtab_seen": back,
            "backtab_ms": back_ms,
            "max_tab_ms": args.max_tab_ms,
            "screen": "report-screen.txt",
        }
        passed = moved and report_closed and back and (switch_ms or 0) <= args.max_tab_ms
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        latest = Path(args.evidence_dir) / "report-tab-probe-latest.path"
        latest.write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
