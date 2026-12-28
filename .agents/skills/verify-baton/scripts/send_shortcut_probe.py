#!/usr/bin/env python3
"""Prove the configurable composer send shortcut end to end in the real TUI."""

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

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    unique_suffix,
)

CTRL_ENTER = b"\x1b[13;5u"
SHIFT_ENTER = b"\x1b[13;2u"
DOWN = b"\x1b[B"
RIGHT = b"\x1b[C"
ESCAPE = b"\x1b"
CLEAR_LINE = b"\x15"

FAKE_CODEX = r"""#!/usr/bin/env python3
import json
import os
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = os.environ.get("BATON_SEND_SHORTCUT_LOG")


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(turns, text):
    if log:
        with open(log, "a", encoding="utf-8") as handle:
            handle.write(json.dumps({"turn": turns, "text": text}) + "\n")


native_id = f"fake-native-{os.getpid()}"
turns = 0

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": native_id, "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turns += 1
        params = frame.get("params") or {}
        items = params.get("input") or []
        text = next(
            (
                item.get("text", "")
                for item in items
                if isinstance(item, dict) and item.get("type") == "text"
            ),
            "",
        )
        record(turns, text)
        turn_id = f"fake-turn-{turns}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        time.sleep(float(os.environ.get("DELAY_SECONDS", "0.5")))
        reply = f"ACK:{turns}"
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {
            "threadId": native_id, "turnId": turn_id,
            "itemId": f"fake-message-{turns}", "delta": reply}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {
            "threadId": native_id,
            "turn": {"id": turn_id, "status": "completed",
                     "items": [{"type": "agentMessage", "id": f"fake-message-{turns}", "text": reply}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"""


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


class TuiSession:
    def __init__(
        self,
        binary: Path,
        root: Path,
        name: str,
        config: dict | None,
        args: argparse.Namespace,
        evidence: Path,
    ) -> None:
        self.binary = binary
        self.name = name
        self.width = args.width
        self.height = args.height
        self.timeout = args.timeout
        self.evidence = evidence
        self.home = root / f"{name}-home"
        self.home.mkdir(parents=True, exist_ok=True)
        self.log = root / f"{name}-turns.log"
        if config is not None:
            (self.home / "config.json").write_text(json.dumps(config) + "\n")
        self.work = root / "work"
        self.bin_dir = root / "bin"
        self.delay = args.delay
        self.transcript = bytearray()
        self.pid: int | None = None
        self.master: int | None = None
        self.exit_code: int | None = None

    def start(self) -> None:
        env = os.environ.copy()
        env.update(
            BATON_HOME=str(self.home),
            BATON_SEND_SHORTCUT_LOG=str(self.log),
            PATH=f"{self.bin_dir}{os.pathsep}{env.get('PATH', '')}",
            DELAY_SECONDS=str(self.delay),
            TERM="xterm-256color",
            NO_COLOR="1",
        )
        self.pid, self.master = pty.fork()
        if self.pid == 0:
            os.chdir(self.work)
            os.execvpe(
                str(self.binary),
                [
                    str(self.binary),
                    "--yolo",
                    "--mode",
                    "single",
                    "-C",
                    str(self.work),
                ],
                env,
            )
        set_size(self.master, self.width, self.height)

    def screen(self) -> str:
        return screen_text(self.transcript, self.width, self.height)

    def poll(self, duration: float = 0.05) -> None:
        assert self.master is not None
        pump(self.master, duration, self.transcript)

    def write(self, data: bytes) -> None:
        assert self.master is not None
        os.write(self.master, data)

    def wait(self, predicate, timeout: float | None = None) -> bool:
        deadline = time.time() + (self.timeout if timeout is None else timeout)
        while time.time() < deadline:
            self.poll(0.03)
            if predicate(self.screen()):
                return True
        return False

    def wait_for(self, needle: str, timeout: float | None = None) -> bool:
        return self.wait(lambda text: needle in text, timeout)

    def turns(self) -> list[dict]:
        if not self.log.exists():
            return []
        return [
            json.loads(line)
            for line in self.log.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]

    def wait_turns(self, count: int, timeout: float | None = None) -> bool:
        return self.wait(lambda _: len(self.turns()) >= count, timeout)

    def wait_idle_after(self, ack: str, timeout: float | None = None) -> bool:
        if not self.wait_for(ack, timeout):
            return False
        return self.wait(lambda text: "steers the live turn" not in text, timeout)

    def snapshot(self, label: str) -> None:
        (self.evidence / f"{self.name}-{label}.txt").write_text(
            self.screen() + "\n", encoding="utf-8"
        )

    def close(self) -> None:
        assert self.master is not None and self.pid is not None
        try:
            self.write(ESCAPE + CLEAR_LINE)
            self.poll(0.2)
            self.write(b"/quit\r")
            self.poll(0.4)
        except OSError:
            pass
        self.exit_code = reap(self.pid, 5)
        (self.evidence / f"{self.name}-screen-final.txt").write_text(
            self.screen() + "\n", encoding="utf-8"
        )
        (self.evidence / f"{self.name}-transcript.raw").write_bytes(bytes(self.transcript))
        if self.log.exists():
            shutil.copyfile(self.log, self.evidence / f"{self.name}-turns.log")


