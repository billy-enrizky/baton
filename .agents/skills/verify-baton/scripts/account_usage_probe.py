#!/usr/bin/env python3
"""Prove /usage account in the real TUI.

A fake Codex app server answers `account/usage/read` with a member summary on
the first read and an empty response on the second. The picker must list the
account row and show the summary, and the command form must show the sign-in
hint when the account reports nothing.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size, wait_for  # noqa: E402

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

counter = os.environ["BATON_PROBE_COUNTER"]

def reads():
    try:
        return int(open(counter).read().strip() or "0")
    except FileNotFoundError:
        return 0

for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "account/usage/read":
        count = reads() + 1
        open(counter, "w").write(str(count))
        if count == 1:
            send({"jsonrpc": "2.0", "id": request_id, "result": {
                "summary": {
                    "lifetimeTokens": 1234567,
                    "peakDailyTokens": 45678,
                    "longestRunningTurnSec": 754,
                    "currentStreakDays": 3,
                    "longestStreakDays": 12,
                },
                "dailyUsageBuckets": [
                    {"startDate": "2026-12-18", "tokens": 12345},
                    {"startDate": "2026-12-19", "tokens": 0},
                    {"startDate": "2026-12-20", "tokens": 900},
                ],
            }})
        else:
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    parsed = Screen(width, height)
    parsed.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(parsed.lines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-account-usage-"))
    home = root / "home"
    project = root / "project"
    codex_home = root / "codex"
    bin_dir = root / "bin"
    for path in (home, project, codex_home, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    counter = root / "reads"
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    evidence = Path(args.evidence_dir) / f"account-usage-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CODEX_HOME=str(codex_home),
        BATON_PROBE_COUNTER=str(counter),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "codex", "-m", "codex-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    summary: dict = {}
    try:
        checks["ready"] = wait_for(master, "Ask anything", 25, transcript)
        pump(master, 1.0, transcript)
        os.write(master, b"/usage\r")
        checks["picker names the account row"] = wait_for(
            master, "Codex account", 8, transcript
        )
        for _ in range(8):
            os.write(master, b"\x1b[B")
            pump(master, 0.05, transcript)
        pump(master, 0.3, transcript)
        os.write(master, b"\r")
        checks["picker shows the summary"] = wait_for(master, "lifetime tokens", 10, transcript)
        pump(master, 0.4, transcript)
        summary_screen = screen_text(transcript, args.width, args.height)
        checks["picker shows a daily bucket"] = "2026-12-20" in summary_screen
        (evidence / "summary-screen.txt").write_text(summary_screen + "\n")
        os.write(master, b"\x1b")
        pump(master, 0.5, transcript)
        os.write(master, b"/usage account\r")
        checks["empty account names the login"] = wait_for(master, "codex login", 10, transcript)
        screen = screen_text(transcript, args.width, args.height)
        (evidence / "screen.txt").write_text(screen + "\n")
        summary = {
            "checks": checks,
            "reads": counter.read_text().strip() if counter.exists() else "0",
            "passed": all(checks.values()),
            "binary": str(binary),
        }
    except Exception as exc:  # noqa: BLE001
        summary = {"error": str(exc), "checks": checks, "passed": False}
        (evidence / "screen.txt").write_text(screen_text(transcript, args.width, args.height) + "\n")
    finally:
        try:
            os.write(master, b"\x03")
            pump(master, 0.2, transcript)
            os.write(master, b"\x03")
        except OSError:
            pass
        reap(pid, 5)
        import shutil

        shutil.rmtree(root, ignore_errors=True)
    summary["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
