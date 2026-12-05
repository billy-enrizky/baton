#!/usr/bin/env python3
"""Prove `baton exec --ssh` against a real local SSH server.

The probe starts a temporary sshd as the current user, points a temporary SSH
config at it, and runs the local Baton binary with a fake remote Baton. It
proves the remote argv, the forwarded stdio, the remote exit code, and that the
local proxy never creates a local store. sshd is stopped by its captured pid.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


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


def run(binary: Path, evidence: Path, timeout: float) -> dict:
    if sys.platform == "win32":
        raise RuntimeError("the local sshd probe requires a Unix host")
    root = Path(tempfile.mkdtemp(prefix="baton-ssh-exec-"))
    sshd: subprocess.Popen | None = None
    sshd_log = open(root / "sshd.log", "w")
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

        ssh_config = f"""Host baton-probe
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

        remote_args_path = root / "remote-args"
        fake_remote = root / "remote-baton"
        fake_remote.write_text(
            "#!/bin/sh\n"
            f"printf '%s\\n' \"$@\" > {remote_args_path}\n"
            "printf 'remote-ok\\n'\n"
            "case \"$*\" in\n"
            "  *refuse*) printf 'remote-refused\\n' >&2; exit 4;;\n"
            "esac\n"
            "exit 0\n"
        )
        os.chmod(fake_remote, 0o755)

        work = root / "work"
        work.mkdir()
        local_home = root / "local-home"
        env = os.environ.copy()
        env["BATON_HOME"] = str(local_home)
        env["BATON_SSH_BATON"] = str(fake_remote)
        env["BATON_SSH_CONFIG"] = str(ssh_config_path)
        env["TERM"] = "xterm-256color"

        first = subprocess.run(
            [str(binary), "exec", "--ssh", "baton-probe", "--json", "hello from ssh"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        remote_args = (
            remote_args_path.read_text().splitlines() if remote_args_path.exists() else []
        )
        refusal = subprocess.run(
            [str(binary), "exec", "--ssh", "baton-probe", "please refuse"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        mode = subprocess.run(
            [str(binary), "exec", "--ssh", "baton-probe", "--mode", "single", "hi"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        empty = subprocess.run(
            [str(binary), "exec", "--ssh", "baton-probe"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        option = subprocess.run(
            [str(binary), "exec", "--ssh=-oProxyCommand=bad", "hi"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        spawn = subprocess.run(
            [str(binary), "spawn", "--ssh", "baton-probe", "--json", "build the task"],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        spawn_args = (
            remote_args_path.read_text().splitlines() if remote_args_path.exists() else []
        )
        worktrees = subprocess.run(
            [
                str(binary),
                "worktrees",
                "--ssh",
                "baton-probe",
                "create",
                "Probe Task",
                "--repo",
                str(work),
                "--branch",
                "probe/task",
                "--json",
            ],
            cwd=work,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        worktrees_args = (
            remote_args_path.read_text().splitlines() if remote_args_path.exists() else []
        )

        (evidence / "remote-args.txt").write_text("\n".join(remote_args) + "\n")
        (evidence / "worktrees-args.txt").write_text("\n".join(worktrees_args) + "\n")
        (evidence / "worktrees-stdout.txt").write_text(worktrees.stdout)
        (evidence / "worktrees-stderr.txt").write_text(worktrees.stderr)
        (evidence / "spawn-args.txt").write_text("\n".join(spawn_args) + "\n")
        (evidence / "spawn-stdout.txt").write_text(spawn.stdout)
        (evidence / "spawn-stderr.txt").write_text(spawn.stderr)
        (evidence / "first-stdout.txt").write_text(first.stdout)
        (evidence / "first-stderr.txt").write_text(first.stderr)
        (evidence / "refusal-stdout.txt").write_text(refusal.stdout)
        (evidence / "refusal-stderr.txt").write_text(refusal.stderr)
        (evidence / "mode-stderr.txt").write_text(mode.stderr)
        (evidence / "empty-stderr.txt").write_text(empty.stderr)
        (evidence / "option-host-stderr.txt").write_text(option.stderr)
        (evidence / "ssh-config").write_text(ssh_config)
        (evidence / "remote-baton.sh").write_text(fake_remote.read_text())

        expected_prefix = ["exec", "--cwd", str(work.resolve()), "--json"]
        result = {
            "binary": str(binary),
            "ssh_host": "baton-probe",
            "sshd_port": port,
            "first_exit": first.returncode,
            "first_stdout": first.stdout.strip(),
            "first_stderr": first.stderr.strip(),
            "remote_args": remote_args,
            "remote_argv_ok": remote_args[: len(expected_prefix)] == expected_prefix
            and remote_args[-1] == "hello from ssh",
            "local_home_created": local_home.exists(),
            "refusal_exit": refusal.returncode,
            "refusal_stderr_contains": "remote-refused" in refusal.stderr,
            "mode_exit": mode.returncode,
            "mode_rejected": "--mode applies" in mode.stderr,
            "empty_exit": empty.returncode,
            "empty_usage": "usage: baton exec [--ssh <host>] <prompt>" in empty.stderr,
            "option_host_exit": option.returncode,
            "option_host_rejected": "must not start with '-'" in option.stderr,
            "spawn_exit": spawn.returncode,
            "spawn_stdout": spawn.stdout.strip(),
            "spawn_remote_args": spawn_args,
            "spawn_argv_ok": spawn_args[:5]
            == ["spawn", "--cwd", str(work.resolve()), "--json", "--"]
            and spawn_args[-1:] == ["build the task"],
            "worktrees_exit": worktrees.returncode,
            "worktrees_stdout": worktrees.stdout.strip(),
            "worktrees_remote_args": worktrees_args,
            "worktrees_argv_ok": worktrees_args[:4]
            == ["--cwd", str(work.resolve()), "worktrees", "create"]
            and worktrees_args[4] == "Probe Task"
            and "--repo" in worktrees_args
            and worktrees_args[-1] == "--json",
            "sshd_started": True,
        }
        return result
    finally:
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
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    stamp = int(time.time())
    evidence = Path(args.evidence_dir) / f"ssh-exec-{stamp}"
    evidence.mkdir(parents=True, exist_ok=True)
    try:
        result = run(binary, evidence, args.timeout)
        result["sshd_cleaned"] = True
        result["passed"] = (
            result["first_exit"] == 0
            and result["first_stdout"] == "remote-ok"
            and result["remote_argv_ok"]
            and not result["local_home_created"]
            and result["refusal_exit"] == 4
            and result["refusal_stderr_contains"]
            and result["mode_exit"] == 1
            and result["mode_rejected"]
            and result["empty_exit"] == 2
            and result["empty_usage"]
            and result["option_host_exit"] == 1
            and result["option_host_rejected"]
            and result["spawn_exit"] == 0
            and result["spawn_stdout"] == "remote-ok"
            and result["spawn_argv_ok"]
            and result["worktrees_exit"] == 0
            and result["worktrees_stdout"] == "remote-ok"
            and result["worktrees_argv_ok"]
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