def record(checks: dict[str, bool], missing: list[str], name: str, value: bool, gap: str) -> None:
    checks[name] = value
    if not value:
        missing.append(gap)


def scenario_settings_switches_to_ctrl_enter(
    binary: Path,
    root: Path,
    args: argparse.Namespace,
    evidence: Path,
    checks: dict[str, bool],
    missing: list[str],
) -> None:
    session = TuiSession(
        binary,
        root,
        "ctrl-enter",
        {
            "defaultProvider": "codex",
            "defaultMode": "single",
            "notifications": {"bell": False},
        },
        args,
        evidence,
    )
    session.start()
    try:
        record(
            checks,
            missing,
            "ctrl-enter ready",
            session.wait_for("Ask anything"),
            "the TUI did not show the composer",
        )
        session.poll(0.5)
        session.write(b"/settings\r")
        record(
            checks,
            missing,
            "ctrl-enter settings row starts at enter",
            session.wait_for("send shortcut: enter"),
            "the settings picker did not show the send shortcut row at enter",
        )
        session.snapshot("settings-enter")
        session.write(DOWN)
        record(
            checks,
            missing,
            "ctrl-enter settings row selected",
            session.wait_for(
                "options: [enter], ctrl-enter, shift-enter, ctrl-enter-multiline"
            ),
            "the settings picker did not select the send shortcut row",
        )
        session.write(RIGHT)
        record(
            checks,
            missing,
            "ctrl-enter settings value previewed",
            session.wait_for("send shortcut: ctrl-enter, current enter")
            and session.wait_for(
                "options: enter, [ctrl-enter], shift-enter, ctrl-enter-multiline"
            ),
            "the settings picker did not preview ctrl-enter",
        )
        session.write(b"\r")
        record(
            checks,
            missing,
            "ctrl-enter settings notice",
            session.wait_for("send shortcut set to ctrl-enter"),
            "the settings picker did not confirm the ctrl-enter shortcut",
        )
        session.snapshot("settings-set")
        config = json.loads((session.home / "config.json").read_text(encoding="utf-8"))
        record(
            checks,
            missing,
            "ctrl-enter config persisted",
            config.get("sendShortcut") == "ctrl-enter",
            f"config.json kept sendShortcut={config.get('sendShortcut')!r}",
        )
        session.write(ESCAPE)
        record(
            checks,
            missing,
            "ctrl-enter settings closed",
            session.wait(lambda text: "Settings: global and codex" not in text),
            "escape did not close the settings picker",
        )
        session.poll(0.2)

        session.write(b"hello")
        session.poll(0.2)
        session.write(b"\r")
        session.poll(0.4)
        plain_enter_screen = session.screen()
        session.snapshot("enter-newline")
        record(
            checks,
            missing,
            "ctrl-enter plain enter adds a newline",
            "hello" in plain_enter_screen
            and "\u203a hello" not in plain_enter_screen
            and session.turns() == [],
            "plain Enter submitted or dropped the draft under ctrl-enter",
        )
        session.write(b"world")
        session.poll(0.2)
        session.write(CTRL_ENTER)
        record(
            checks,
            missing,
            "ctrl-enter chord submits the draft",
            session.wait_turns(1),
            "ctrl+enter did not submit the two-line draft",
        )
        turns = session.turns()
        record(
            checks,
            missing,
            "ctrl-enter draft text kept the break",
            bool(turns) and turns[0].get("text") == "hello\nworld",
            f"turn one text was {turns[0].get('text') if turns else None!r}",
        )
        record(
            checks,
            missing,
            "ctrl-enter transcript shows the prompt",
            session.wait_for("\u203a hello"),
            "the submitted prompt did not reach the transcript",
        )
        record(
            checks,
            missing,
            "ctrl-enter running hint names the chord",
            session.wait_for("ctrl+enter steers the live turn")
            and session.wait_for("shift+enter adds a newline"),
            "the running hint did not name ctrl+enter or the newline chord",
        )
        session.snapshot("running-hint")
        record(
            checks,
            missing,
            "ctrl-enter turn completed",
            session.wait_idle_after("ACK:1"),
            "the ctrl-enter turn did not complete",
        )

        session.write(b"/he")
        record(
            checks,
            missing,
            "ctrl-enter completion list opens",
            session.wait_for("/help"),
            "the /help completion did not open",
        )
        session.write(b"\r")
        record(
            checks,
            missing,
            "ctrl-enter plain enter accepts a completion",
            session.wait_for("enter runs it; /help [all]")
            and len(session.turns()) == 1,
            "plain Enter did not complete /he to /help under ctrl-enter",
        )
        session.snapshot("completion")
        session.write(CLEAR_LINE)
        session.poll(0.2)
    finally:
        session.close()


