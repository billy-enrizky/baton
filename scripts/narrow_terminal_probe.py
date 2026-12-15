#!/usr/bin/env python3
"""Prove a narrow 60x20 terminal wraps a long harness reply and keeps its tail.

The fake Codex app-server completes one turn with a long single-line reply that
ends in END-MARKER. If the transcript does not wrap, the marker is clipped off
the 60-column screen; if it wraps, the marker is visible after the turn.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "tui_probe", HERE.parent / ".agents/skills/verify-baton/scripts/tui_probe.py"
)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

LONG = ("wrapped harness text that keeps going across the narrow screen " * 4) + "END-MARKER"

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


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
              "result": {"thread": {"id": "narrow-thread", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id,
              "result": {"data": [{"model": "probe-model"}], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id,
              "result": {"turn": {"id": "narrow-turn", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": "narrow-thread",
            "turn": {"id": "narrow-turn", "status": "completed", "items": [
                {"type": "agentMessage", "id": "m", "text": "__LONG__"}]},
        }})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def rendered(transcript: bytearray, cols: int, rows: int) -> str:
    screen = probe.Screen(cols, rows)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def run(binary: str, timeout: float, evidence: Path) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-narrow-"))
    home = root / "home"
    repo = root / "repo"
    bin_dir = root / "bin"
    for directory in (home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (home / "config.json").write_text(json.dumps({"defaultMode": "single"}))
    fake = bin_dir / "codex"
    fake.write_text(FAKE_CODEX.replace("__LONG__", LONG))
    fake.chmod(0o755)
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = str(bin_dir) + os.pathsep + env.get("PATH", "")
    created = subprocess.run(
        [binary, "new", "narrow-probe", "--provider", "codex", "-C", str(repo)],
        env=env,
        capture_output=True,
        text=True,
    )
    if created.returncode != 0:
        raise RuntimeError(f"baton new failed: {created.stderr}")
    con = sqlite3.connect(home / "baton.sqlite")
    thread = con.execute("select id from threads limit 1").fetchone()[0]
    con.close()

    pid = None
    master = None
    try:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(repo)
            os.execvpe(binary, [binary, "-t", thread], env)
        probe.set_size(master, 60, 20)
        transcript = bytearray()
        if not probe.wait_for(master, "Ask anything", timeout, transcript):
            raise RuntimeError("TUI never became ready at 60x20")
        probe.pump(master, 0.8, transcript)
        os.write(master, b"go\r")
        deadline = time.time() + timeout
        final = ""
        while time.time() < deadline:
            data = probe.read_available(master)
            if data:
                transcript.extend(data)
            final = rendered(transcript, 60, 20)
            if "END-MARKER" in final:
                break
            time.sleep(0.05)
        if "END-MARKER" not in final:
            raise RuntimeError("the wrapped reply tail never appeared:\n" + final)
        (evidence / "narrow-screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        os.write(master, b"/quit\r")
        probe.pump(master, 0.5, transcript)
        probe.reap(pid, 5)
        pid = None
        return {"ok": True, "binary": binary, "size": "60x20", "evidence": str(evidence)}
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
    parser.add_argument("--timeout", type=float, default=45.0)
    parser.add_argument("--evidence-dir", default="")
    args = parser.parse_args()
    evidence = (
        Path(args.evidence_dir)
        if args.evidence_dir
        else Path("local_docs/verification/evidence") / f"narrow-terminal-{int(time.time())}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    print(json.dumps(run(args.binary, args.timeout, evidence), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
