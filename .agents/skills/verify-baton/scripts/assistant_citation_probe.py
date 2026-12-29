#!/usr/bin/env python3
"""Prove assistant quotes: selection, provider expansion, dispatch safety, raw storage."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, binary_identity, pump, reap, set_size  # noqa: E402

QUOTE_FIRST = "First line has $demo and <tag> & more"

FAKE_CLAUDE = r'''#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def record(value):
    log = os.environ.get("BATON_PROBE_LOG")
    if not log:
        return
    with open(log, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(value) + "\n")
        handle.flush()


reply_index = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        value = json.loads(line)
    except json.JSONDecodeError:
        continue
    record(value)
    if value.get("type") != "user":
        continue
    text = ""
    for block in value.get("message", {}).get("content", []):
        if block.get("type") == "text":
            text = block.get("text", "")
            break
    reply_index += 1
    reply = f"First line has $demo and <tag> & more\n\nReply {reply_index} stays inside the quote"
    send({
        "type": "stream_event",
        "session_id": "assistant-citation-probe",
        "event": {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": reply},
        },
    })
    send({
        "type": "result",
        "subtype": "success",
        "result": reply,
        "session_id": "assistant-citation-probe",
        "usage": {"input_tokens": 1, "output_tokens": 3},
    })
'''

FAKE_ACP_AGENT = r'''#!/usr/bin/env python3
import json
import os
import sys
import time

LOG = os.environ.get("FAKE_ACP_LOG", "")


def log(frame):
    if not LOG:
        return
    with open(LOG, "a", encoding="utf-8") as handle:
        handle.write(json.dumps(frame) + "\n")
        handle.flush()


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


session_id = "assistant-citation-nosteer"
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
    elif method in ("session/new", "session/resume", "session/load"):
        send({"jsonrpc": "2.0", "id": message_id, "result": {
            "sessionId": session_id,
            "configOptions": [{
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": "fake-model",
                "options": [{"value": "fake-model", "name": "Fake"}],
            }],
        }})
    elif method == "session/prompt":
        text = ""
        for block in (frame.get("params") or {}).get("prompt") or []:
            if block.get("type") == "text":
                text = block.get("text", "")
                break
        if "hold the turn" in text:
            time.sleep(4.0)
            reply = "HOLD_DONE"
        elif "queued steer" in text:
            reply = "QUEUED_DONE"
        else:
            reply = "First line has $demo and <tag> & more\n\nNOSTEER_REPLY_1"
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": reply}},
        }})
        send({"jsonrpc": "2.0", "id": message_id, "result": {"stopReason": "end_turn"}})
    elif message_id is not None:
        send({"jsonrpc": "2.0", "id": message_id, "result": {}})
'''


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_screen(master, needle, timeout, transcript, width, height):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def logged_prompts(log: Path) -> list[str]:
    if not log.is_file():
        return []
    prompts: list[str] = []
    for line in log.read_text().splitlines():
        try:
            value = json.loads(line)
        except json.JSONDecodeError:
            continue
        if value.get("type") != "user":
            continue
        for block in value.get("message", {}).get("content", []):
            if block.get("type") == "text":
                prompts.append(block.get("text", ""))
                break
    return prompts


def thread_for_prompt(home: Path, prompt: str) -> str | None:
    database = sqlite3.connect(home / "baton.sqlite")
    try:
        row = database.execute(
            "SELECT thread_id FROM messages WHERE role = 'user' AND text = ? ORDER BY id LIMIT 1",
            (prompt,),
        ).fetchone()
        return row[0] if row else None
    finally:
        database.close()


def thread_user_messages(home: Path, thread_id: str) -> list[str]:
    database = sqlite3.connect(home / "baton.sqlite")
    try:
        return [
            row[0]
            for row in database.execute(
                "SELECT text FROM messages WHERE thread_id = ? AND role = 'user' ORDER BY id",
                (thread_id,),
            ).fetchall()
        ]
    finally:
        database.close()


def thread_assistant_count(home: Path, thread_id: str) -> int:
    database = sqlite3.connect(home / "baton.sqlite")
    try:
        row = database.execute(
            "SELECT count(*) FROM messages WHERE thread_id = ? AND role = 'assistant'",
            (thread_id,),
        ).fetchone()
        return int(row[0] or 0)
    finally:
        database.close()


def wait_assistant_count(master, transcript, home, expected, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        try:
            thread_id = thread_for_prompt(home, "seed the quoted reply")
            if thread_id and thread_assistant_count(home, thread_id) >= expected:
                return True
        except sqlite3.Error:
            pass
    return False


def provider_context(prompt: str) -> dict | None:
    header = "\n\n<assistant_citations>\n"
    start = prompt.find(header)
    if start < 0:
        return None
    body_start = start + len(header)
    description_end = prompt.find("\n", body_start)
    if description_end < 0:
        return None
    json_start = description_end + 1
    close = prompt.find("\n</assistant_citations>", json_start)
    if close < 0:
        return None
    if prompt.count("<assistant_citations>") != 1:
        return None
    if prompt.count("</assistant_citations>") != 1:
        return None
    try:
        entries = json.loads(prompt[json_start:close])
    except json.JSONDecodeError:
        return None
    return {"entries": entries, "start": start, "json": prompt[json_start:close]}


def quote_latest(master, transcript, width, height):
    os.write(master, b"\x1b[18~")
    if not wait_screen(master, "transcript select", 5, transcript, width, height):
        return False
    pump(master, 0.2, transcript)
    os.write(master, b"v")
    pump(master, 0.15, transcript)
    for _ in range(3):
        os.write(master, b"\x1b[A")
        pump(master, 0.15, transcript)
    os.write(master, b"q")
    return wait_screen(master, "quote assistant reply", 5, transcript, width, height)


def acp_prompts(log: Path) -> list[str]:
    if not log.is_file():
        return []
    prompts: list[str] = []
    for line in log.read_text().splitlines():
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        if frame.get("method") != "session/prompt":
            continue
        for block in (frame.get("params") or {}).get("prompt") or []:
            if block.get("type") == "text":
                prompts.append(block.get("text", ""))
                break
    return prompts


def raw_citation_marker(prompt: str) -> str:
    needle = "[Assistant quote](t3-citation://"
    start = prompt.find(needle)
    if start < 0:
        return ""
    close = prompt.find(")", start)
    if close < 0:
        return ""
    return prompt[start : close + 1]


def run_acp_steer_scenario(binary, root, project, timeout, width, height, evidence):
    home = root / "nosteer-home"
    agent_dir = root / "nosteer-agent"
    home.mkdir(parents=True, exist_ok=True)
    agent_dir.mkdir(parents=True, exist_ok=True)
    script = agent_dir / "fake_agent.py"
    script.write_text(FAKE_ACP_AGENT)
    script.chmod(0o755)
    (home / "config.json").write_text(json.dumps({
        "agents": {
            "nosteer": {
                "command": sys.executable,
                "args": [str(script)],
                "model": "fake-model",
            }
        }
    }))
    log = root / "acp-input.log"
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        TERM="xterm-256color",
        NO_COLOR="1",
        FAKE_ACP_LOG=str(log),
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "nosteer"],
            env,
        )
    set_size(master, width, height)
    transcript = bytearray()
    checks: dict[str, bool] = {}
    missing: list[str] = []
    error = None
    try:
        if not wait_screen(master, "Ask anything", timeout, transcript, width, height):
            raise RuntimeError("the ACP TUI did not show the composer")
        pump(master, 0.6, transcript)
        os.write(master, b"seed the quoted reply\r")
        if not wait_screen(master, "NOSTEER_REPLY_1", timeout, transcript, width, height):
            raise RuntimeError("the ACP seeded reply did not render")
        pump(master, 0.4, transcript)

        if not quote_latest(master, transcript, width, height):
            raise RuntimeError("the ACP quote overlay did not open")
        os.write(master, b"\r")
        if not wait_screen(master, "quote inserted without a comment", 5, transcript, width, height):
            raise RuntimeError("Enter did not keep the ACP plain quote")
        os.write(master, b"hold the turn\r")
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(master, 0.1, transcript)
            if any("hold the turn" in prompt for prompt in acp_prompts(log)):
                break
        else:
            raise RuntimeError("the holding ACP prompt never arrived")

        thread_id = thread_for_prompt(home, "seed the quoted reply")
        stored = thread_user_messages(home, thread_id) if thread_id else []
        raw_prompt = next((message for message in stored if "hold the turn" in message), "")
        marker = raw_citation_marker(raw_prompt)
        if not marker:
            missing.append(f"the stored hold prompt has no raw link: {raw_prompt[:120]!r}")
            raise RuntimeError("the stored hold prompt has no raw citation link")

        os.write(master, b"\x1b[200~" + marker.encode() + b"\x1b[201~")
        pump(master, 0.2, transcript)
        os.write(master, b" queued steer\r")
        queued_notice = wait_screen(
            master,
            "queued for after this turn",
            6,
            transcript,
            width,
            height,
        )
        checks["rejected steer is queued"] = queued_notice and (
            "steer not delivered" in screen_text(transcript, width, height)
        )
        if not checks["rejected steer is queued"]:
            missing.append("the rejected steer notice never appeared")
        (evidence / "screen-rejected-steer.txt").write_text(
            screen_text(transcript, width, height) + "\n"
        )

        if not wait_screen(master, "QUEUED_DONE", timeout, transcript, width, height):
            raise RuntimeError("the queued citation turn did not finish")
        pump(master, 0.4, transcript)

        prompts = [prompt for prompt in acp_prompts(log) if prompt]
        queued = prompts[-1] if prompts else ""
        context = provider_context(queued)
        checks["rejected steer re-expands from the raw link"] = (
            "[assistant-quote-1]" in queued and context is not None
        )
        checks["rejected steer prompt drops the raw link"] = "t3-citation://" not in queued
        if not all(
            checks[key]
            for key in (
                "rejected steer re-expands from the raw link",
                "rejected steer prompt drops the raw link",
            )
        ):
            missing.append(f"the queued steer prompt was {queued!r}")

        stored = thread_user_messages(home, thread_id) if thread_id else []
        checks["rejected steer stored message stays raw"] = any(
            "t3-citation://" in message and "queued steer" in message for message in stored
        )
        if not checks["rejected steer stored message stays raw"]:
            missing.append(f"stored ACP messages were {stored!r}")
        (evidence / "screen-queued-steer.txt").write_text(
            screen_text(transcript, width, height) + "\n"
        )
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if not missing else b"\x03\x03")
            pump(master, 0.4, transcript)
        except OSError:
            pass
        reap(pid, 5)
        (evidence / "transcript-acp.raw").write_bytes(bytes(transcript))
        if log.is_file():
            shutil.copyfile(log, evidence / "acp-input.log")
    return checks, missing, error


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    parser.add_argument("--timeout", type=float, default=25.0)
    args = parser.parse_args()

    binary = Path(args.binary).expanduser().resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-assistant-citation-"))
    home = root / "home"
    project = root / "project"
    claude_home = root / "claude"
    bin_dir = root / "bin"
    for path in (home, project, claude_home, bin_dir):
        path.mkdir(parents=True, exist_ok=True)
    skill = project / ".claude" / "skills" / "demo" / "SKILL.md"
    skill.parent.mkdir(parents=True, exist_ok=True)
    skill.write_text("---\nname: demo\n---\nRun the demo skill.\n")
    fake = bin_dir / "claude"
    fake.write_text(FAKE_CLAUDE)
    fake.chmod(0o755)
    log = root / "claude-input.log"

    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude_home),
        BATON_PROBE_LOG=str(log),
        PATH=f"{bin_dir}{os.pathsep}{env.get('PATH', '')}",
        TERM="xterm-256color",
    )

    evidence = Path(args.evidence_dir) / f"assistant-citation-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    missing: list[str] = []
    error = None
    exit_code = None
    passed = False

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(project)
        os.execvpe(
            str(binary),
            [str(binary), "--yolo", "--mode", "single", "-p", "claude", "-m", "claude-test"],
            env,
        )
    set_size(master, args.width, args.height)
    transcript = bytearray()
    try:
        if not wait_screen(master, "Ask anything", args.timeout, transcript, args.width, args.height):
            raise RuntimeError("TUI did not show the composer")
        pump(master, 0.6, transcript)

        # Turn 1: seed a multi-line assistant reply with $demo, <tag>, and &
        os.write(master, b"seed the quoted reply\r")
        if not wait_screen(master, "Reply 1 stays inside the quote", args.timeout, transcript, args.width, args.height):
            raise RuntimeError("the seeded reply did not render")
        pump(master, 0.4, transcript)
        (evidence / "screen-seed.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        # Quote it with Enter and submit the plain quote
        if not quote_latest(master, transcript, args.width, args.height):
            raise RuntimeError("the quote comment overlay did not open")
        os.write(master, b"\r")
        if not wait_screen(master, "quote inserted without a comment", 5, transcript, args.width, args.height):
            raise RuntimeError("Enter did not keep the plain quote")
        os.write(master, b"explain this\r")
        if not wait_assistant_count(master, transcript, home, 2, args.timeout):
            raise RuntimeError("the quote-only turn did not finish")
        pump(master, 0.4, transcript)

        prompts = logged_prompts(log)
        first = prompts[1] if len(prompts) > 1 else ""
        context = provider_context(first)
        checks["quote-only prompt expands the link"] = "[assistant-quote-1]" in first
        checks["quote-only prompt carries the citation block"] = context is not None
        checks["quote-only prompt escapes < > &"] = all(
            marker in first for marker in ("\\u003c", "\\u003e", "\\u0026")
        )
        checks["quote-only prompt drops the raw link"] = "t3-citation://" not in first
        checks["quoted $demo never dispatches"] = not first.lstrip().startswith("/demo")
        if not all(
            checks[key]
            for key in (
                "quote-only prompt expands the link",
                "quote-only prompt carries the citation block",
                "quote-only prompt escapes < > &",
                "quote-only prompt drops the raw link",
                "quoted $demo never dispatches",
            )
        ):
            missing.append(f"quote-only prompt was {first!r}")

        thread_id = thread_for_prompt(home, "seed the quoted reply")
        stored = thread_user_messages(home, thread_id) if thread_id else []
        checks["store keeps the raw citation link"] = any(
            "t3-citation://" in message for message in stored
        )
        if not checks["store keeps the raw citation link"]:
            missing.append(f"stored user messages were {stored!r}")
        rendered = screen_text(transcript, args.width, args.height)
        checks["transcript renders a readable quote"] = ("Assistant quote" in rendered) and (
            "t3-citation://" not in rendered
        )
        if not checks["transcript renders a readable quote"]:
            missing.append("the transcript did not render the readable quote")
        (evidence / "screen-quote-only.txt").write_text(rendered + "\n")

        # Quote again with a comment mention; the comment must dispatch and keep the block
        if not quote_latest(master, transcript, args.width, args.height):
            raise RuntimeError("the second quote overlay did not open")
        comment = "$demo please check the quote"
        os.write(master, comment.encode() + b"\r")
        if not wait_screen(master, "quote and comment inserted into the composer", 5, transcript, args.width, args.height):
            raise RuntimeError("Enter did not save the comment")
        os.write(master, b"and share it\r")
        if not wait_assistant_count(master, transcript, home, 3, args.timeout):
            raise RuntimeError("the comment turn did not finish")
        pump(master, 0.4, transcript)

        prompts = logged_prompts(log)
        second = prompts[2] if len(prompts) > 2 else ""
        context = provider_context(second)
        checks["comment mention dispatches"] = second.startswith("/demo ")
        checks["comment stays in the citation block"] = (
            context is not None
            and len(context["entries"]) == 1
            and context["entries"][0]["citation"].get("comment") == comment
        )
        checks["comment prompt drops the raw link"] = "t3-citation://" not in second
        if not all(
            checks[key]
            for key in (
                "comment mention dispatches",
                "comment stays in the citation block",
                "comment prompt drops the raw link",
            )
        ):
            missing.append(f"comment prompt was {second!r}")
        (evidence / "screen-comment.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        # Quote again with prose mention; prose dispatches and keeps the block
        if not quote_latest(master, transcript, args.width, args.height):
            raise RuntimeError("the third quote overlay did not open")
        os.write(master, b"\r")
        if not wait_screen(master, "quote inserted without a comment", 5, transcript, args.width, args.height):
            raise RuntimeError("Enter did not keep the plain quote for the prose turn")
        os.write(master, b"prose mention $demo here\r")
        if not wait_assistant_count(master, transcript, home, 4, args.timeout):
            raise RuntimeError("the prose turn did not finish")
        pump(master, 0.4, transcript)

        prompts = logged_prompts(log)
        third = prompts[3] if len(prompts) > 3 else ""
        context = provider_context(third)
        checks["prose mention dispatches next to a citation"] = third.startswith("/demo ")
        checks["prose prompt keeps the citation block"] = context is not None and len(context["entries"]) == 1
        checks["prose prompt drops the raw link"] = "t3-citation://" not in third
        if not all(
            checks[key]
            for key in (
                "prose mention dispatches next to a citation",
                "prose prompt keeps the citation block",
                "prose prompt drops the raw link",
            )
        ):
            missing.append(f"prose prompt was {third!r}")
        (evidence / "screen-prose.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        passed = not missing
        if missing:
            error = f"missing checks: {missing}"
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
    finally:
        try:
            os.write(master, b"/quit\r" if passed else b"\x03\x03")
            pump(master, 0.4, transcript)
        except OSError:
            pass
        exit_code = reap(pid, 5)
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        if log.is_file():
            shutil.copyfile(log, evidence / "claude-input.log")

    if error is None:
        acp_checks, acp_missing, acp_error = run_acp_steer_scenario(
            binary, root, project, args.timeout, args.width, args.height, evidence
        )
        checks.update(acp_checks)
        missing.extend(acp_missing)
        if acp_error is not None:
            error = acp_error

    passed = not missing and error is None
    if missing and error is None:
        error = f"missing checks: {missing}"
    summary = {
        "passed": passed and exit_code == 0 and error is None,
        "binary": binary_identity(binary),
        "checks": checks,
        "missing": missing,
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    (Path(args.evidence_dir) / "assistant-citation-latest.path").write_text(str(evidence))
    print(json.dumps(summary, indent=2))
    shutil.rmtree(root, ignore_errors=True)
    return 0 if passed and exit_code == 0 and error is None else 1


if __name__ == "__main__":
    raise SystemExit(main())