def scenario_ctrl_enter_multiline(
    binary: Path,
    root: Path,
    args: argparse.Namespace,
    evidence: Path,
    checks: dict[str, bool],
    missing: list[str],
) -> None:
    session = TuiSession(
        binary,
        root,
        "ctrl-enter-multiline",
        {
            "defaultProvider": "codex",
            "defaultMode": "single",
            "notifications": {"bell": False},
            "sendShortcut": "ctrl-enter-multiline",
        },
        args,
        evidence,
    )
    session.start()
    try:
        record(
            checks,
            missing,
            "multiline ready",
            session.wait_for("Ask anything"),
            "the TUI did not show the composer",
        )
        session.poll(0.5)
        session.write(b"one")
        session.poll(0.2)
        session.write(b"\r")
        record(
            checks,
            missing,
            "multiline one-line enter sends",
            session.wait_turns(1),
            "plain Enter did not send a one-line prompt under ctrl-enter-multiline",
        )
        turns = session.turns()
        record(
            checks,
            missing,
            "multiline one-line text",
            bool(turns) and turns[0].get("text") == "one",
            f"turn one text was {turns[0].get('text') if turns else None!r}",
        )
        record(
            checks,
            missing,
            "multiline first turn completed",
            session.wait_idle_after("ACK:1"),
            "the one-line turn did not complete",
        )

        session.write(b"two")
        session.poll(0.2)
        session.write(SHIFT_ENTER)
        session.poll(0.2)
        session.write(b"three")
        session.poll(0.2)
        session.write(b"\r")
        session.poll(0.4)
        draft_screen = session.screen()
        session.snapshot("multiline-draft")
        record(
            checks,
            missing,
            "multiline plain enter adds a line after a break",
            "three" in draft_screen
            and "\u203a two" not in draft_screen
            and len(session.turns()) == 1,
            "plain Enter sent a prompt that already contains a line break",
        )
        session.write(CTRL_ENTER)
        record(
            checks,
            missing,
            "multiline chord sends after a break",
            session.wait_turns(2),
            "ctrl+enter did not send the multiline draft",
        )
        turns = session.turns()
        record(
            checks,
            missing,
            "multiline draft text kept the break",
            len(turns) >= 2 and turns[1].get("text") == "two\nthree",
            f"turn two text was {turns[1].get('text') if len(turns) >= 2 else None!r}",
        )
        session.snapshot("multiline-sent")
    finally:
        session.close()


