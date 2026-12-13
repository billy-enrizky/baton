#!/usr/bin/env python3
"""Prove a staged PDF reaches Claude as a document block.

The fake Claude CLI records the stream-json user content. The probe starts the
real TUI in Claude single mode, stages report.pdf with /file, sends a prompt,
and checks the document block, the cleaned text, and the transcript. It spends
no model tokens and never touches the real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("tui_probe", HERE / "tui_probe.py")
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

log = Path(os.environ["BATON_CLAUDE_FILE_LOG"])


def record(value):
    with log.open("a") as handle:
        handle.write(json.dumps(value) + "\n")


def send(value):
    print(json.dumps(value), flush=True)


if "-p" not in sys.argv and "--print" not in sys.argv:
    if "--version" in sys.argv or "-v" in sys.argv:
        print("2.1.332 (Fake Claude)")
    sys.exit(0)

record({"argv": sys.argv[1:]})
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    if frame.get("type") != "user":
        continue
    record({"content": frame.get("message", {}).get("content", [])})
    send({
        "type": "stream_event",
        "session_id": "file-c1",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "OK"},
        },
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": "OK",
        "session_id": "file-c1",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    })
    break
'''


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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-claude-file-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    (repo / "report.pdf").write_text("%PDF-1.4\n% baton file probe\n")
    log = root / "claude.log"
    agent = bin_dir / "fake_claude.py"
    agent.write_text(FAKE_CLAUDE)
    agent.chmod(0o755)
    claude = bin_dir / "claude"
    claude.write_text(
        "#!/bin/sh\nexec " + str(sys.executable) + " " + str(agent) + ' "$@"\n'
    )
    claude.chmod(0o755)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_CLAUDE_FILE_LOG"] = str(log)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "--provider", "claude", "--mode", "single"],
            env,
        )
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"claude-file-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/file report.pdf\r")
        probe.pump(master, 0.5, transcript)
        for character in "summarize":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks["turn completed"] = wait_for(
            master, "OK", args.timeout, transcript, args.width, args.height
        )
        checks["file in transcript"] = "file: report.pdf" in screen_text(
            transcript, args.width, args.height
        )
        calls = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
        content = next(
            (call["content"] for call in calls if "content" in call), []
        )
        document = next(
            (block for block in content if block.get("type") == "document"), None
        )
        text = " ".join(
            block.get("text", "")
            for block in content
            if block.get("type") == "text"
        )
        checks["document block"] = bool(
            document
            and document.get("source", {}).get("media_type") == "application/pdf"
            and str(document.get("source", {}).get("data", "")).startswith("JVBERi0")
        )
        checks["text clean"] = "summarize" in text and "[file:" not in text
        checks["no home path"] = str(root) not in log.read_text()
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {
            "checks": checks,
            "passed": passed,
            "content_types": [block.get("type") for block in content],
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
