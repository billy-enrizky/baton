#!/usr/bin/env python3
"""Prove /limits reads Antigravity account windows in the real TUI."""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / ".agents/skills/verify-baton/scripts"))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

FAKE_AGY = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("1.5.22")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


if "usage" in sys.argv:
    marker = os.environ.get("BATON_PROBE_READS_FILE")
    reads = 0
    if marker:
        try:
            reads = len(open(marker, encoding="utf-8").read().splitlines())
        except FileNotFoundError:
            pass
        with open(marker, "a", encoding="utf-8") as handle:
            handle.write(f"{reads + 1}\n")
    first = reads == 0
    print(json.dumps({
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {"name": "Gemini", "buckets": [
                        {
                            "id": "gemini-5h",
                            "window": "5h",
                            "remaining_fraction": 0.9 if first else 0.7,
                            "reset_time": "2026-12-03T20:00:00Z",
                        },
                        {
                            "id": "gemini-weekly",
                            "window": "weekly",
                            "remaining_fraction": 0.25 if first else 0.1,
                            "reset_time": "1970-01-01T00:00:00Z",
                        },
                    ]},
                    {"name": "Claude & GPT", "buckets": [
                        {
                            "id": "3p-weekly",
                            "window": "weekly",
                            "remaining_fraction": 0.4 if first else 0.2,
                        }
                    ]},
                ]
            },
        },
    }))
    sys.exit(0)

if "acp" not in sys.argv:
    sys.exit(0)

for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "fake-antigravity"}})
    elif method in ("session/set_config_option", "session/set_mode", "session/resume", "session/load"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(fd: int, needles: list[str], timeout: float, width: int, height: int, transcript: bytearray) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(fd, 0.05, transcript)
        text = screen_text(transcript, width, height)
        if all(needle in text for needle in needles):
            return text
        time.sleep(0.02)
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-antigravity-limits-"))
    home = root / "home"
    workdir = root / "work"
    fake_bin = root / "bin"
    reads_file = root / "reads.txt"
    evidence = Path(args.evidence_dir) / f"antigravity-limits-{int(time.time())}"
    for directory in (home, workdir, fake_bin, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    profile = home / "antigravity" / "gemini"
    (profile / "antigravity-acp").mkdir(parents=True, exist_ok=True)
    (profile / "antigravity-acp" / "antigravity-oauth-token").write_text("token\n")
    agy = fake_bin / "agy"
    agy.write_text(FAKE_AGY)
    agy.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultProvider": "antigravity",
                "defaultMode": "single",
                "antigravity": {"mode": "subscription"},
                "defaultModels": {"antigravity": "gemini-3.7-flash"},
            }
        )
        + "\n"
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    env["BATON_PROBE_READS_FILE"] = str(reads_file)
    for key in ("GEMINI_API_KEY", "GOOGLE_API_KEY", "CODEX_CUSTOM_API_KEY"):
        env.pop(key, None)

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, args.width, args.height)
    transcript = bytearray()
    error = None
    passed = False
    try:
        if wait_for(master, ["Ask anything"], args.timeout, args.width, args.height, transcript) is None:
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)
        os.write(master, b"/limits\r")
        first = wait_for(
            master,
            ["Gemini | 5-hour", "10% used", "Claude & GPT | Weekly", "60% used"],
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        if first is None:
            raise RuntimeError("the first Antigravity snapshot did not render")
        (evidence / "first-screen.txt").write_text(first + "\n")
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        os.write(master, b"/limits\r")
        second = wait_for(
            master,
            ["Gemini | 5-hour", "30% used", "Claude & GPT | Weekly", "80% used"],
            args.timeout,
            args.width,
            args.height,
            transcript,
        )
        if second is None:
            raise RuntimeError("the second Antigravity snapshot did not render")
        if "rate-limit refresh failed" in second:
            raise RuntimeError("the limits report contains a refresh failure")
        (evidence / "second-screen.txt").write_text(second + "\n")
        reads = reads_file.read_text().splitlines() if reads_file.exists() else []
        if len(reads) != 2:
            raise RuntimeError(f"expected two usage reads, saw {len(reads)}")
        os.write(master, b"\x1b")
        pump(master, 0.2, transcript)
        os.write(master, b"/quit\r")
        pump(master, 0.5, transcript)
        passed = reap(pid, 5) == 0
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"\x1b")
            pump(master, 0.2, transcript)
            os.write(master, b"/quit\r")
            pump(master, 0.3, transcript)
        except OSError:
            pass
        try:
            reap(pid, 5)
        except (ChildProcessError, OSError):
            pass
        (evidence / "transcript.raw").write_bytes(bytes(transcript))

    summary = {
        "passed": passed and error is None,
        "binary": binary_identity(binary),
        "error": error,
        "reads": len(reads_file.read_text().splitlines()) if reads_file.exists() else 0,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
