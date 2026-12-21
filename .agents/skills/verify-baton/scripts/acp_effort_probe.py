#!/usr/bin/env python3
"""Prove a configured ACP agent receives the picked reasoning effort.

A fake ACP agent advertises a thought_level select. The probe drives the real
TUI, sets /effort high, sends a prompt, and reads the frames the agent saw.
A second agent advertises no level and must report the notice instead.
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
    unique_suffix,
)

FAKE_AGENT = r'''#!/usr/bin/env python3
import json, os, sys

LOG = os.environ.get("FAKE_AGENT_LOG", "")
ADVERTISE = os.environ.get("FAKE_AGENT_ADVERTISE", "1") == "1"
KEEP_MODEL = os.environ.get("FAKE_AGENT_KEEP_MODEL", "0") == "1"

def log(frame):
    if not LOG:
        return
    with open(LOG, "a") as handle:
        handle.write(json.dumps(frame) + "\n")

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

session_id = "effort-session"
turn = 0
current_model = "fake-model"
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except Exception:
        continue
    log(frame)
    method = frame.get("method")
    message_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message_id, "result": {"protocolVersion": 2}})
    elif method == "session/new":
        options = [{
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": "fake-model",
            "options": [
                {"value": "fake-model", "name": "Fake"},
                {"value": "other-model", "name": "Other"},
            ],
        }]
        if ADVERTISE:
            options.append({
                "id": "thinking_level", "name": "Thinking Level",
                "category": "thought_level", "type": "select", "currentValue": "medium",
                "options": [
                    {"value": "low", "name": "Low"},
                    {"value": "medium", "name": "Medium"},
                    {"value": "high", "name": "High"},
                ],
            })
        send({"jsonrpc": "2.0", "id": message_id,
              "result": {"sessionId": session_id, "configOptions": options}})
    elif method in ("session/resume", "session/load"):
        options = [{
            "id": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": current_model,
            "options": [
                {"value": "fake-model", "name": "Fake"},
                {"value": "other-model", "name": "Other"},
            ],
        }]
        if ADVERTISE:
            options.append({
                "id": "thinking_level", "name": "Thinking Level",
                "category": "thought_level", "type": "select", "currentValue": "medium",
                "options": [
                    {"value": "low", "name": "Low"},
                    {"value": "medium", "name": "Medium"},
                    {"value": "high", "name": "High"},
                ],
            })
        send({"jsonrpc": "2.0", "id": message_id,
              "result": {"sessionId": session_id, "configOptions": options}})
    elif method == "session/set_config_option":
        params = frame.get("params") or {}
        if params.get("configId") == "model":
            if KEEP_MODEL:
                pass
            else:
                current_model = params.get("value", current_model)
        if KEEP_MODEL and params.get("configId") == "model":
            send({"jsonrpc": "2.0", "id": message_id, "result": {"configOptions": [{
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": "fake-model",
                "options": [
                    {"value": "fake-model", "name": "Fake"},
                    {"value": "other-model", "name": "Other"},
                ],
            }]}})
        else:
            send({"jsonrpc": "2.0", "id": message_id, "result": {}})
    elif method in ("session/set_model", "session/set_mode"):
        send({"jsonrpc": "2.0", "id": message_id, "result": {}})
    elif method == "session/prompt":
        if method == "session/prompt":
            turn += 1
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text",
                                   "text": f"AGENT_REPLY_EFFORT_OK:{current_model}:{turn}"}},
        }})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "state_update", "state": "idle",
                       "stopReason": "end_turn"},
        }})
        send({"jsonrpc": "2.0", "id": message_id, "result": {"stopReason": "end_turn"}})
'''


class Run:
    def __init__(
        self, binary: Path, agent: str, advertise: bool, width: int, height: int, keep: bool = False
    ):
        self.root = Path(tempfile.mkdtemp(prefix=f"baton-effort-{agent}-"))
        self.home, self.repo = self.root / "home", self.root / "repo"
        self.home.mkdir()
        self.repo.mkdir()
        (self.repo / "README.md").write_text("effort probe\n")
        script = self.home / "fake_agent.py"
        script.write_text(FAKE_AGENT)
        script.chmod(0o755)
        (self.home / "config.json").write_text(
            json.dumps(
                {
                    "agents": {
                        agent: {
                            "command": sys.executable,
                            "args": [str(script)],
                            "model": "fake-model",
                        }
                    }
                }
            )
        )
        self.log = self.home / f"{agent}.log"
        self.width = width
        self.height = height
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(self.repo)
            env = os.environ.copy()
            env["BATON_HOME"] = str(self.home)
            env["TERM"] = "xterm-256color"
            env["NO_COLOR"] = "1"
            env["FAKE_AGENT_LOG"] = str(self.log)
            env["FAKE_AGENT_ADVERTISE"] = "1" if advertise else "0"
            env["FAKE_AGENT_KEEP_MODEL"] = "1" if keep else "0"
            os.execvpe(
                str(binary),
                [str(binary), "--yolo", "--mode", "single", "-p", agent],
                env,
            )
        self.pid = pid
        self.master = master
        self.transcript = bytearray()
        self.screen = Screen(width, height)
        self.offset = 0
        self.decoder = __import__("codecs").getincrementaldecoder("utf-8")("replace")
        set_size(master, width, height)

    def text(self) -> str:
        if self.offset < len(self.transcript):
            self.screen.feed(
                self.decoder.decode(bytes(self.transcript[self.offset :]), final=False)
            )
            self.offset = len(self.transcript)
        return "\n".join(self.screen.lines())

    def wait(self, needle: str, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(self.master)
            if data:
                self.transcript.extend(data)
            if needle in self.text():
                return True
            time.sleep(0.01)
        return False

    def send(self, text: str) -> None:
        for char in text:
            os.write(self.master, char.encode())
            pump(self.master, 0.004, self.transcript)
        os.write(self.master, b"\r")

    def quit(self) -> None:
        try:
            os.write(self.master, b"\x03")
            time.sleep(0.2)
            os.write(self.master, b"/quit")
            os.write(self.master, b"\r")
            pump(self.master, 0.3, self.transcript)
        except OSError:
            pass
        try:
            reap(self.pid, 5)
        except Exception:
            pass

    def frames(self) -> list[dict]:
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines() if line.strip()]


def level_frames(frames: list[dict]) -> list[dict]:
    found = []
    for frame in frames:
        params = frame.get("params") or {}
        if params.get("configId") == "thinking_level":
            found.append(params)
    return found


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--settle-ms", type=int, default=900)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    evidence = Path(args.evidence_dir) / f"acp-effort-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []

    advertised = Run(binary, "fake", True, args.width, args.height)
    try:
        assert advertised.wait("Ask anything", args.timeout), "composer missing"
        time.sleep(args.settle_ms / 1000)
        advertised.send("/effort high")
        checks.append(
            ("a configured agent opens the effort picker", advertised.wait("reasoning effort", 10))
        )
        advertised.send("Reply with EFFORT_OK")
        checks.append(
            ("reply arrives", advertised.wait("AGENT_REPLY_EFFORT_OK", args.timeout))
        )
        checks.append(("banner names the picked effort", "fake/fake-model@high" in advertised.text()))
        levels = level_frames(advertised.frames())
        checks.append(
            (
                "the agent received the thinking level",
                any(frame.get("value") == "high" for frame in levels),
            )
        )
        checks.append(("no level notice", "did not advertise a thinking level" not in advertised.text()))
        (evidence / "advertised-screen.txt").write_text(advertised.text())
    finally:
        advertised.quit()

    plain = Run(binary, "plain", False, args.width, args.height)
    try:
        assert plain.wait("Ask anything", args.timeout), "plain composer missing"
        time.sleep(args.settle_ms / 1000)
        plain.send("/effort high")
        plain.send("Reply with EFFORT_OK")
        checks.append(
            ("plain reply arrives", plain.wait("AGENT_REPLY_EFFORT_OK", args.timeout))
        )
        checks.append(
            (
                "a missing level reports the notice",
                "did not advertise a thinking level" in plain.text(),
            )
        )
        (evidence / "plain-screen.txt").write_text(plain.text())
    finally:
        plain.quit()

    keep = Run(binary, "keep", True, args.width, args.height, keep=True)
    try:
        assert keep.wait("Ask anything", args.timeout), "keep composer missing"
        time.sleep(args.settle_ms / 1000)
        keep.send("/model other-model")
        keep.send("Reply with KEPT_MODEL_OK")
        checks.append(
            ("kept reply arrives", keep.wait("AGENT_REPLY_EFFORT_OK:fake-model:1", args.timeout))
        )
        checks.append(
            (
                "the agent kept its model and the notice names it",
                "kept the model fake-model" in keep.text()
                and "other-model was declined" in keep.text(),
            )
        )
        checks.append(
            (
                "the thread records the kept model",
                "keep/fake-model" in keep.text() and "keep/other-model" not in keep.text(),
            )
        )
        # The kept model is on the thread now, so a second Enter dispatches a
        # new turn with it instead of replaying the declined pick.
        time.sleep(1.5)
        keep.send("Reply with KEPT_MODEL_OK")
        checks.append(
            (
                "second reply arrives with the kept model",
                keep.wait("AGENT_REPLY_EFFORT_OK:fake-model:2", args.timeout),
            )
        )
        model_frames = [
            frame.get("params") or {}
            for frame in keep.frames()
            if (frame.get("params") or {}).get("configId") == "model"
        ]
        checks.append(
            (
                "the declined pick is not replayed",
                len(model_frames) >= 2
                and model_frames[-2].get("value") == "other-model"
                and model_frames[-1].get("value") == "fake-model",
            )
        )
        (evidence / "keep-screen.txt").write_text(keep.text())
    finally:
        keep.quit()

    summary = {
        "passed": all(ok for _, ok in checks),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "binary": str(binary),
        "binary_identity": binary_identity(binary),
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
