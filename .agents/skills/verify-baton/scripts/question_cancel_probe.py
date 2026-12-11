#!/usr/bin/env python3
"""Prove a question left unanswered when its turn settles records a cause."""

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

from question_probe import SECRET, wait_for_screen, write_fake_codex  # noqa: E402
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402


def audit_events(binary: Path, home: Path) -> list[dict]:
    output = subprocess.run(
        [str(binary), "audit", "list", "--json"],
        env={**os.environ, "BATON_HOME": str(home)},
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return json.loads(output).get("events", [])


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-question-cancel-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    evidence = Path(args.evidence_dir) / f"question-cancel-probe-{int(time.time())}"
    for directory in (home, workdir, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    write_fake_codex(fake_bin)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "codex",
                "defaultMode": "single",
                "codex": {"mode": "api", "api_key": SECRET},
            }
        )
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_QUESTION_SETTLE"] = "1"
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary), "--yolo"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    before_exit: list[dict] = []
    overlay_gone = False
    passed = False
    error = None
    summary: dict[str, object] = {}
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"ask me a question\r")
        if not wait_for_screen(
            master, "Strict schemas or UI flexibility?", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the question")
        (evidence / "question-screen.txt").write_text(
            "\n".join(Screen(args.width, args.height).lines()) + "\n"
        )
        if not wait_for_screen(
            master, "question unanswered", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the settled turn did not render its completion")
        settled = Screen(args.width, args.height)
        settled.feed(bytes(transcript).decode("utf-8", "replace"))
        settled_text = "\n".join(settled.lines())
        overlay_gone = "Strict schemas or UI flexibility?" not in settled_text
        (evidence / "settled-screen.txt").write_text(settled_text + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        before_exit = audit_events(binary, home)
        (evidence / "audit-before-exit.json").write_text(
            json.dumps({"events": before_exit}, indent=2) + "\n"
        )
        os.write(master, b"/exit\r")
        pump(master, 1.0, transcript)
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
    finally:
        reap(pid, 5)
        try:
            os.close(master)
        except OSError:
            pass

    time.sleep(0.5)
    events = audit_events(binary, home)
    audit = {"events": events}
    if not events:
        error = error or "audit list returned no events"
    cancel = next(
        (event for event in events if event.get("action") == "question.cancel"),
        None,
    )
    (evidence / "audit.json").write_text(json.dumps(audit, indent=2) + "\n")
    summary = {
        "binary": binary_identity(binary),
        "cancel_row": cancel,
        "actions_before_exit": [event.get("action") for event in before_exit],
        "actions_after_exit": [event.get("action") for event in events],
        "overlay_gone": overlay_gone,
        "error": error,
    }
    passed = (
        error is None
        and overlay_gone
        and isinstance(cancel, dict)
        and cancel.get("result") == "turnEnded"
        and cancel.get("scope") == "approve"
        and bool(cancel.get("target"))
        and len(str(cancel.get("payload_digest", ""))) == 64
    )
    summary["passed"] = passed
    summary["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
