#!/usr/bin/env python3
"""Prove /switch imports an ACP Registry npx agent and refuses a binary one."""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pty
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys_path = str(HERE)
import sys

sys.path.insert(0, sys_path)
from tui_probe import Screen, pump, reap, set_size  # noqa: E402

FIXTURE = {
    "agents": [
        {
            "id": "alpha-acp",
            "name": "Alpha",
            "version": "1.2.3",
            "description": "An alpha agent",
            "distribution": {
                "npx": {
                    "package": "alpha@1.2.3",
                    "args": ["--acp"],
                    "env": {"ALPHA_TOKEN": "fixture-token"},
                }
            },
        },
        {
            "id": "binary-only",
            "name": "Binary",
            "version": "2.0.0",
            "description": "A binary agent",
            "distribution": {
                "binary": {
                    "darwin-aarch64": {"archive": "https://example.com/binary.tar.gz"}
                }
            },
        },
    ]
}


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def wait_for(master, needle, timeout, transcript, width, height) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        pump(master, 0.1, transcript)
        if needle in screen_text(transcript, width, height):
            return True
    return False


def type_text(master, text, transcript) -> None:
    for character in text:
        os.write(master, character.encode())
        pump(master, 0.03, transcript)


def serve_registry(count: int, stop: threading.Event) -> tuple[str, threading.Thread]:
    import socket

    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(4)
    listener.settimeout(0.2)
    address = listener.getsockname()
    body = json.dumps(FIXTURE).encode()

    def loop():
        served = 0
        while served < count and not stop.is_set():
            try:
                conn, _ = listener.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                conn.recv(4096)
                response = (
                    b"HTTP/1.1 200 OK\r\n"
                    + f"Content-Length: {len(body)}\r\n".encode()
                    + b"Connection: close\r\nContent-Type: application/json\r\n\r\n"
                    + body
                )
                conn.sendall(response)
                served += 1
        listener.close()

    thread = threading.Thread(target=loop, daemon=True)
    thread.start()
    return f"http://127.0.0.1:{address[1]}/registry.json", thread


def launch(binary: Path, home: Path, work: Path, registry_url: str, width: int, height: int, timeout: float):
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["BATON_ACP_REGISTRY_URL"] = registry_url
    env["TERM"] = "xterm-256color"
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(work)
        os.execvpe(str(binary), [str(binary)], env)
    set_size(master, width, height)
    transcript = bytearray()
    if not wait_for(master, "Ask anything", timeout, transcript, width, height):
        raise RuntimeError("TUI never became ready")
    pump(master, 2.0, transcript)
    return pid, master, transcript


def stop(master, pid, transcript) -> int:
    os.write(master, b"/quit\r")
    pump(master, 0.5, transcript)
    return reap(pid, 10)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/baton"))
    parser.add_argument("--evidence-dir", type=Path, default=Path("local_docs/verification/evidence"))
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()

    stop_event = threading.Event()
    registry_url, server = serve_registry(3, stop_event)
    root = Path(os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))) / ".."
    import tempfile

    work_root = Path(tempfile.mkdtemp(prefix="baton-registry-"))
    home = work_root / "home"
    home.mkdir()
    work = work_root / "work"
    work.mkdir()
    evidence = args.evidence_dir / f"registry-probe-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    checks: dict[str, bool] = {}
    pid = None
    master = None
    transcript = bytearray()
    error = None
    try:
        pid, master, transcript = launch(
            args.binary.resolve(),
            home,
            work,
            registry_url,
            args.width,
            args.height,
            args.timeout,
        )
        os.write(master, b"/switch\r")
        checks["switch picker"] = wait_for(
            master, "switch harness | a add | s registry", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"s")
        checks["registry picker"] = wait_for(
            master, "ACP Registry | type to filter", args.timeout, transcript, args.width, args.height
        )
        checks["registry row"] = wait_for(
            master, "alpha-acp", args.timeout, transcript, args.width, args.height
        )
        (evidence / "registry-picker.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        type_text(master, "alp", transcript)
        checks["filter"] = wait_for(
            master, "alpha-acp", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"\r")
        checks["import notice"] = wait_for(
            master, "agent alpha-acp added; restart to load", args.timeout, transcript, args.width, args.height
        )
        (evidence / "registry-import.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )

        config = json.loads((home / "config.json").read_text())
        agent = config.get("agents", {}).get("alpha-acp", {})
        checks["config command"] = agent.get("command") == "npx"
        checks["config args"] = agent.get("args") == ["-y", "alpha@1.2.3", "--acp"]
        checks["config env"] = agent.get("env", {}).get("ALPHA_TOKEN") == "fixture-token"

        os.write(master, b"/switch\r")
        wait_for(master, "switch harness", args.timeout, transcript, args.width, args.height)
        os.write(master, b"s")
        checks["registry reopen"] = wait_for(
            master, "ACP Registry | type to filter", args.timeout, transcript, args.width, args.height
        )
        type_text(master, "binary", transcript)
        checks["binary row"] = wait_for(
            master, "binary-only", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"\r")
        checks["binary refusal"] = wait_for(
            master, "binary install is not supported", args.timeout, transcript, args.width, args.height
        )
        (evidence / "registry-binary-refusal.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        config_after = json.loads((home / "config.json").read_text())
        checks["binary not saved"] = "binary-only" not in config_after.get("agents", {})
        os.write(master, b"\x1b")
        pump(master, 0.3, transcript)
        exit_code = stop(master, pid, transcript)
        pid = None
    except Exception as caught:  # noqa: BLE001
        error = str(caught)
        exit_code = 1
    finally:
        stop_event.set()
        if pid is not None:
            try:
                os.kill(pid, 15)
            except OSError:
                pass
        server.join(timeout=5)
    passed = error is None and all(checks.values())
    result = {
        "checks": checks,
        "passed": passed,
        "error": error,
        "exit_code": exit_code,
        "evidence": str(evidence),
    }
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
