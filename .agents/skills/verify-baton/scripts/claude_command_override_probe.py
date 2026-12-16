#!/usr/bin/env python3
"""Prove a configured Claude command override launches the wrapper.

The fake wrapper is absent from PATH, so only `commandOverrides.claude` can
start it. It records its argv and speaks just enough stream-json to answer one
small turn. Zero network and zero key.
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
    with open(log, "w", encoding="utf-8") as handle:
        json.dump(sys.argv, handle)

if "--version" in sys.argv or "-v" in sys.argv:
    print("wrapper 1.0.0")
    sys.exit(0)

for _line in sys.stdin:
    event = {
        "type": "stream_event",
        "session_id": "fake-override-claude",
        "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "OVERRIDE_OK"}},
    }
    sys.stdout.write(json.dumps(event) + "\\n")
    sys.stdout.flush()
    result = {
        "type": "result",
        "subtype": "success",
        "result": "OVERRIDE_OK",
        "session_id": "fake-override-claude",
        "usage": {"input_tokens": 1, "output_tokens": 1},
    }
    sys.stdout.write(json.dumps(result) + "\\n")
    sys.stdout.flush()
    break
'''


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

    root = Path(tempfile.mkdtemp(prefix="baton-claude-override-"))
    home = root / "home"
    workdir = root / "work"
    tools = root / "tools"
    log = root / "wrapper-argv.json"
    evidence = Path(args.evidence_dir) / f"claude-command-override-{int(time.time())}"
    home.mkdir(parents=True, exist_ok=True)
    workdir.mkdir(parents=True, exist_ok=True)
    tools.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    wrapper = tools / "wrapper"
    wrapper.write_text(FAKE_WRAPPER)
    wrapper.chmod(0o755)
    (home / "config.json").write_text(
        json.dumps({
            "defaultProvider": "claude",
            "defaultMode": "single",
            "commandOverrides": {"claude": [str(wrapper), "lead-arg"]},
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
        os.execvpe(str(binary), [str(binary)], env)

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
        text = "\n".join(screen.lines())
        (evidence / "screen-passed.txt").write_text(text + "\n")
        if not log.is_file():
            raise RuntimeError("the wrapper recorded no argv")
        served = json.loads(log.read_text())
        if served[:3] != [str(wrapper), "lead-arg", "-p"]:
            raise RuntimeError(f"unexpected wrapper argv: {served[:6]}")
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
