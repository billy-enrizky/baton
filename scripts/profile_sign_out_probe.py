#!/usr/bin/env python3
"""Prove a signed-out profile moves new work to the next profile in the real TUI.

A scripted codex app-server fails the first turn with a sign-out error while
the active profile is `work`. The probe then runs `/new`: the preflight must
mark `work` signed out, move the active profile to `personal`, and the next
turn must complete under `personal`, all inside the TUI.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sqlite3
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "tui_probe", HERE.parent / ".agents/skills/verify-baton/scripts/tui_probe.py"
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

HOME = os.environ.get("BATON_HOME", "")


def active_profile():
    try:
        with open(os.path.join(HOME, "config.json"), encoding="utf-8") as handle:
            config = json.load(handle)
    except (OSError, ValueError):
        return ""
    return (config.get("activeProfiles") or {}).get("codex") or "default"


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


turn = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id,
              "result": {"thread": {"id": "probe-thread", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id,
              "result": {"data": [{"model": "probe-model"}], "nextCursor": None}})
    elif method == "turn/start":
        turn += 1
        send({"jsonrpc": "2.0", "id": request_id,
              "result": {"turn": {"id": "probe-turn-%d" % turn, "status": "inProgress"}}})
        if active_profile() == "personal":
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
                "threadId": "probe-thread",
                "turn": {"id": "probe-turn-%d" % turn, "status": "completed", "items": [
                    {"type": "agentMessage", "id": "m", "text": "personal profile answered"}]},
            }})
        else:
            send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
                "threadId": "probe-thread",
                "turn": {"id": "probe-turn-%d" % turn, "status": "failed",
                         "error": {"message": "not logged in: run codex login"}},
            }})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def rendered(transcript: bytearray, cols: int, rows: int) -> str:
    screen = probe.Screen(cols, rows)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_screen(master, transcript, needle: str, timeout: float, cols: int, rows: int) -> str:
    deadline = time.time() + timeout
    last = ""
    while time.time() < deadline:
        data = probe.read_available(master)
        if data:
            transcript.extend(data)
        last = rendered(transcript, cols, rows)
        if needle in last:
            return last
        time.sleep(0.05)
    raise RuntimeError(f"screen never showed {needle!r}; last screen:\n{last}")


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-sign-out-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(
        json.dumps(
            {
                "defaultMode": "single",
                "activeProfiles": {"codex": "work"},
                "profiles": {
                    "codex": {
                        "work": {"mode": "subscription"},
                        "personal": {"mode": "subscription"},
                    }
                },
            }
        )
    )
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX)
    fake.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(bin_dir) + os.pathsep + env.get("PATH", "")
    created = __import__("subprocess").run(
        [binary, "new", "sign-out-probe", "--provider", "codex", "-C", str(repo)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    db = home / "baton.sqlite"
    con = sqlite3.connect(db)
    thread = con.execute("select id from threads limit 1").fetchone()[0]
    con.close()

    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.execvpe(binary, [binary, "-t", thread], env)
        probe.set_size(master, 120, 40)
        transcript = bytearray()
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready")
        probe.pump(master, 1.0, transcript)
        os.write(master, b"hi\r")
        wait_screen(master, transcript, "not logged in", timeout, 120, 40)

        deadline = time.time() + timeout
        marks = []
        while time.time() < deadline:
            try:
                con = sqlite3.connect(db)
                marks = con.execute(
                    "select provider, profile from profile_sign_outs"
                ).fetchall()
                con.close()
            except sqlite3.Error:
                marks = []
            if any(row == ("codex", "work") for row in marks):
                break
            probe.pump(master, 0.1, transcript)
        if not any(row == ("codex", "work") for row in marks):
            raise RuntimeError(f"profile_sign_outs never recorded work: {marks}")

        os.write(master, b"/new\r")
        probe.pump(master, 0.8, transcript)
        os.write(master, b"hello again\r")
        wait_screen(master, transcript, "personal profile answered", timeout, 120, 40)

        config = json.loads((home / "config.json").read_text())
        active = (config.get("activeProfiles") or {}).get("codex")
        if active != "personal":
            raise RuntimeError(f"active codex profile is {active!r}, expected personal")

        final = rendered(transcript, 120, 40)
        (evidence / "sign-out-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"/quit\r")
        probe.pump(master, 0.6, transcript)
        probe.reap(pid, 5)
        pid = None
        return {
            "ok": True,
            "binary": binary,
            "active_profile": active,
            "sign_outs": marks,
            "evidence": str(evidence),
        }
    finally:
        if pid is not None:
            try:
                os.kill(pid, 15)
            except ProcessLookupError:
                pass
            probe.reap(pid, 3)
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=str(Path.home() / ".local/bin/baton"))
    parser.add_argument("--timeout", type=float, default=60.0)
    parser.add_argument("--evidence-dir", default="")
    args = parser.parse_args()
    evidence = (
        Path(args.evidence_dir)
        if args.evidence_dir
        else Path("local_docs/verification/evidence") / f"profile-sign-out-{int(time.time())}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    result = run(args.binary, args.timeout, evidence)
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
