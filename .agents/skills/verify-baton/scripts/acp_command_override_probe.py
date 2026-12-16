#!/usr/bin/env python3
"""Prove a configured Cursor or Grok command override launches the wrapper.

The fake wrapper is absent from PATH, so only `commandOverrides.<harness>` can
start it. It records its argv and speaks just enough ACP to answer one small
turn. Cursor's status check is answered too. Zero network and zero key.
"""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    read_available,
    reap,
    set_size,
)


FAKE_WRAPPER = '''#!/usr/bin/env python3
import json
import os
import sys

log = os.environ.get("BATON_OVERRIDE_LOG")
if log:
    try:
        with open(log, "w", encoding="utf-8") as handle:
            json.dump(sys.argv, handle)
    except OSError:
        pass

if "status" in sys.argv:
    print("Logged in as probe")
    sys.exit(0)

serves = "acp" in sys.argv or ("agent" in sys.argv and "stdio" in sys.argv)
if not serves:
    print("wrapper 1.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "acp-override-1", "update": value},
    })


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "acp-override-1"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        update({
            "sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": "OVERRIDE_OK"},
        })
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

EXPECTED = {
    "cursor": ("acp",),
    "grok": ("agent", "stdio"),
}


def wait_for_screen(
    fd: int, needle: str, timeout: float, width: int, height: int, transcript: bytearray
) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        data = read_available(fd)
        if data:
            transcript.extend(data)
        screen = Screen(width, height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        if needle in "\n".join(screen.lines()):
            return True
        time.sleep(0.05)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--harness", choices=sorted(EXPECTED), required=True)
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

    root = Path(tempfile.mkdtemp(prefix=f"baton-{args.harness}-override-"))
    home = root / "home"
    workdir = root / "work"
    tools = root / "tools"
    log = root / "wrapper-argv.json"
    evidence = (Path(args.evidence_dir) / f"{args.harness}-command-override-{int(time.time())}").resolve()
    for path in (home, workdir, tools, evidence):
        path.mkdir(parents=True, exist_ok=True)
    wrapper = tools / "wrapper"
    wrapper.write_text(FAKE_WRAPPER)
    wrapper.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({
            "defaultProvider": args.harness,
            "defaultMode": "single",
            "commandOverrides": {args.harness: [str(wrapper), "lead-arg"]},
        })
        + "\n"
    )

    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_OVERRIDE_LOG"] = str(log)
    env["TERM"] = "xterm-256color"
    env["NO_COLOR"] = "1"
    # The wrapper is not on PATH, so a build without the override cannot run it.
    env["PATH"] = "/usr/bin:/bin"

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary), "--yolo", "--mode", "single"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    exit_code = None
    passed = False
    error = None
    served = None
    try:
        if not wait_for_screen(
            master, "Ask anything", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 1.0, transcript)

        os.write(master, b"hello\r")
        if not wait_for_screen(
            master, "OVERRIDE_OK", args.timeout, args.width, args.height, transcript
        ):
            raise RuntimeError("the override wrapper did not answer the turn")
        pump(master, 0.5, transcript)
        screen = Screen(args.width, args.height)
        screen.feed(bytes(transcript).decode("utf-8", "replace"))
        (evidence / "screen-passed.txt").write_text("\n".join(screen.lines()) + "\n")
        if not log.is_file():
            raise RuntimeError("the wrapper recorded no argv")
        served = json.loads(log.read_text())
        expected = [str(wrapper), "lead-arg", *EXPECTED[args.harness]]
        if served[: len(expected)] != expected:
            raise RuntimeError(f"unexpected wrapper argv: {served[:len(expected)]}")
        passed = True
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            if passed:
                os.write(master, b"\x1b")
                pump(master, 0.3, transcript)
                os.write(master, b"/quit\r")
                pump(master, 0.5, transcript)
            else:
                os.write(master, b"\x03\x03")
                pump(master, 0.5, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        summary = {
            "passed": passed and exit_code == 0 and error is None,
            "binary": binary_identity(binary),
            "harness": args.harness,
            "wrapper_argv": served,
            "error": error,
            "exit_code": exit_code,
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    sys.exit(main())
