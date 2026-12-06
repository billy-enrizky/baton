#!/usr/bin/env python3
"""Prove /switch imports an ACP Registry npx agent and installs a binary one.

The probe serves one local registry and one local tar.gz archive. It drives the
real TUI through `/switch`, `s`, filtering, an npx import, a verified binary
install, and a binary refusal when the entry has no sha256. No real registry or
provider account is touched.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import io
import json
import os
import platform
import pty
import socket
import sys
import tarfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size  # noqa: E402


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


def platform_target() -> str:
    machine = platform.machine().lower()
    if sys.platform == "darwin":
        return "darwin-aarch64" if machine in {"arm64", "aarch64"} else "darwin-x86_64"
    if sys.platform.startswith("linux"):
        return "linux-aarch64" if machine in {"arm64", "aarch64"} else "linux-x86_64"
    raise RuntimeError(f"the registry probe does not support {sys.platform}-{machine}")


def make_archive() -> bytes:
    buffer = io.BytesIO()
    data = b"#!/bin/sh\necho binary-probe\n"
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        info = tarfile.TarInfo("bin/agent")
        info.size = len(data)
        info.mode = 0o755
        archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def make_fixture(port: int, archive: bytes) -> dict:
    target = platform_target()
    sha = hashlib.sha256(archive).hexdigest()
    binary = {
        "archive": f"http://127.0.0.1:{port}/agent.tar.gz",
        "cmd": "bin/agent",
        "args": ["--acp"],
        "env": {"BINARY_TOKEN": "fixture-token"},
        "sha256": sha,
    }
    no_sha = dict(binary)
    no_sha.pop("sha256")
    return {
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
                "id": "binary-acp",
                "name": "Binary Agent",
                "version": "1.0.0",
                "description": "A verified binary agent",
                "distribution": {"binary": {target: binary}},
            },
            {
                "id": "no-sha-acp",
                "name": "No SHA Agent",
                "version": "1.0.0",
                "description": "A binary agent without a checksum",
                "distribution": {"binary": {target: no_sha}},
            },
        ]
    }


def serve_registry(count: int, stop: threading.Event) -> tuple[str, threading.Thread]:
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(8)
    listener.settimeout(0.2)
    port = listener.getsockname()[1]
    archive = make_archive()
    registry = json.dumps(make_fixture(port, archive)).encode()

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
                request = conn.recv(4096).decode("utf-8", "replace")
                path = request.split(" ", 2)[1] if " " in request else "/"
                if path == "/agent.tar.gz":
                    body = archive
                    content_type = "application/gzip"
                else:
                    body = registry
                    content_type = "application/json"
                response = (
                    "HTTP/1.1 200 OK\r\n"
                    + f"Content-Length: {len(body)}\r\n"
                    + "Connection: close\r\n"
                    + f"Content-Type: {content_type}\r\n\r\n"
                ).encode() + body
                conn.sendall(response)
                served += 1
        listener.close()

    thread = threading.Thread(target=loop, daemon=True)
    thread.start()
    return f"http://127.0.0.1:{port}/registry.json", thread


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


def open_registry(master, transcript, width, height, timeout) -> bool:
    os.write(master, b"/switch\r")
    if not wait_for(master, "switch harness | a add | s registry", timeout, transcript, width, height):
        return False
    os.write(master, b"s")
    return wait_for(master, "ACP Registry | type to filter", timeout, transcript, width, height)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/baton"))
    parser.add_argument("--evidence-dir", type=Path, default=Path("local_docs/verification/evidence"))
    parser.add_argument("--timeout", type=float, default=25.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()

    stop_event = threading.Event()
    registry_url, server = serve_registry(10, stop_event)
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
        checks["npx command"] = agent.get("command") == "npx"
        checks["npx args"] = agent.get("args") == ["-y", "alpha@1.2.3", "--acp"]
        checks["npx env"] = agent.get("env", {}).get("ALPHA_TOKEN") == "fixture-token"

        checks["binary registry open"] = open_registry(
            master, transcript, args.width, args.height, args.timeout
        )
        type_text(master, "binary-acp", transcript)
        checks["binary row"] = wait_for(
            master, "binary-acp", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"\r")
        checks["binary install notice"] = wait_for(
            master, "agent binary-acp installed; restart to load", args.timeout, transcript, args.width, args.height
        )
        (evidence / "registry-binary-install.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        config = json.loads((home / "config.json").read_text())
        binary_agent = config.get("agents", {}).get("binary-acp", {})
        program = Path(binary_agent.get("command", ""))
        checks["binary command"] = program.is_file()
        checks["binary args"] = binary_agent.get("args") == ["--acp"]
        checks["binary env"] = binary_agent.get("env", {}).get("BINARY_TOKEN") == "fixture-token"
        checks["binary executable"] = os.access(program, os.X_OK)

        checks["no-sha registry open"] = open_registry(
            master, transcript, args.width, args.height, args.timeout
        )
        type_text(master, "no-sha", transcript)
        checks["no-sha row"] = wait_for(
            master, "no-sha-acp", args.timeout, transcript, args.width, args.height
        )
        os.write(master, b"\r")
        checks["no-sha refusal"] = wait_for(
            master, "install refused: ", args.timeout, transcript, args.width, args.height
        )
        checks["no-sha reason"] = wait_for(
            master, "no sha256", args.timeout, transcript, args.width, args.height
        )
        (evidence / "registry-no-sha-refusal.txt").write_text(
            screen_text(transcript, args.width, args.height) + "\n"
        )
        config_after = json.loads((home / "config.json").read_text())
        checks["no-sha not saved"] = "no-sha-acp" not in config_after.get("agents", {})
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
