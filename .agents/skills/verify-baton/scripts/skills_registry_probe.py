#!/usr/bin/env python3
"""Prove the remote skills registry search, pinned install, and refusal."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import pty
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tui_probe import Screen, pump, reap, set_size, wait_for  # noqa: E402


def archive(body: bytes = b"# Deploy\n\nShip the project.\n") -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as tar:
        info = tarfile.TarInfo("deploy/SKILL.md")
        info.size = len(body)
        tar.addfile(info, io.BytesIO(body))
    return buffer.getvalue()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    index = b""
    archive_bytes = b""

    def log_message(self, *_args):
        return

    def do_GET(self):
        if self.path == "/deploy.tgz":
            body = Handler.archive_bytes
            self.send_response(200)
        elif self.path == "/index.json":
            body = Handler.index
            self.send_response(200)
        else:
            body = b"not found"
            self.send_response(404)
        self.send_header("content-type", "application/octet-stream")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--skip-tui", action="store_true")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix="baton-skills-registry-"))
    home, project, claude = root / "home", root / "project", root / "claude"
    for path in (home, project, claude, home / "codex"):
        path.mkdir(parents=True)
    payload = archive()
    digest = hashlib.sha256(payload).hexdigest()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    base = f"http://127.0.0.1:{port}"
    index = {
        "skills": [
            {
                "name": "deploy",
                "version": "1.2.3",
                "description": "Ship the project",
                "archive": f"{base}/deploy.tgz",
                "sha256": digest,
            }
        ]
    }
    Handler.archive_bytes = payload
    Handler.index = json.dumps(index).encode()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    env = os.environ.copy()
    env.update(
        BATON_HOME=str(home),
        CLAUDE_CONFIG_DIR=str(claude),
        CODEX_HOME=str(home / "codex"),
        NO_COLOR="1",
        BATON_SKILLS_REGISTRY_URL=f"{base}/index.json",
    )
    checks: dict[str, bool] = {}
    try:
        search = subprocess.run(
            [str(binary), "skills", "search", "deploy", "--json"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["search exit"] = search.returncode == 0
        checks["search row"] = json.loads(search.stdout)["skills"][0]["name"] == "deploy"

        install = subprocess.run(
            [str(binary), "skills", "install", "deploy", "--harness", "codex", "--project", "--json"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["project install exit"] = install.returncode == 0
        destination = project / ".codex" / "skills" / "deploy" / "SKILL.md"
        checks["project install file"] = destination.read_text() == "# Deploy\n\nShip the project.\n"
        checks["project install version"] = json.loads(install.stdout)["version"] == "1.2.3"

        repeat = subprocess.run(
            [str(binary), "skills", "install", "deploy", "--harness", "codex", "--project", "--json"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["repeat is idempotent"] = (
            repeat.returncode == 0 and json.loads(repeat.stdout)["already_installed"] is True
        )

        updated_body = b"# Deploy v2\n\nShip the project twice.\n"
        updated_payload = archive(updated_body)
        updated_digest = hashlib.sha256(updated_payload).hexdigest()
        updated_index = {
            "skills": [
                {
                    "name": "deploy",
                    "version": "2.0.0",
                    "description": "Ship the project",
                    "archive": f"{base}/deploy.tgz",
                    "sha256": updated_digest,
                }
            ]
        }
        Handler.archive_bytes = updated_payload
        Handler.index = json.dumps(updated_index).encode()
        update = subprocess.run(
            [
                str(binary),
                "skills",
                "install",
                "deploy",
                "--harness",
                "codex",
                "--project",
                "--update",
                "--json",
            ],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["update exit"] = update.returncode == 0
        checks["update rewrote the file"] = destination.read_text() == updated_body.decode()
        checks["update reports updated"] = json.loads(update.stdout)["updated"] is True
        update_without_project = subprocess.run(
            [str(binary), "skills", "install", "deploy", "--update"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["update requires project"] = update_without_project.returncode != 0

        global_install = subprocess.run(
            [str(binary), "skills", "install", "deploy", "--harness", "claude", "--json"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["global install exit"] = global_install.returncode == 0
        checks["global install file"] = (
            claude / "skills" / "deploy" / "SKILL.md"
        ).is_file()

        bad = dict(index)
        bad["skills"] = [dict(index["skills"][0], sha256="0" * 64)]
        Handler.index = json.dumps(bad).encode()
        refused = subprocess.run(
            [str(binary), "skills", "install", "deploy", "--harness", "codex", "--project", "--json"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        checks["bad checksum refused"] = refused.returncode != 0
        checks["bad checksum named"] = "checksum" in (refused.stderr + refused.stdout)
        staging = home / "skills-registry"
        checks["staging cleaned"] = not staging.exists() or not list(staging.iterdir())

        transcript = bytearray()
        if not args.skip_tui:
            # TUI leg: /skills opens, s browses the registry, a filter narrows it,
            # and Enter installs the row into the project root.
            Handler.index = json.dumps(updated_index).encode()
            Handler.archive_bytes = updated_payload
            shutil.rmtree(project / ".codex" / "skills" / "deploy", ignore_errors=True)
            pid, master = pty.fork()
            if pid == 0:
                os.chdir(project)
                tui_env = os.environ.copy()
                tui_env.update(env)
                tui_env["TERM"] = "xterm-256color"
                os.execvpe(str(binary), [str(binary)], tui_env)
            try:
                set_size(master, 120, 34)
                checks["tui ready"] = wait_for(master, "Ask anything", 20, transcript)
                pump(master, 2.0, transcript)
                os.write(master, b"/skills\r")
                pump(master, 1.0, transcript)
                os.write(master, b"s")
                checks["tui registry opens"] = wait_for(master, "Skill Registry", 15, transcript)
                os.write(master, b"/")
                pump(master, 0.3, transcript)
                os.write(master, b"deploy")
                pump(master, 1.0, transcript)
                text = bytes(transcript).decode("utf-8", "replace")
                checks["tui filter shows the row"] = "deploy 2.0.0" in text
                os.write(master, b"\r")
                checks["tui install notice"] = wait_for(
                    master, "installed deploy 2.0.0", 25, transcript
                )
                checks["tui installed file"] = any(
                    (project / harness / "skills" / "deploy" / "SKILL.md").is_file()
                    for harness in (".codex", ".claude")
                )
                os.write(master, b"s")
                checks["tui registry reopens"] = wait_for(
                    master, "Skill Registry", 15, transcript
                )
                pump(master, 2.0, transcript)
                os.write(master, b"u")
                pump(master, 3.0, transcript)
                screen = Screen(120, 34)
                screen.feed(bytes(transcript).decode("utf-8", "replace"))
                checks["tui update notice"] = any(
                    "updated deploy 2.0.0" in line for line in screen.lines()
                )
            finally:
                try:
                    os.write(master, b"\x03")
                except OSError:
                    pass
                os.kill(pid, signal.SIGCONT) if False else None
                reap(pid, 5)

        evidence = Path(args.evidence_dir) / f"skills-registry-{int(time.time())}"
        evidence.mkdir(parents=True, exist_ok=True)
        if transcript:
            (evidence / "tui.txt").write_text(
                bytes(transcript).decode("utf-8", "replace")
            )
        summary = {"checks": checks, "passed": all(checks.values()), "evidence": str(evidence)}
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(checks))
        return 0 if summary["passed"] else 1
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
