#!/usr/bin/env python3
"""Prove `/links ` completes the transcript's printed paths, Tab fills one, and Enter opens the filtered picker."""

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

from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    read_available,
    reap,
    set_size,
    unique_suffix,
)

LINK_A = "src/zzprobe-links-a.rs"
LINK_B = "src/zzprobe-links-b.rs"
ROW_A = f"filter the links picker to {LINK_A}"
ROW_B = f"filter the links picker to {LINK_B}"

FAKE_CODEX = r'''#!/usr/bin/env python3
import json
import sys

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

TEXT = __TEXT__


def send(value):
    print(json.dumps(value), flush=True)


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method in ("thread/start", "thread/resume"):
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "links-t1", "path": None}}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-1", "status": "inProgress"}}})
        send({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"threadId": "links-t1", "turnId": "turn-1", "itemId": "m", "delta": TEXT}})
        send({"jsonrpc": "2.0", "method": "turn/completed", "params": {"threadId": "links-t1", "turn": {"id": "turn-1", "status": "completed", "items": [{"type": "agentMessage", "id": "m", "text": TEXT}]}}})
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def picker_text(screen: str) -> str:
    lines = screen.splitlines()
    start = next((i for i, line in enumerate(lines) if "links | enter open" in line), None)
    if start is None:
        return ""
    box = [lines[start]]
    for line in lines[start + 1 :]:
        if not line.startswith("│"):
            break
        box.append(line)
    return "\n".join(box)


def picker_labels(picker: str) -> set[str]:
    labels = set()
    for line in picker.splitlines():
        if not line.startswith("│"):
            continue
        body = line.strip("│").strip()
        if not body or body.startswith("links |"):
            continue
        body = body.removeprefix("❯ ").strip()
        labels.add(body.split("  ", 1)[0])
    return labels


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=140)
    parser.add_argument("--height", type=int, default=30)
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    root = Path(tempfile.mkdtemp(prefix="baton-links-completion-"))
    home = root / "home"
    user_home = root / "user"
    repo = root / "repo"
    bin_dir = root / "bin"
    evidence = Path(args.evidence_dir) / f"links-completion-{unique_suffix()}"
    for directory in (home, user_home, repo, bin_dir, evidence):
        directory.mkdir(parents=True, exist_ok=True)
    (repo / ".git").mkdir()
    (repo / "src").mkdir()
    (repo / LINK_A).write_text("fn a() {}\n")
    (repo / LINK_B).write_text("fn b() {}\n")
    text = f"see {LINK_A}:4 and {LINK_B}:9 for the failure\n"
    agent = bin_dir / "fake_codex.py"
    agent.write_text(FAKE_CODEX.replace("__TEXT__", json.dumps(text)))
    agent.chmod(0o755)
    codex = bin_dir / "codex"
    codex.write_text(
        "#!/bin/sh\nexec " + sys.executable + " " + str(agent) + ' "$@"\n'
    )
    codex.chmod(0o755)
    (home / "config.json").write_text(json.dumps({"defaultProvider": "codex"}) + "\n")

    pid, master = pty.fork()
    if pid == 0:
        os.chdir(repo)
        env = os.environ.copy()
        env["BATON_HOME"] = str(home)
        env["HOME"] = str(user_home)
        env["TERM"] = "xterm-256color"
        env["NO_COLOR"] = "1"
        env["PATH"] = f"{bin_dir}{os.pathsep}{env.get('PATH', '')}"
        for name in (
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_PLUGIN_DIRS",
            "XDG_CONFIG_HOME",
            "BATON_HEADFUL",
        ):
            env.pop(name, None)
        os.execvpe(str(binary), [str(binary), "--mode", "single"], env)

    set_size(master, args.width, args.height)
    transcript = bytearray()
    screen = Screen(args.width, args.height)
    screen_offset = 0
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def read_screen() -> str:
        nonlocal screen_offset
        if screen_offset < len(transcript):
            screen.feed(decoder.decode(bytes(transcript[screen_offset:]), final=False))
            screen_offset = len(transcript)
        return "\n".join(screen.lines())

    def pump_until(predicate, timeout: float) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            data = read_available(master)
            if data:
                transcript.extend(data)
            if predicate(read_screen()):
                return True
            time.sleep(0.002)
        return False

    def type_text(value: str) -> None:
        for character in value:
            os.write(master, character.encode())
            time.sleep(0.005)

    summary: dict[str, object] = {"provenance": binary_identity(binary), "checks": []}
    passed = False
    error = None
    try:
        if not pump_until(lambda text: "Ask anything" in text, args.timeout):
            raise RuntimeError("the TUI did not show the composer")
        os.write(master, b"hello\r")
        if not pump_until(
            lambda text: f"{LINK_A}:4" in text and f"{LINK_B}:9" in text, args.timeout
        ):
            raise RuntimeError("the fake turn did not print the two links")
        type_text("/links ")
        if not pump_until(lambda text: ROW_A in text and ROW_B in text, args.timeout):
            raise RuntimeError(f"the completion did not offer {ROW_A} and {ROW_B}")
        offered_screen = read_screen()
        (evidence / "offered-screen.txt").write_text(offered_screen + "\n")
        if "tab/enter complete" not in offered_screen:
            raise RuntimeError("the suggestion list did not offer the completion key")
        summary["checks"].append("offered")

        type_text("src/zzprobe-links-a")
        if not pump_until(
            lambda text: ROW_A in text and ROW_B not in text, args.timeout
        ):
            raise RuntimeError("the typed prefix did not narrow the completion to link a")
        (evidence / "filtered-screen.txt").write_text(read_screen() + "\n")
        summary["checks"].append("prefix filtered")

        os.write(master, b"\t")
        if not pump_until(
            lambda text: f"/links {LINK_A}" in text and "enter runs it" in text,
            args.timeout,
        ):
            raise RuntimeError("tab did not put the link path in the composer")
        (evidence / "completed-screen.txt").write_text(read_screen() + "\n")
        summary["checks"].append("tab completed")

        os.write(master, b"\r")
        if not pump_until(
            lambda text: "links | enter open" in text and "1/1" in text, args.timeout
        ):
            raise RuntimeError("enter on the completed line did not open the filtered picker")
        picker_screen = read_screen()
        (evidence / "picker-screen.txt").write_text(picker_screen + "\n")
        picker = picker_text(picker_screen)
        labels = picker_labels(picker)
        if "1/1" not in picker or f"{LINK_A}:4" not in labels:
            raise RuntimeError("the picker did not show exactly the completed link")
        if any(label.startswith(LINK_B) for label in labels):
            raise RuntimeError("the picker showed a link the completed path did not match")
        summary["checks"].append("enter opened the filtered picker")
        summary["offered"] = ROW_A
        passed = True
    except Exception as exc:  # noqa: BLE001
        error = str(exc)
        summary["error"] = error
        (evidence / "failure-screen.txt").write_text(read_screen() + "\n")
    finally:
        (evidence / "screen.txt").write_text(read_screen() + "\n")
        try:
            os.write(master, b"\x03")
        except OSError:
            pass
        time.sleep(0.2)
        reap(pid, 5)
        shutil.rmtree(root, ignore_errors=True)
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        (Path(args.evidence_dir) / "links-completion-latest.path").write_text(str(evidence))
    print(json.dumps(summary))
    if error:
        print(error, file=sys.stderr)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
