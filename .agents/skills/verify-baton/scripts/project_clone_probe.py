#!/usr/bin/env python3
"""Prove /projects clone registers a repository and opens the project picker."""

from __future__ import annotations

import argparse
import codecs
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

from orchestrate_worker_probe import FAKE_CODEX  # noqa: E402
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-project-clone-"))
    home = root / "home"
    workdir = root / "workdir"
    source = root / "source-repo"
    destination = root / "cloned-dest"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"project-clone-probe-{int(time.time())}"
    for directory in (home, workdir, source, fake_bin, evidence):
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
    env_git = os.environ.copy()
    env_git["GIT_AUTHOR_NAME"] = "probe"
    env_git["GIT_AUTHOR_EMAIL"] = "probe@example.com"
    env_git["GIT_COMMITTER_NAME"] = "probe"
    env_git["GIT_COMMITTER_EMAIL"] = "probe@example.com"
    subprocess.run(["git", "init", "-q"], cwd=source, env=env_git, check=True)
    (source / "README.md").write_text("project clone probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=source, env=env_git, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=source, env=env_git, check=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.environ.update(env_git)
        os.environ["BATON_HOME"] = str(home)
        os.environ["TERM"] = "xterm-256color"
        os.environ["NO_COLOR"] = "1"
        os.environ["PATH"] = f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(workdir)],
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

    def pump(seconds: float) -> None:
        deadline = time.time() + seconds
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            time.sleep(0.002)

    def wait_for(needle: str, timeout: float, key: str) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(0.002)
            if needle in read_screen():
                marks[key] = time.time()
                return True
        return False

    def send(text: str) -> None:
        for character in text:
            os.write(master, character.encode())
            pump(0.004)

    summary: dict[str, object] = {}
    passed = False
    error = None
    try:
        if not wait_for("Ask anything", 20.0, "started"):
            raise RuntimeError("the TUI did not show the composer")
        send(f"/projects clone {source} {destination}")
        os.write(master, b"\r")
        cloned = wait_for("cloned cloned-dest", args.timeout, "cloned")
        picker = wait_for("projects |", args.timeout, "picker") and wait_for(
            "cloned-dest", 10.0, "project"
        )
        (evidence / "screen-cloned.txt").write_text(read_screen() + "\n")

        prefilled = False
        if cloned and picker:
            os.write(master, b"c")
            prefilled = wait_for("/projects clone ", 3.0, "prefilled")
        (evidence / "screen-prefilled.txt").write_text(read_screen() + "\n")

        removed = False
        if cloned and picker and prefilled:
            os.write(master, b"\x1b")
            pump(0.2)
            send("/projects")
            os.write(master, b"\r")
            if wait_for("projects |", 3.0, "reopened"):
                os.write(master, b"r")
                if wait_for("remove project |", 3.0, "remove_confirm"):
                    os.write(master, b"y")
                    removed = wait_for(
                        "removed project cloned-dest", 5.0, "removed"
                    )
        (evidence / "screen-removed.txt").write_text(read_screen() + "\n")

        added = False
        if removed:
            os.write(master, b"\x1b")
            pump(0.2)
            send(f"/projects add {destination}")
            os.write(master, b"\r")
            added = wait_for("added cloned-dest", 5.0, "added")
        (evidence / "screen-added.txt").write_text(read_screen() + "\n")

        started_thread = False
        if added:
            os.write(master, b"\r")
            started_thread = wait_for(
                "started a thread in cloned-dest", 5.0, "started_thread"
            )
        (evidence / "screen-started.txt").write_text(read_screen() + "\n")

        summary = {
            "binary_sha256": binary_identity(binary),
            "cloud": False,
            "cloned": cloned,
            "picker": picker,
            "prefilled": prefilled,
            "removed": removed,
            "added": added,
            "started_thread": started_thread,
            "destination_exists": (destination / "README.md").is_file(),
            "destination_after_remove": (destination / "README.md").is_file(),
            "screens": [
                "screen-cloned.txt",
                "screen-prefilled.txt",
                "screen-removed.txt",
                "screen-added.txt",
                "screen-started.txt",
            ],
        }
        passed = (
            cloned
            and picker
            and prefilled
            and removed
            and added
            and started_thread
            and bool(summary["destination_exists"])
            and bool(summary["destination_after_remove"])
        )
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary = {"error": error, "screen": read_screen()}
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "project-clone-probe-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
