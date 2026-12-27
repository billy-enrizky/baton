#!/usr/bin/env python3
"""Prove quick-open ranks exact path ends and searches past the 20,001-file cap."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size

FILLER_COUNT = 20_001


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def type_text(master, text: str, transcript) -> None:
    for character in text:
        os.write(master, character.encode())
        pump(master, 0.01, transcript)


def return_to_composer(master, transcript, width, height) -> bool:
    for _ in range(3):
        os.write(master, b"\x1b")
        if wait_for_screen(master, "Ask anything", 2.0, transcript, width, height):
            return True
    return False


def deterministic_listing_path(root: Path) -> str:
    """Pin ripgrep to sorted output so the file cap is deterministic across runs."""
    real_rg = shutil.which("rg")
    if real_rg is None:
        subprocess.run(
            ["git", "-c", "init.defaultBranch=main", "init", "-q"],
            cwd=root / "project",
            check=True,
        )
        return os.environ.get("PATH", "")
    bin_dir = root / "bin"
    bin_dir.mkdir()
    shim = bin_dir / "rg"
    shim.write_text(f'#!/bin/sh\nexec "{real_rg}" "$@" --sort path\n')
    shim.chmod(0o755)
    return f"{bin_dir}:{os.environ.get('PATH', '')}"


def create_fillers(project: Path, count: int) -> None:
    folder = project / "000"
    folder.mkdir(exist_ok=True)
    for index in range(count):
        (folder / f"{index:05}.txt").touch()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--result-timeout", type=float, default=8.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-quick-open-"))
    home = root / "home"
    project = root / "project"
    (project / "aaa" / "config").mkdir(parents=True)
    (project / "zzz" / "config").mkdir(parents=True)
    home.mkdir()
    (project / "aaa" / "config" / "default.ini.example").write_text("example\n")
    (project / "zzz" / "config" / "default.ini").write_text("exact\n")
    path_env = deterministic_listing_path(root)

    evidence = Path(args.evidence_dir) / f"quick-open-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_TEST_NO_AUTO_IMPORT"] = "1"
        env["TERM"] = "xterm-256color"
        env["PATH"] = path_env
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    timings: dict[str, float] = {}
    try:
        startup_started = time.time()
        ready = wait_for_screen(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        timings["startup_ms"] = round((time.time() - startup_started) * 1000, 1)
        checks.append(("composer", ready))
        if not ready:
            raise RuntimeError("composer did not render")

        type_text(master, "/files", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "small picker opens",
                wait_for_screen(
                    master, "files | 2", args.timeout, transcript, args.width, args.height
                ),
            )
        )
        type_text(master, "config default.ini", transcript)
        checks.append(
            (
                "exact path end ranks above a longer name",
                wait_for_screen(
                    master,
                    "❯ zzz/config/default.ini",
                    args.result_timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("path-end filter is shown", 'filter "config default.ini"' in screen))
        checks.append(("longer name is not selected", "❯ aaa/config/default.ini.example" not in screen))
        (evidence / "ranking.txt").write_text(screen)
        pump(master, 1.3, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "enter inserts the ranked exact path",
                wait_for_screen(
                    master,
                    "inserted zzz/config/default.ini",
                    args.result_timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        (evidence / "ranking-inserted.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        return_to_composer(master, transcript, args.width, args.height)

        create_fillers(project, FILLER_COUNT)
        (project / "zzzz" / "config").mkdir(parents=True)
        (project / "aaa" / "config" / "past-cap.ini.example").write_text("longer\n")
        (project / "zzzz" / "config" / "past-cap.ini").write_text("past cap\n")
        type_text(master, "/files", transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "capped picker opens",
                wait_for_screen(
                    master,
                    "inventory capped at 20,001",
                    args.timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        checks.append(
            (
                "bare picker shows the capped row count",
                "files | 20001" in screen_text(transcript, args.width, args.height),
            )
        )
        (evidence / "capped-initial.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )

        search_started = time.time()
        type_text(master, "config/past-cap.ini", transcript)
        found = wait_for_screen(
            master,
            "❯ zzzz/config/past-cap.ini",
            args.result_timeout,
            transcript,
            args.width,
            args.height,
        )
        timings["capped_path_search_ms"] = round((time.time() - search_started) * 1000, 1)
        checks.append(("full-tree search finds a path past the cap", found))
        screen = screen_text(transcript, args.width, args.height)
        checks.append(("path filter is shown", 'filter "config/past-cap.ini"' in screen))
        checks.append(
            (
                "longer path is not selected",
                "❯ aaa/config/past-cap.ini.example" not in screen,
            )
        )
        (evidence / "capped-path-search.txt").write_text(screen)
        pump(master, 1.3, transcript)
        os.write(master, b"\r")
        checks.append(
            (
                "enter inserts the path found past the cap",
                wait_for_screen(
                    master,
                    "inserted zzzz/config/past-cap.ini",
                    args.result_timeout,
                    transcript,
                    args.width,
                    args.height,
                ),
            )
        )
        (evidence / "capped-path-inserted.txt").write_text(
            screen_text(transcript, args.width, args.height)
        )
        return_to_composer(master, transcript, args.width, args.height)

        type_text(master, "/files", transcript)
        os.write(master, b"\r")
        wait_for_screen(
            master,
            "inventory capped at 20,001",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        search_started = time.time()
        type_text(master, "past-cap.ini", transcript)
        found = wait_for_screen(
            master,
            "❯ zzzz/config/past-cap.ini",
            args.result_timeout,
            transcript,
            args.width,
            args.height,
        )
        timings["capped_filename_search_ms"] = round((time.time() - search_started) * 1000, 1)
        checks.append(("full-tree search finds an exact filename past the cap", found))
        screen = screen_text(transcript, args.width, args.height)
        checks.append(
            (
                "exact filename outranks a longer filename",
                "❯ aaa/config/past-cap.ini.example" not in screen,
            )
        )
        (evidence / "capped-filename-search.txt").write_text(screen)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.2)
        except OSError:
            pass
        reap(pid, 5)

    (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height))
    identity = binary_identity(binary)
    summary = {
        "checks": {name: ok for name, ok in checks},
        "timings": timings,
        "binary": identity,
        "provenance_match": identity.get("provenance_match"),
        "model_tokens": 0,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2))
    latest = Path(args.evidence_dir) / "quick-open-latest.path"
    latest.parent.mkdir(parents=True, exist_ok=True)
    latest.write_text(str(evidence))
    print(json.dumps(summary["checks"]))
    print(json.dumps({"timings": timings, "provenance_match": identity.get("provenance_match")}))
    return 0 if all(ok for _, ok in checks) else 1


if __name__ == "__main__":
    sys.exit(main())