def scenario_shift_enter(
    binary: Path,
    root: Path,
    args: argparse.Namespace,
    evidence: Path,
    checks: dict[str, bool],
    missing: list[str],
) -> None:
    session = TuiSession(
        binary,
        root,
        "shift-enter",
        {
            "defaultProvider": "codex",
            "defaultMode": "single",
            "notifications": {"bell": False},
            "sendShortcut": "shift-enter",
        },
        args,
        evidence,
    )
    session.start()
    try:
        record(
            checks,
            missing,
            "shift-enter ready",
            session.wait_for("Ask anything"),
            "the TUI did not show the composer",
        )
        session.poll(0.5)
        session.write(b"gem")
        session.poll(0.2)
        session.write(b"\r")
        session.poll(0.4)
        draft_screen = session.screen()
        session.snapshot("shift-enter-newline")
        record(
            checks,
            missing,
            "shift-enter plain enter adds a newline",
            "gem" in draft_screen
            and "\u203a gem" not in draft_screen
            and session.turns() == [],
            "plain Enter submitted the draft under shift-enter",
        )
        session.write(b"ini")
        session.poll(0.2)
        session.write(SHIFT_ENTER)
        record(
            checks,
            missing,
            "shift-enter chord sends",
            session.wait_turns(1),
            "Shift+Enter did not send the draft under shift-enter",
        )
        turns = session.turns()
        record(
            checks,
            missing,
            "shift-enter draft text kept the break",
            bool(turns) and turns[0].get("text") == "gem\nini",
            f"turn one text was {turns[0].get('text') if turns else None!r}",
        )
        record(
            checks,
            missing,
            "shift-enter running hint names the chord",
            session.wait_for("shift+enter steers the live turn")
            and session.wait_for("enter adds a newline"),
            "the running hint did not name shift+enter or enter",
        )
        session.snapshot("shift-enter-running")
    finally:
        session.close()


def scenario_default_enter(
    binary: Path,
    root: Path,
    args: argparse.Namespace,
    evidence: Path,
    checks: dict[str, bool],
    missing: list[str],
) -> None:
    session = TuiSession(
        binary,
        root,
        "default-enter",
        {
            "defaultProvider": "codex",
            "defaultMode": "single",
            "notifications": {"bell": False},
        },
        args,
        evidence,
    )
    session.start()
    try:
        record(
            checks,
            missing,
            "default ready",
            session.wait_for("Ask anything"),
            "the TUI did not show the composer",
        )
        session.poll(0.5)
        session.write(b"quick")
        session.poll(0.2)
        session.write(b"\r")
        record(
            checks,
            missing,
            "default plain enter sends",
            session.wait_turns(1),
            "plain Enter did not send under the default shortcut",
        )
        turns = session.turns()
        record(
            checks,
            missing,
            "default turn text",
            bool(turns) and turns[0].get("text") == "quick",
            f"turn one text was {turns[0].get('text') if turns else None!r}",
        )
        record(
            checks,
            missing,
            "default running hint names the chord",
            session.wait_for("enter steers the live turn")
            and session.wait_for("shift+enter adds a newline"),
            "the default running hint did not name enter or shift+enter",
        )
        session.snapshot("default-running")
    finally:
        session.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--delay", type=float, default=1.5)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-send-shortcut-"))
    evidence = Path(args.evidence_dir) / f"send-shortcut-{unique_suffix()}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        work = root / "work"
        work.mkdir(parents=True, exist_ok=True)
        bin_dir = root / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        agent = bin_dir / "fake_codex.py"
        agent.write_text(FAKE_CODEX, encoding="utf-8")
        agent.chmod(0o755)
        codex = bin_dir / "codex"
        codex.write_text(
            "#!/bin/sh\nexec "
            + repr(sys.executable)
            + " "
            + repr(str(agent))
            + ' "$@"\n',
            encoding="utf-8",
        )
        codex.chmod(0o755)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=work, check=True)
        subprocess.run(
            ["git", "config", "user.email", "probe@example.com"], cwd=work, check=True
        )
        subprocess.run(["git", "config", "user.name", "probe"], cwd=work, check=True)
        (work / "README.md").write_text("send shortcut probe\n", encoding="utf-8")
        subprocess.run(["git", "add", "README.md"], cwd=work, check=True)
        subprocess.run(["git", "commit", "-qm", "init"], cwd=work, check=True)

        checks: dict[str, bool] = {}
        missing: list[str] = []
        errors: list[str] = []
        for scenario in (
            scenario_settings_switches_to_ctrl_enter,
            scenario_ctrl_enter_multiline,
            scenario_shift_enter,
            scenario_default_enter,
        ):
            try:
                scenario(binary, root, args, evidence, checks, missing)
            except Exception as caught:  # noqa: BLE001
                errors.append(f"{scenario.__name__}: {caught}")

        summary = {
            "passed": all(checks.values()) and not missing and not errors,
            "checks": checks,
            "missing": missing,
            "errors": errors,
            "binary": binary_identity(binary),
            "evidence": str(evidence),
        }
        (evidence / "summary.json").write_text(
            json.dumps(summary, indent=2) + "\n", encoding="utf-8"
        )
        print(json.dumps(summary, indent=2))
        return 0 if summary["passed"] else 1
    finally:
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
