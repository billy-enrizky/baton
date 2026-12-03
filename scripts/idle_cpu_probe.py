#!/usr/bin/env python3
"""Measure idle CPU in the real TUI through a PTY.

An agent terminal should sleep when nothing changes. The probe starts Baton with
an isolated home and a fake Codex binary, waits for the composer, discards the
startup output, and samples process CPU over consecutive idle windows. It fails
when the worst window exceeds the absolute budget or the recorded baseline.
"""

import argparse
import fcntl
import json
import os
import platform
import pty
import select
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

FAKE_CODEX = '''#!/usr/bin/env python3
print("codex 0.0.0")
'''


def set_size(fd: int, width: int, height: int) -> None:
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))


def live_descendants(pid: int) -> int | None:
    """Count live descendants, so a quiet run proves the pane child is running."""
    result = subprocess.run(
        ["ps", "-axo", "pid=,ppid="],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        return None
    children: dict[int, list[int]] = {}
    for line in result.stdout.splitlines():
        parts = line.split()
        if len(parts) != 2:
            continue
        try:
            child, parent = int(parts[0]), int(parts[1])
        except ValueError:
            continue
        children.setdefault(parent, []).append(child)
    stack = list(children.get(pid, []))
    seen: set[int] = set()
    while stack:
        child = stack.pop()
        if child in seen:
            continue
        seen.add(child)
        stack.extend(children.get(child, []))
    return len(seen)


def cpu_seconds(pid: int) -> float | None:
    """Cumulative CPU seconds for one exact PID, from ps."""
    result = subprocess.run(
        ["ps", "-o", "time=", "-p", str(pid)],
        capture_output=True,
        text=True,
        check=False,
    )
    raw = result.stdout.strip()
    if result.returncode != 0 or not raw:
        return None
    parts = raw.split(":")
    try:
        seconds = float(parts[-1])
        minutes = int(parts[-2]) if len(parts) >= 2 else 0
        hours = int(parts[-3]) if len(parts) >= 3 else 0
    except ValueError:
        return None
    return hours * 3600 + minutes * 60 + seconds


def wait_for_text(fd: int, needle: str, timeout_s: float) -> bool:
    deadline = time.time() + timeout_s
    seen = b""
    while time.time() < deadline:
        ready, _, _ = select.select([fd], [], [], 0.1)
        if not ready:
            continue
        try:
            chunk = os.read(fd, 65536)
        except OSError:
            return False
        if not chunk:
            return False
        seen += chunk
        if needle.encode() in seen:
            return True
    return False


def pump(fd: int, seconds: float) -> None:
    deadline = time.perf_counter() + seconds
    while time.perf_counter() < deadline:
        ready, _, _ = select.select([fd], [], [], 0.05)
        if not ready:
            continue
        try:
            os.read(fd, 65536)
        except OSError:
            return


def reap(pid: int, timeout_s: float) -> int:
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            waited, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return 0
        if waited == pid:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.02)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return 0
    for _ in range(100):
        try:
            waited, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return 0
        if waited == pid:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.02)
    return -9


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/baton"))
    parser.add_argument("--windows", type=int, default=5)
    parser.add_argument("--window-seconds", type=float, default=2.0)
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--ready", default="Ask anything")
    parser.add_argument(
        "--terminal-command",
        help="open `/term <value>` before measuring and close it with ctrl+g",
    )
    parser.add_argument("--warmup", type=float, default=2.0)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--baseline", type=Path, help="record these numbers here")
    parser.add_argument("--check", type=Path, help="baseline to compare against")
    parser.add_argument("--tolerance", type=float, default=0.50)
    parser.add_argument(
        "--budget-percent",
        type=float,
        default=None,
        help="absolute worst-window ceiling; overrides the baseline when set",
    )
    parser.add_argument("--force", action="store_true")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    binary = args.binary.resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    if args.windows < 1 or args.window_seconds <= 0:
        print("windows and window-seconds must be positive", file=sys.stderr)
        return 2
    baseline = json.loads(args.check.read_text()) if args.check else None
    if baseline is not None and baseline.get("terminal_command") != args.terminal_command:
        print(
            f"baseline workload is terminal_command {baseline.get('terminal_command')!r}, "
            f"this run uses {args.terminal_command!r}",
            file=sys.stderr,
        )
        return 2

    home = tempfile.mkdtemp(prefix="baton-idle-cpu-home-")
    workdir = tempfile.mkdtemp(prefix="baton-idle-cpu-cwd-")
    harness_dir = Path(workdir) / "bin"
    harness_dir.mkdir()
    fake_codex = harness_dir / "codex"
    fake_codex.write_text(FAKE_CODEX)
    fake_codex.chmod(0o755)
    Path(home, "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        env = os.environ.copy()
        env["BATON_HOME"] = home
        env["PATH"] = f"{harness_dir}:{env.get('PATH', '')}"
        env["TERM"] = "xterm-256color"
        os.execvpe(str(binary), [str(binary)], env)

    set_size(master, args.width, args.height)
    windows: list[float] = []
    reaped = False
    try:
        deadline = time.time() + args.timeout
        seen = b""
        while time.time() < deadline:
            ready, _, _ = select.select([master], [], [], 0.1)
            if ready:
                seen += os.read(master, 65536)
                if args.ready.encode() in seen:
                    break
        else:
            print("TUI did not show the composer", file=sys.stderr)
            return 1
        if args.terminal_command:
            # The composer paints before crossterm finishes entering raw mode.
            pump(master, max(args.warmup, 3.0))
            baseline_children = live_descendants(pid)
            if baseline_children is None:
                print("could not inspect the process tree", file=sys.stderr)
                return 1
            os.write(master, f"/term {args.terminal_command}\r".encode())
            if not wait_for_text(master, "ctrl+g close", args.timeout):
                print("TUI did not open the terminal pane", file=sys.stderr)
                return 1
            observed = live_descendants(pid)
            if observed is None or observed <= baseline_children:
                print("terminal child is not running before sampling", file=sys.stderr)
                return 1
        pump(master, args.warmup)

        for _ in range(args.windows):
            before = cpu_seconds(pid)
            started = time.perf_counter()
            pump(master, args.window_seconds)
            elapsed = time.perf_counter() - started
            after = cpu_seconds(pid)
            if before is None or after is None:
                print("could not read process CPU time", file=sys.stderr)
                return 1
            windows.append(max(0.0, (after - before) / elapsed * 100.0))

        if args.terminal_command:
            observed = live_descendants(pid)
            if observed is None or observed <= baseline_children:
                print("terminal child exited during sampling", file=sys.stderr)
                return 1
            try:
                os.write(master, b"\x07")
            except OSError:
                pass
            pump(master, 0.3)
        # The TUI exits on the second Ctrl-C when no turn is running. A third
        # press can land after raw mode is restored and turn into SIGINT during
        # shutdown, so stop at two and let reap report the real exit.
        for _ in range(2):
            try:
                os.write(master, b"\x03")
            except OSError:
                break
            pump(master, 0.3)
        exit_code = reap(pid, 10)
        reaped = True
    finally:
        try:
            os.close(master)
        except OSError:
            pass
        if not reaped:
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            reap(pid, 2)
        shutil.rmtree(home, ignore_errors=True)
        shutil.rmtree(workdir, ignore_errors=True)

    if exit_code != 0:
        print(f"TUI exited with {exit_code}", file=sys.stderr)
        return 1
    ordered = sorted(windows)
    budget = (
        args.budget_percent
        if args.budget_percent is not None
        else (
            baseline.get("budget_percent", 1.0)
            if baseline is not None
            else 1.0
        )
    )
    result = {
        "machine": f"{platform.system()}-{platform.machine()}",
        "binary": str(args.binary),
        "windows": args.windows,
        "window_seconds": args.window_seconds,
        "terminal_command": args.terminal_command,
        "budget_percent": budget,
        "idle_cpu_p50_percent": statistics.median(windows),
        "idle_cpu_max_percent": ordered[-1],
        "samples_percent": [round(value, 3) for value in windows],
        "exit_code": exit_code,
    }
    print(
        json.dumps(result, indent=2)
        if args.json
        else (
            f"idle cpu: p50 {result['idle_cpu_p50_percent']:.2f}%, "
            f"max {result['idle_cpu_max_percent']:.2f}%"
        )
    )
    if args.baseline:
        args.baseline.write_text(json.dumps(result, indent=2) + "\n")
        print(f"wrote {args.baseline}", file=sys.stderr)
    if args.check:
        if baseline["machine"] != result["machine"] and not args.force:
            print(
                f"baseline is from {baseline['machine']}, this host is {result['machine']}; pass --force",
                file=sys.stderr,
            )
            return 2
        baseline_max = baseline["idle_cpu_max_percent"]
        measured = result["idle_cpu_max_percent"]
        failures = []
        if measured > budget:
            failures.append(f"idle cpu max {measured:.2f}% > {budget:.2f}% budget")
        if baseline_max > 0.0 and measured > baseline_max * (1.0 + args.tolerance):
            failures.append(
                f"idle cpu max {measured:.2f}% > "
                f"{baseline_max * (1.0 + args.tolerance):.2f}% "
                f"({baseline_max:.2f}% baseline)"
            )
        for failure in failures:
            print(f"regression: {failure}", file=sys.stderr)
        if failures:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
