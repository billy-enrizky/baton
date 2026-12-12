#!/usr/bin/env python3
"""Prove the live coordinator feed shows messages, collapsed tools, and expands."""

from __future__ import annotations

import argparse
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
from tui_probe import Screen, binary_identity, pump, read_available, reap, set_size, unique_suffix  # noqa: E402


def sgr_mouse(button: int, column: int, row: int, pressed: bool) -> bytes:
    return f"\x1b[<{button};{column + 1};{row + 1}{'M' if pressed else 'm'}".encode()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-planner-feed-"))
    home = root / "home"
    repo = root / "repo"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"planner-feed-probe-{unique_suffix()}"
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
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    (home / "roles.json").write_text(
        json.dumps(
            {
                "review": False,
                "roles": {
                    name: {
                        "provider": "codex",
                        "model": "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                    }
                    for name in ("orchestrator", "planner", "implementor", "reviewer")
                },
            }
        )
        + "\n"
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.email", "probe@example.com"], cwd=repo, check=True)
    subprocess.run(["git", "config", "user.name", "probe"], cwd=repo, check=True)
    (repo / "README.md").write_text("planner feed probe\n")
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-qm", "init"], cwd=repo, check=True)

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["PATH"] = f"{fake_bin}{os.pathsep}{env.get('PATH', '')}"
    env["BATON_PROBE_PLANNER_DELAY"] = "10"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-C", str(repo)],
            env,
        )

    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    error = None

    def read_screen() -> str:
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        return "\n".join(screen.lines())

    def wait_for(needle: str, timeout: float | None = None) -> bool:
        deadline = time.time() + (timeout or args.timeout)
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if needle in read_screen():
                return True
            time.sleep(0.02)
        return False

    try:
        if not wait_for("Ask anything", 20.0):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/orchestrate say ok\r")
        collapsed = wait_for("Ran 1 shell command · ctrl+t expand")
        checks.append(("collapsed tool summary", collapsed))
        (evidence / "collapsed-screen.txt").write_text(read_screen() + "\n")
        checks.append(("raw command hidden", "echo DEEP_TOOL" not in read_screen()))
        message_seen = wait_for("WORKER_DONE", 20.0)
        checks.append(("coordinator message visible", message_seen))
        feed = read_screen().splitlines()
        summary_row = next(
            (index for index, line in enumerate(feed) if "Ran 1 shell command" in line),
            -1,
        )
        message_row = next(
            (index for index, line in enumerate(feed) if "WORKER_DONE" in line),
            -1,
        )
        checks.append(
            ("message follows the tool summary", 0 <= summary_row < message_row)
        )
        (evidence / "feed-screen.txt").write_text(read_screen() + "\n")

        os.write(master, b"\x14")
        expanded = wait_for("shell echo DEEP_TOOL")
        checks.append(("ctrl+t expands", expanded))
        checks.append(("collapse hint", "ctrl+t collapse" in read_screen()))
        (evidence / "expanded-screen.txt").write_text(read_screen() + "\n")

        os.write(master, b"\x14")
        recollapsed = wait_for("Ran 1 shell command · ctrl+t expand")
        checks.append(("ctrl+t collapses", recollapsed))

        lines = read_screen().splitlines()
        row = next(
            (index for index, line in enumerate(lines) if "Ran 1 shell command" in line),
            0,
        )
        column = max(lines[row].find("Ran 1 shell command"), 0) if lines else 0
        os.write(master, sgr_mouse(0, column, row, True))
        os.write(master, sgr_mouse(0, column, row, False))
        clicked = wait_for("shell echo DEEP_TOOL", 10.0)
        checks.append(("click expands", clicked))
        (evidence / "click-screen.txt").write_text(read_screen() + "\n")

        os.write(master, sgr_mouse(0, column, row, True))
        os.write(master, sgr_mouse(0, column, row, False))
        checks.append(("click collapses", wait_for("Ran 1 shell command · ctrl+t expand", 10.0)))

        # The live block disappears when the run settles. The coordinator's
        # words and one collapsed tool count must survive in the transcript,
        # which sits behind the full-screen report until Esc closes it.
        settled = False
        settle_deadline = time.time() + 60.0
        while time.time() < settle_deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if any(
                "orchestration " in line and "completed" in line
                for line in read_screen().splitlines()
            ):
                settled = True
                break
            time.sleep(0.02)
        checks.append(("run settles", settled))
        (evidence / "settled-screen.txt").write_text(read_screen() + "\n")
        if settled:
            pump(master, 0.5, transcript)
            os.write(master, b"\x1b")
            pump(master, 1.0, transcript)
            trail = read_screen()
            (evidence / "settled-screen.txt").write_text(trail + "\n")
            checks.append(
                (
                    "coordinator trail persisted",
                    "coordinator | WORKER_DONE" in trail,
                )
            )
            checks.append(
                (
                    "collapsed tool count persisted",
                    "coordinator | Ran 1 shell command" in trail,
                )
            )
            checks.append(("live block gone", "ctrl+t expand" not in trail))
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
    finally:
        try:
            os.write(master, b"\x03")
            time.sleep(0.3)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
        try:
            os.close(master)
        except OSError:
            pass
        shutil.rmtree(root, ignore_errors=True)

    passed = error is None and all(ok for _, ok in checks)
    summary = {
        "binary": binary_identity(binary),
        "checks": checks,
        "error": error,
        "passed": passed,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
