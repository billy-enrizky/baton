#!/usr/bin/env python3
"""Prove /compact drives Claude's own compaction on the stored session.

The fake Claude CLI serves one short turn, records the provider session, then
answers a resumed /compact with a compact boundary and a result. The probe
drives the real TUI, selects Native claude compaction, and checks the notice
and the second invocation. It spends no model tokens and never touches the
real store.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import subprocess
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

log = Path(os.environ["BATON_COMPACT_LOG"])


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
    text = ""
    try:
        text = frame["message"]["content"][0]["text"]
    except (KeyError, IndexError, TypeError):
        pass
    record({"prompt": text})
    if text.strip() == "/compact":
        send({
            "type": "system",
            "subtype": "status",
            "status": "compacting",
            "session_id": "native-c1",
            "uuid": "s1",
            "parent_tool_use_id": None,
        })
        send({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_result": "success",
            "session_id": "native-c1",
            "uuid": "b1",
            "parent_tool_use_id": None,
            "compact_metadata": {
                "trigger": "manual",
                "pre_tokens": 100,
                "post_tokens": 20,
            },
        })
        send({
            "type": "result",
            "subtype": "success",
            "result": "Compacted",
            "session_id": "native-c1",
            "usage": {"input_tokens": 1, "output_tokens": 1},
        })
    else:
        send({
            "type": "stream_event",
            "session_id": "native-c1",
            "event": {
                "type": "content_block_delta",
                "delta": {"type": "text_delta", "text": "OK"},
            },
        })
        send({
            "type": "result",
            "subtype": "success",
            "result": "OK",
            "session_id": "native-c1",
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
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-compact-claude-"))
    home, repo, bin_dir = root / "home", root / "repo", root / "bin"
    for directory in (home, repo, bin_dir):
        directory.mkdir()
    log = root / "claude.log"
    agent = bin_dir / "fake_claude.py"
    agent.write_text(FAKE_CLAUDE)
    agent.chmod(0o755)
    claude = bin_dir / "claude"
    claude.write_text(
        "#!/bin/sh\nexec "
        + str(sys.executable)
        + " "
        + str(agent)
        + ' "$@"\n'
    )
    claude.chmod(0o755)
    (repo / "a.txt").write_text("base\n")
    for command in (
        ["git", "init", "-q"],
        ["git", "config", "user.email", "probe@example.com"],
        ["git", "config", "user.name", "probe"],
        ["git", "add", "a.txt"],
        ["git", "commit", "-qm", "init"],
    ):
        subprocess_env = dict(os.environ)
        subprocess_env["GIT_CONFIG_NOSYSTEM"] = "1"
        subprocess_env["GIT_CONFIG_GLOBAL"] = str(root / "gitconfig")
        (root / "gitconfig").write_text("")
        subprocess.run(command, cwd=repo, env=subprocess_env, check=True, capture_output=True)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["BATON_COMPACT_LOG"] = str(log)
        env["TERM"] = "xterm-256color"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        os.execvpe(
            str(binary),
            [str(binary), "-p", "claude", "--mode", "single"],
            env,
        )
    probe.set_size(master, args.width, args.height)
    transcript = bytearray()
    evidence = Path(args.evidence_dir) / f"compact-claude-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks = {}
    try:
        checks["composer"] = wait_for(
            master, "Ask anything", args.timeout, transcript, args.width, args.height
        )
        for character in "hello":
            os.write(master, character.encode())
            probe.pump(master, 0.01, transcript)
        os.write(master, b"\r")
        checks["turn completed"] = wait_for(
            master, "OK", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"/compact\r")
        checks["picker opens"] = wait_for(
            master,
            "Native Claude compaction",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        os.write(master, b"\r")
        checks["native compaction finished"] = wait_for(
            master,
            "native compaction finished",
            args.timeout,
            transcript,
            args.width,
            args.height,
        )
        calls = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
        resumes = [call for call in calls if call.get("argv")]
        compact_turn = [
            call
            for call in calls
            if call.get("argv")
            and "native-c1" in call["argv"]
            and "--resume" in call["argv"]
        ]
        prompts = [call for call in calls if call.get("prompt") == "/compact"]
        checks["resumed session"] = len(compact_turn) == 1
        checks["compact prompt"] = len(prompts) == 1
        checks["first turn stored"] = any(
            "native-c1" not in call.get("argv", []) for call in resumes
        )
        (evidence / "screen.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        passed = all(checks.values())
        summary = {"checks": checks, "passed": passed, "calls": calls}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps({"passed": passed, "checks": checks, "evidence": str(evidence)}))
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
