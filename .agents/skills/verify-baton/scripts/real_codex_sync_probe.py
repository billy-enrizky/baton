#!/usr/bin/env python3
"""Measure a real Codex app-server event to TUI screen latency."""

from __future__ import annotations

import argparse
import codecs
import json
import os
import pty
import shutil
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, read_available, reap, set_size  # noqa: E402

PROMPT = (
    "Run a command that prints the result of nineteen plus twenty-three. "
    "After the command finishes, reply with only the color of a ripe banana."
)
TOOL_NEEDLE = "shell"
REPLY_NEEDLE = "yellow"

WRAPPER = r'''#!{python}
import json
import os
import subprocess
import sys
import threading
import time

real = os.environ["BATON_REAL_CODEX"]
trace_path = os.environ.get("BATON_CODEX_TRACE")
trace = open(trace_path, "a", buffering=1) if trace_path else None
child = subprocess.Popen(
    [real, *sys.argv[1:]],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=None,
    bufsize=0,
)


def forward_input():
    try:
        while True:
            chunk = os.read(sys.stdin.fileno(), 65536)
            if not chunk:
                break
            child.stdin.write(chunk)
            child.stdin.flush()
    except (BrokenPipeError, OSError):
        pass
    finally:
        try:
            child.stdin.close()
        except OSError:
            pass


threading.Thread(target=forward_input, daemon=True).start()
while True:
    line = child.stdout.readline()
    if not line:
        break
    if trace:
        trace.write(
            json.dumps(
                {{"ns": time.time_ns(), "line": line.decode("utf-8", "replace")}}
            )
            + "\n"
        )
    try:
        sys.stdout.buffer.write(line)
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        break
code = child.wait()
if trace:
    trace.close()
raise SystemExit(code)
'''


def redact(text: str, secret: str | None) -> str:
    if secret:
        return text.replace(secret, "[redacted]")
    return text


def read_trace(path: Path) -> list[dict]:
    events = []
    if not path.exists():
        return events
    for raw in path.read_text(errors="replace").splitlines():
        try:
            frame = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if not isinstance(frame, dict):
            continue
        line = frame.get("line")
        if not isinstance(line, str):
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(message, dict):
            continue
        events.append({"ns": frame.get("ns"), "message": message})
    return events


def first_tool_ns(events: list[dict]) -> int | None:
    for event in events:
        message = event["message"]
        if message.get("method") != "item/started":
            continue
        item = message.get("params", {}).get("item", {})
        if item.get("type") == "commandExecution":
            value = event.get("ns")
            if isinstance(value, int):
                return value
    return None


