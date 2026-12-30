#!/usr/bin/env python3
"""Prove Codex thread/sample and ACP prompt_suggestions_update reach the composer.

Zero-cost: a fake `codex app-server` answers thread/sample, and a fake
configured ACP agent sends prompt_suggestions_update. The real TUI runs in a
PTY. Leg 1 drives Codex with promptSuggestions on, then off. Leg 2 drives the
ACP agent with the capability advertised, then off.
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
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

PROMPT_SUGGESTION_INSTRUCTION = (
    "Predict the human user's next message in their own words, under 20 words. "
    "Never mimic automatic notifications. If there's no clear follow-up, reply "
    "with nothing. Output only the message. Do not use tools."
)

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

log = Path(os.environ["BATON_SUGGEST_LOG"])
LOCAL_INSTRUCTION = os.environ.get("BATON_SUGGEST_INSTRUCTION", "")


def send(value):
    print(json.dumps(value), flush=True)


def record(entry):
    with log.open("a") as handle:
        handle.write(json.dumps(entry) + "\n")


turn = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    params = frame.get("params") or {}
    if method:
        record({"method": method, "params": params})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "suggest-codex", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        turn += 1
        turn_id = f"turn-{turn}"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn_id, "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "suggest-codex", "turnId": turn_id, "itemId": "m", "delta": "CODEX_DONE"}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "suggest-codex", "turn": {"id": turn_id, "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": "CODEX_DONE"}]}}})
    elif method == "thread/sample":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sourceTurnId": params.get("expectedTurnId"), "responseId": "sample", "text": "add tests for subtract", "inputTokens": 1, "cachedInputTokens": 0, "outputTokens": 1}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''

FAKE_ACP = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

log = Path(os.environ["BATON_SUGGEST_LOG"])


def send(value):
    print(json.dumps(value), flush=True)


def record(entry):
    with log.open("a") as handle:
        handle.write(json.dumps(entry) + "\n")


def update(value):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": "suggest-acp", "update": value},
    })


turn = 0
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        record({"method": "initialize", "params": frame.get("params") or {}})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"protocolVersion": 2, "authMethods": []}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"sessionId": "suggest-acp"}})
    elif method in {
        "session/resume",
        "session/load",
        "session/set_model",
        "session/set_mode",
        "session/set_config_option",
    }:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "session/prompt":
        turn += 1
        if turn == 1:
            update({
                "sessionUpdate": "prompt_suggestions_update",
                "suggestions": [
                    {"prompt": [{"type": "resource_link", "uri": "file:///tmp/a.rs", "name": "a.rs"}]},
                    {"prompt": [{"type": "text", "text": "add tests for subtract"}]},
                ],
            })
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "ACP_DONE"},
            })
        else:
            update({
                "sessionUpdate": "prompt_suggestions_update",
                "suggestions": [{"prompt": [{"type": "text", "text": "hello"}]}],
            })
            update({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "ACP_WITHDRAWN"},
            })
        update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
        send({"jsonrpc": "2.0", "id": request_id, "result": {"stopReason": "end_turn"}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def wait_for_screen_gone(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle not in screen_text(transcript, width, height):
            return True
    return False


def record_entries(log_path: Path) -> list[dict]:
    if not log_path.exists():
        return []
    entries = []
    for line in log_path.read_text().splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entries.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return entries


def start_tui(binary, env, project, width, height, extra_args):
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(str(binary), [str(binary), *extra_args], env)
    set_size(master, width, height)
    return pid, master


def stop_tui(pid, master, transcript):
    try:
        os.write(master, b"\x03")
        pump(master, 0.3, transcript)
        os.write(master, b"\x03")
    except OSError:
        pass
    reap(pid, 5)


def run_codex_leg(root: Path, binary: Path, width: int, height: int, enabled: bool):
    name = "codex-on" if enabled else "codex-off"
    home = root / f"home-{name}"
    project = root / f"project-{name}"
    bin_dir = root / f"bin-{name}"
    for path in (home, project, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    codex = bin_dir / "codex"
    codex.write_text(FAKE_CODEX)
    codex.chmod(0o755)
    log_path = root / f"{name}.jsonl"
    config = {"defaultProvider": "codex"}
    if enabled:
        config["promptSuggestions"] = True
    (home / "config.json").write_text(json.dumps(config) + "\n")
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        PATH=f"{bin_dir}:{env.get('PATH', '')}",
        TERM="xterm-256color",
        NO_COLOR="1",
        BATON_SUGGEST_LOG=str(log_path),
        BATON_SUGGEST_INSTRUCTION=PROMPT_SUGGESTION_INSTRUCTION,
    )
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    pid, master = start_tui(binary, env, project, width, height, ["--mode", "single"])
    try:
        checks.append(
            (
                f"{name}: composer",
                wait_for_screen(master, "Ask anything", 20, transcript, width, height),
            )
        )
        os.write(master, b"add subtract()\r")
        checks.append(
            (
                f"{name}: reply arrives",
                wait_for_screen(master, "CODEX_DONE", 20, transcript, width, height),
            )
        )
        samples = [
            entry
            for entry in record_entries(log_path)
            if entry.get("method") == "thread/sample"
        ]
        if enabled:
            checks.append(
                (
                    f"{name}: suggestion shows in the empty composer",
                    wait_for_screen(
                        master, "add tests for subtract", 20, transcript, width, height
                    ),
                )
            )
            compact = "".join(screen_text(transcript, width, height).split())
            checks.append(
                (
                    f"{name}: hint names tab and esc",
                    "tabacceptsthesuggestedprompt" in compact
                    and "escdismissesit" in compact,
                )
            )
            checks.append((f"{name}: one sample request", len(samples) == 1))
            if samples:
                params = samples[0].get("params") or {}
                checks.append(
                    (
                        f"{name}: sample names the native thread and turn",
                        params.get("threadId") == "suggest-codex"
                        and params.get("expectedTurnId") == "turn-1",
                    )
                )
                checks.append(
                    (
                        f"{name}: sample is an automation low-effort request",
                        params.get("turnTrigger") == "automation"
                        and params.get("effort") == "low"
                        and params.get("stream") is None,
                    )
                )
                checks.append(
                    (
                        f"{name}: sample sends the T3 instruction",
                        params.get("prompt") == PROMPT_SUGGESTION_INSTRUCTION,
                    )
                )
            os.write(master, b"\t")
            checks.append(
                (
                    f"{name}: tab accepts into the draft",
                    wait_for_screen_gone(
                        master,
                        "tab accepts the suggested prompt",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            checks.append(
                (
                    f"{name}: accepted text stays in the composer",
                    "addtestsforsubtract"
                    in "".join(screen_text(transcript, width, height).split()),
                )
            )
            os.write(master, b"\x1b")
            checks.append(
                (
                    f"{name}: escape clears the draft and offers again",
                    wait_for_screen(
                        master,
                        "tab accepts the suggested prompt",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            os.write(master, b"\x1b")
            checks.append(
                (
                    f"{name}: escape dismisses the suggestion",
                    wait_for_screen_gone(
                        master,
                        "tab accepts the suggested prompt",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            # A second turn: a fresh sample (turn-2) offers again.
            os.write(master, b"add subtract()\r")
            checks.append(
                (
                    f"{name}: second suggestion shows",
                    wait_for_screen(
                        master, "add tests for subtract", 20, transcript, width, height
                    ),
                )
            )
            samples2 = [
                entry
                for entry in record_entries(log_path)
                if entry.get("method") == "thread/sample"
            ]
            checks.append(
                (
                    f"{name}: the second sample names turn-2",
                    len(samples2) == 2
                    and (samples2[-1].get("params") or {}).get("expectedTurnId")
                    == "turn-2",
                )
            )
        else:
            time.sleep(0.6)
            pump(master, 0.2, transcript)
            screen = screen_text(transcript, width, height)
            checks.append(
                (
                    f"{name}: no sample request without the setting",
                    len(samples) == 0,
                )
            )
            checks.append(
                (
                    f"{name}: no suggestion without the setting",
                    "add tests for subtract" not in screen and "Ask anything" in screen,
                )
            )
        (root / f"screen-{name}.txt").write_text(
            screen_text(transcript, width, height) + "\n"
        )
    finally:
        stop_tui(pid, master, transcript)
    return checks


def run_acp_leg(root: Path, binary: Path, width: int, height: int, enabled: bool):
    name = "acp-on" if enabled else "acp-off"
    home = root / f"home-{name}"
    project = root / f"project-{name}"
    for path in (home, project):
        path.mkdir(parents=True, exist_ok=True)
    agent = home / "fake_acp_agent.py"
    agent.write_text(FAKE_ACP)
    agent.chmod(0o755)
    log_path = root / f"{name}.jsonl"
    config = {
        "agents": {
            "suggest": {
                "command": sys.executable,
                "args": [str(agent)],
                "env": {"BATON_SUGGEST_LOG": str(log_path)},
                "model": "fake-model",
            }
        }
    }
    if enabled:
        config["promptSuggestions"] = True
    (home / "config.json").write_text(json.dumps(config) + "\n")
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        TERM="xterm-256color",
        NO_COLOR="1",
    )
    transcript = bytearray()
    checks: list[tuple[str, bool]] = []
    pid, master = start_tui(
        binary, env, project, width, height, ["--yolo", "--mode", "single", "-p", "suggest"]
    )
    try:
        checks.append(
            (
                f"{name}: composer",
                wait_for_screen(master, "Ask anything", 20, transcript, width, height),
            )
        )
        os.write(master, b"hello\r")
        checks.append(
            (
                f"{name}: reply arrives",
                wait_for_screen(master, "ACP_DONE", 20, transcript, width, height),
            )
        )
        initializes = [
            entry
            for entry in record_entries(log_path)
            if entry.get("method") == "initialize"
        ]
        capabilities = (
            (initializes[0].get("params") or {}).get("clientCapabilities")
            if initializes
            else None
        ) or {}
        if enabled:
            checks.append(
                (
                    f"{name}: initialize advertises session.promptSuggestions",
                    capabilities.get("session", {}).get("promptSuggestions") == {},
                )
            )
            checks.append(
                (
                    f"{name}: suggestion shows after the turn",
                    wait_for_screen(
                        master, "add tests for subtract", 20, transcript, width, height
                    ),
                )
            )
            compact = "".join(screen_text(transcript, width, height).split())
            checks.append(
                (
                    f"{name}: hint names tab and esc",
                    "tabacceptsthesuggestedprompt" in compact
                    and "escdismissesit" in compact,
                )
            )
            os.write(master, b"\t")
            checks.append(
                (
                    f"{name}: tab accepts into the draft",
                    wait_for_screen_gone(
                        master,
                        "tab accepts the suggested prompt",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            os.write(master, b"\x1b")
            checks.append(
                (
                    f"{name}: escape clears the draft and offers again",
                    wait_for_screen(
                        master,
                        "tab accepts the suggested prompt",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            # Turn two: the agent's update echoes the prompt, so it is not
            # offerable and withdraws the stored suggestion.
            os.write(master, b"hello\r")
            checks.append(
                (
                    f"{name}: second reply arrives",
                    wait_for_screen(master, "ACP_WITHDRAWN", 20, transcript, width, height),
                )
            )
            checks.append(
                (
                    f"{name}: the withdrawn suggestion leaves the composer empty",
                    wait_for_screen_gone(
                        master,
                        "add tests for subtract",
                        10,
                        transcript,
                        width,
                        height,
                    ),
                )
            )
            screen = screen_text(transcript, width, height)
            checks.append(
                (
                    f"{name}: the composer shows the plain placeholder",
                    "Ask anything" in screen
                    and "tab accepts the suggested prompt" not in screen,
                )
            )
        else:
            time.sleep(0.6)
            pump(master, 0.2, transcript)
            screen = screen_text(transcript, width, height)
            checks.append(
                (
                    f"{name}: initialize does not advertise prompt suggestions",
                    "session" not in capabilities
                    or "promptSuggestions" not in (capabilities.get("session") or {}),
                )
            )
            checks.append(
                (
                    f"{name}: no suggestion without the setting",
                    "add tests for subtract" not in screen and "Ask anything" in screen,
                )
            )
        (root / f"screen-{name}.txt").write_text(
            screen_text(transcript, width, height) + "\n"
        )
    finally:
        stop_tui(pid, master, transcript)
    return checks


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-prompt-suggestion-providers-"))
    evidence = (
        Path(args.evidence_dir)
        / f"prompt-suggestion-providers-{int(time.time())}-{os.getpid()}"
    )
    evidence.mkdir(parents=True, exist_ok=True)
    checks: list[tuple[str, bool]] = []
    checks.extend(run_codex_leg(root, binary, args.width, args.height, True))
    checks.extend(run_codex_leg(root, binary, args.width, args.height, False))
    checks.extend(run_acp_leg(root, binary, args.width, args.height, True))
    checks.extend(run_acp_leg(root, binary, args.width, args.height, False))
    for path in root.glob("screen-*.txt"):
        (evidence / path.name).write_text(path.read_text())
    result = {
        "passed": all(ok for _, ok in checks),
        "binary": binary_identity(binary),
        "checks": [{"name": name, "passed": ok} for name, ok in checks],
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    for name, ok in checks:
        print(("PASS" if ok else "FAIL"), name)
    print("evidence:", evidence)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
