#!/usr/bin/env python3
"""Prove `baton chat --ssh` runs the real TUI over a local SSH pseudo-terminal."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import Screen, pump, reap, set_size, wait_for  # noqa: E402


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def wait_for_port(port: int, proc: subprocess.Popen, timeout: float) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"sshd exited with {proc.returncode}")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.1)
    raise RuntimeError(f"sshd did not listen on 127.0.0.1:{port}")


def screen_text(transcript: bytearray, width: int, height: int) -> str:
    screen = Screen(width, height)
    screen.feed(bytes(transcript).decode("utf-8", "replace"))
    return "\n".join(screen.lines())


def run(binary: Path, evidence: Path, timeout: float, width: int, height: int) -> dict:
    root = Path(tempfile.mkdtemp(prefix="baton-ssh-chat-"))
    sshd: subprocess.Popen | None = None
    sshd_log = open(root / "sshd.log", "w")
    pid = None
    master = None
    transcript = bytearray()
    try:
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(root / "hostkey")],
            check=True,
        )
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(root / "clientkey")],
            check=True,
        )
        (root / "authorized_keys").write_bytes((root / "clientkey.pub").read_bytes())
        os.chmod(root / "authorized_keys", 0o600)
        port = free_port()
        config = f"""Port {port}
ListenAddress 127.0.0.1
HostKey {root / 'hostkey'}
AuthorizedKeysFile {root / 'authorized_keys'}
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
PermitRootLogin no
UsePAM no
StrictModes no
PidFile {root / 'sshd.pid'}
LogLevel VERBOSE
"""
        (root / "sshd_config").write_text(config)
        sshd = subprocess.Popen(
            ["/usr/sbin/sshd", "-D", "-e", "-f", str(root / "sshd_config")],
            stdout=sshd_log,
            stderr=sshd_log,
        )
        wait_for_port(port, sshd, timeout)

        ssh_config = f"""Host baton-chat-probe
  HostName 127.0.0.1
  Port {port}
  User {os.environ.get('USER', 'billy')}
  IdentityFile {root / 'clientkey'}
  IdentitiesOnly yes
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  LogLevel ERROR
"""
        ssh_config_path = root / "ssh-config"
        ssh_config_path.write_text(ssh_config)
        os.chmod(ssh_config_path, 0o600)

        work = root / "work"
        work.mkdir()
        remote_home = root / "remote-home"
        wrapper = root / "remote-baton"
        wrapper.write_text(
            "#!/bin/sh\n"
            f"export BATON_HOME={shlex.quote(str(remote_home))}\n"
            f"exec {shlex.quote(str(binary))} \"$@\"\n"
        )
        os.chmod(wrapper, 0o755)

        local_home = root / "local-home"
        env = os.environ.copy()
        env["BATON_HOME"] = str(local_home)
        env["BATON_SSH_BATON"] = str(wrapper)
        env["BATON_SSH_CONFIG"] = str(ssh_config_path)
        env["TERM"] = "xterm-256color"
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(work)
            os.execvpe(str(binary), [str(binary), "chat", "--ssh", "baton-chat-probe"], env)
        set_size(master, width, height)
        ready = wait_for(master, "Ask anything", timeout, transcript)
        pump(master, 1.0, transcript)
        final = screen_text(transcript, width, height)
        (evidence / "screen.txt").write_text(final + "\n")
        (evidence / "transcript.raw").write_bytes(bytes(transcript))
        (evidence / "ssh-config").write_text(ssh_config)
        (evidence / "remote-baton.sh").write_text(wrapper.read_text())
        os.write(master, b"/quit\r")
        pump(master, 1.0, transcript)
        exit_code = reap(pid, 10)
        pid = None
        result = {
            "binary": str(binary),
            "remote_tui_ready": ready,
            "exit_code": exit_code,
            "local_home_created": local_home.exists(),
            "remote_home_created": remote_home.exists(),
            "remote_db_created": (remote_home / "baton.sqlite").exists(),
            "final_has_remote_banner": "one thread | every harness" in final,
        }
        return result
    finally:
        if pid is not None:
            try:
                os.kill(pid, 15)
            except OSError:
                pass
            try:
                os.waitpid(pid, 0)
            except OSError:
                pass
        if master is not None:
            try:
                os.close(master)
            except OSError:
                pass
        if sshd is not None:
            sshd.terminate()
            try:
                sshd.wait(timeout=5)
            except subprocess.TimeoutExpired:
                sshd.kill()
                sshd.wait(timeout=5)
        sshd_log.close()
        if sshd is not None and sshd.poll() is None:
            raise RuntimeError("sshd did not stop")
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--timeout", type=float, default=30.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=36)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    evidence = Path(args.evidence_dir) / f"ssh-chat-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, evidence, args.timeout, args.width, args.height)
        result["sshd_cleaned"] = True
        result["passed"] = (
            result["remote_tui_ready"]
            and result["exit_code"] == 0
            and not result["local_home_created"]
            and result["remote_home_created"]
            and result["final_has_remote_banner"]
            and result["sshd_cleaned"]
        )
    except Exception as error:  # noqa: BLE001
        result = {"passed": False, "error": str(error)}
    result["evidence"] = str(evidence)
    (evidence / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    raise SystemExit(main())