def first_reply_ns(
    events: list[dict], after_ns: int | None, needle: str
) -> int | None:
    accumulated = ""
    target = needle.lower()
    for event in events:
        value = event.get("ns")
        if not isinstance(value, int):
            continue
        if after_ns is not None and value < after_ns:
            continue
        message = event["message"]
        params = message.get("params", {})
        if message.get("method") == "item/agentMessage/delta":
            delta = params.get("delta")
            if isinstance(delta, str):
                accumulated += delta
        elif message.get("method") == "item/completed":
            item = params.get("item", {})
            if item.get("type") == "agentMessage":
                text = item.get("text")
                if isinstance(text, str):
                    accumulated += text
        elif message.get("method") == "turn/completed":
            # Some model turns send the only agent message in the final turn
            # payload instead of a delta or item/completed frame.
            for item in params.get("turn", {}).get("items", []):
                if item.get("type") == "agentMessage":
                    text = item.get("text")
                    if isinstance(text, str):
                        accumulated += text
        else:
            continue
        if target in accumulated.lower():
            return value
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--real-codex", default=None)
    parser.add_argument(
        "--model", default="rits/deepseek-ai/DeepSeek-V4.1-Flash-1017"
    )
    parser.add_argument("--key-env", default="CODEX_ICA_API_KEY")
    parser.add_argument("--base-url", default="https://api.servicesessentials.ibm.com")
    parser.add_argument("--prompt", default=PROMPT)
    parser.add_argument("--expect-tool", default=TOOL_NEEDLE)
    parser.add_argument("--expect-reply", default=REPLY_NEEDLE)
    parser.add_argument("--max-sync-ms", type=int, default=1000)
    parser.add_argument("--max-spinner-ms", type=int, default=500)
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(json.dumps({"passed": False, "error": f"missing binary: {binary}"}))
        return 2
    secret = os.environ.get(args.key_env)
    if not secret:
        print(json.dumps({"passed": False, "error": f"{args.key_env} is not set"}))
        return 2
    prompt_lower = args.prompt.lower()
    if args.expect_tool.lower() in prompt_lower:
        print(json.dumps({"passed": False, "error": "tool marker appears in the prompt"}))
        return 2
    if args.expect_reply.lower() in prompt_lower:
        print(json.dumps({"passed": False, "error": "reply marker appears in the prompt"}))
        return 2
    real_codex = args.real_codex or shutil.which("codex")
    if not real_codex:
        print(json.dumps({"passed": False, "error": "codex is not on PATH"}))
        return 2
    real_codex = str(Path(real_codex).resolve())

    evidence = (
        Path(args.evidence_dir) / f"real-codex-sync-{int(time.time())}"
    )
    evidence.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(
        ignore_cleanup_errors=True, prefix="baton-real-codex-sync-"
    ) as root:
        root_path = Path(root)
        home = root_path / "home"
        cwd = root_path / "cwd"
        codex_home = root_path / "codex-home"
        shim = root_path / "bin"
        trace_path = root_path / "codex-trace.jsonl"
        for path in (home, cwd, codex_home, shim):
            path.mkdir(parents=True)
        (codex_home / "config.toml").write_text(
            "\n".join(
                [
                    f'model = "{args.model}"',
                    'model_provider = "ica"',
                    'approval_policy = "never"',
                    'sandbox_mode = "workspace-write"',
                    "check_for_update_on_startup = false",
                    "",
                    "[model_providers.ica]",
                    'name = "ICA"',
                    'wire_api = "responses"',
                    f'base_url = "{args.base_url.rstrip("/")}/v1"',
                    'query_params = { api-version = "2025-03-01-preview" }',
                    f'env_key = "{args.key_env}"',
                    "request_max_retries = 1",
                    "stream_max_retries = 1",
                    "stream_idle_timeout_ms = 300000",
                    "",
                ]
            )
        )
        wrapper = shim / "codex"
        wrapper.write_text(WRAPPER.format(python=sys.executable))
        wrapper.chmod(0o755)

        env = os.environ.copy()
        env.update(
            {
                "BATON_HOME": str(home),
                "CODEX_HOME": str(codex_home),
                "BATON_REAL_CODEX": real_codex,
                "BATON_CODEX_TRACE": str(trace_path),
                "PATH": f"{shim}{os.pathsep}{env.get('PATH', '')}",
                "TERM": "xterm-256color",
                "VISUAL": "/bin/true",
                "EDITOR": "/bin/true",
            }
        )
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(cwd)
            os.execvpe(
                str(binary),
                [
                    str(binary),
                    "--yolo",
                    "--mode",
                    "single",
                    "-p",
                    "codex",
                    "-m",
                    args.model,
                ],
                env,
            )

        set_size(master, args.width, args.height)
        screen = Screen(args.width, args.height)
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        marks: dict[str, float] = {}

        def pump_new() -> None:
            data = read_available(master)
            if not data:
                return
            screen.feed(decoder.decode(data))

        def text() -> str:
            return "\n".join(screen.lines())

        def lower_text() -> str:
            return text().lower()

        def tool_row_visible(current: str, needle: str) -> bool:
            return any(
                needle in line.lower()
                and not line.lower().startswith((">_", "codex |"))
                and "ask anything" not in line.lower()
                for line in current.splitlines()
            )

        def reply_visible(current: str, needle: str) -> bool:
            lines = current.splitlines()
            tool_index = None
            for index, line in enumerate(lines):
                if (
                    tool_needle in line.lower()
                    and not line.lower().startswith((">_", "codex |"))
                    and "ask anything" not in line.lower()
                ):
                    tool_index = index
            if tool_index is None:
                return False
            return any(
                needle in line.lower()
                and not line.lstrip().startswith(("✓", "✗"))
                for line in lines[tool_index + 1 :]
            )

        def wait_for(needle: str, timeout: float, key: str) -> bool:
            deadline = time.time() + timeout
            while time.time() < deadline:
                pump_new()
                if needle.lower() in lower_text():
                    marks.setdefault(key, time.time())
                    return True
                time.sleep(0.02)
            return False

        try:
            if not wait_for("ask anything", 20, "composer"):
                raise RuntimeError("composer missing")
            for char in args.prompt:
                os.write(master, char.encode())
                pump_new()
                time.sleep(0.005)
            sent = time.time()
            os.write(master, b"\r")
            marks["sent"] = sent

            echo_needle = " ".join(args.prompt.split()[:3]).lower()
            tool_needle = args.expect_tool.lower()
            reply_needle = args.expect_reply.lower()
            deadline = sent + args.timeout
            while time.time() < deadline:
                pump_new()
                current = lower_text()
                if "echoed" not in marks and echo_needle in current:
                    marks["echoed"] = time.time()
                if "spinner" not in marks and "thinking" in current:
                    marks["spinner"] = time.time()
                if (
                    "tool" not in marks
                    and "echoed" in marks
                    and tool_row_visible(current, tool_needle)
                ):
                    marks["tool"] = time.time()
                if (
                    "reply" not in marks
                    and "tool" in marks
                    and reply_visible(current, reply_needle)
                ):
                    marks["reply"] = time.time()
                    break
                time.sleep(0.02)
            echoed = "echoed" in marks
            spinner = "spinner" in marks
            tool = "tool" in marks
            reply = "reply" in marks
            if reply:
                time.sleep(0.2)
                pump_new()
        finally:
            final_screen = text()
            try:
                os.write(master, b"\x03")
                time.sleep(0.2)
            except OSError:
                pass
            reap(pid, 5)

        events = read_trace(trace_path)

    tool_ns = first_tool_ns(events)
    reply_ns = first_reply_ns(events, tool_ns, args.expect_reply)
    final_screen = redact(final_screen, secret)
    (evidence / "screen.txt").write_text(final_screen + "\n")
    parsed_events = [
        {
            "ns": event["ns"],
            "method": event["message"].get("method"),
            "type": event["message"].get("params", {}).get("item", {}).get("type"),
        }
        for event in events
        if event["message"].get("method")
        in ("item/started", "item/agentMessage/delta", "item/completed", "turn/completed")
    ]
    (evidence / "events.json").write_text(
        redact(json.dumps(parsed_events, indent=2), secret) + "\n"
    )

    def screen_ms(key: str) -> int | None:
        value = marks.get(key)
        return int((value - sent) * 1000) if value is not None else None

    def emit_to_screen_ms(key: str, emitted: int | None) -> int | None:
        value = marks.get(key)
        if value is None or emitted is None:
            return None
        return int(value * 1000 - emitted / 1_000_000)

    def within_budget(value: int | None, maximum: int) -> bool:
        return value is not None and 0 <= value <= maximum

    metrics = {
        "model": args.model,
        "echoed": echoed,
        "spinner": spinner,
        "tool": tool,
        "reply": reply,
        "tool_event_seen": tool_ns is not None,
        "reply_event_seen": reply_ns is not None,
        "user_message_visible_ms": screen_ms("echoed"),
        "spinner_visible_ms": screen_ms("spinner"),
        "tool_visible_ms": screen_ms("tool"),
        "reply_visible_ms": screen_ms("reply"),
        "tool_emit_to_screen_ms": emit_to_screen_ms("tool", tool_ns),
        "reply_emit_to_screen_ms": emit_to_screen_ms("reply", reply_ns),
        "max_sync_ms": args.max_sync_ms,
        "max_spinner_ms": args.max_spinner_ms,
    }
    passed = (
        echoed
        and spinner
        and tool
        and reply
        and tool_ns is not None
        and reply_ns is not None
        and within_budget(metrics["spinner_visible_ms"], args.max_spinner_ms)
        and within_budget(metrics["tool_emit_to_screen_ms"], args.max_sync_ms)
        and within_budget(metrics["reply_emit_to_screen_ms"], args.max_sync_ms)
    )
    metrics["passed"] = passed
    (evidence / "summary.json").write_text(
        redact(json.dumps(metrics, indent=2), secret) + "\n"
    )
    latest = Path(args.evidence_dir) / "real-codex-sync-latest.path"
    latest.write_text(str(evidence))
    print(json.dumps(metrics))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
