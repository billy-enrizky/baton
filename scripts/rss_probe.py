#!/usr/bin/env python3
"""Measure the TUI's owned memory at idle, under load, and after quit.

A terminal app that leaks or grows without bound is a correctness problem for a
user who leaves it open all day. The probe drives the real binary through a
PTY, samples RssAnon on Linux and phys_footprint on macOS, and fails above a
recorded baseline. Shared library pages are excluded because their residency
moves with the host image rather than the app.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import platform
import pty
import select
import signal
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path

SAMPLE_INTERVAL_S = 0.05

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\\n")
    sys.stdout.flush()


for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "thread/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-rss", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-rss", "status": "inProgress"}}})
        for index in range(30):
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-rss",
                    "turnId": "turn-rss",
                    "itemId": "msg-rss",
                    "delta": "chunk %d " % index,
                },
            })
            time.sleep(0.05)
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-rss",
                "turn": {
                    "id": "turn-rss",
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "msg-rss", "text": "stream done"}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


FAKE_OPENCODE = '''#!/usr/bin/env python3
import sys
sys.exit(1)
'''


def set_size(fd: int, width: int, height: int) -> None:
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0))


def rss_metric() -> str:
    """The metric that tracks memory the app owns, not shared library pages."""
    if sys.platform.startswith("linux"):
        return "RssAnon"
    if sys.platform == "darwin":
        return "phys_footprint"
    return "ps_rss"


def rss_anon_kb(status: str) -> int | None:
    for line in status.splitlines():
        if line.startswith("RssAnon:"):
            parts = line.split()
            if len(parts) >= 2 and parts[1].isdigit():
                return int(parts[1])
    return None


def rss_limit_mb(baseline_mb: float, tolerance: float, floor_mb: float) -> float:
    # Page-level noise can push a value a few KB past a percentage edge. The
    # floor keeps that noise from turning a knife-edge baseline red without
    # hiding a real regression, which is far larger than 64 KiB.
    return baseline_mb * (1.0 + tolerance) + floor_mb


def isolated_env(
    home: Path,
    harness_dir: Path,
    base: dict[str, str] | None = None,
) -> dict[str, str]:
    env = dict(os.environ if base is None else base)
    env.pop("BATON_TEST_NO_AUTO_IMPORT", None)
    env["HOME"] = str(home)
    env["BATON_HOME"] = str(home)
    env["XDG_CONFIG_HOME"] = str(home / ".config")
    env["XDG_DATA_HOME"] = str(home / ".local" / "share")
    env["CODEX_HOME"] = str(home / ".codex")
    env["CLAUDE_CONFIG_DIR"] = str(home / ".claude")
    env["OPENCLAUDE_CONFIG_DIR"] = str(home / ".openclaude")
    env["CURSOR_HOME"] = str(home / ".cursor")
    env["GROK_HOME"] = str(home / ".grok")
    env["GEMINI_HOME"] = str(home / ".gemini")
    env["HERMES_HOME"] = str(home / ".hermes")
    env["DSH_HOME"] = str(home / ".dsh")
    env["QWEN_CONFIG_DIR"] = str(home / ".qwen")
    env["BATON_OPENCODE_BIN"] = str(harness_dir / "opencode")
    env["PATH"] = f"{harness_dir}:{env.get('PATH', '')}"
    env["TERM"] = "xterm-256color"
    return env


_LIBPROC = None


def phys_footprint_kb(pid: int) -> int | None:
    global _LIBPROC
    import ctypes

    if _LIBPROC is None:
        libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        libproc.proc_pid_rusage.argtypes = [
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_void_p,
        ]
        libproc.proc_pid_rusage.restype = ctypes.c_int
        _LIBPROC = libproc
    buffer = ctypes.create_string_buffer(4096)
    if _LIBPROC.proc_pid_rusage(pid, 6, buffer) != 0:
        return None
    # rusage_info_v6: 16-byte uuid, seven u64 fields, then ri_phys_footprint.
    return int.from_bytes(buffer.raw[72:80], "little") // 1024


def rss_kb(pid: int) -> int | None:
    """Memory the process owns, in KiB.

    Linux reports RssAnon and macOS reports phys_footprint. Both exclude shared
    library and page-cache residency, which moves with the host image and made
    the ps RSS budget flaky. Other platforms fall back to ps.
    """
    if sys.platform.startswith("linux"):
        try:
            status = Path(f"/proc/{pid}/status").read_text()
        except OSError:
            return None
        return rss_anon_kb(status)
    if sys.platform == "darwin":
        value = phys_footprint_kb(pid)
        if value is not None:
            return value

    import subprocess

    result = subprocess.run(
        ["ps", "-o", "rss=", "-p", str(pid)],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0 or not result.stdout.strip():
        return None
    try:
        return int(result.stdout.strip().split()[0])
    except ValueError:
        return None


def reap(pid: int, timeout_s: float) -> int | None:
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            waited, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return 0
        if waited == pid:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.02)
    os.kill(pid, signal.SIGKILL)
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=34)
    parser.add_argument("--ready", default="Ask anything")
    parser.add_argument("--warmup", type=float, default=3.0)
    parser.add_argument("--timeout", type=float, default=10.0)
    parser.add_argument("--baseline", type=Path, help="record these numbers here")
    parser.add_argument("--check", type=Path, help="baseline to compare against")
    parser.add_argument("--tolerance", type=float, default=0.10)
    parser.add_argument(
        "--floor-mb",
        type=float,
        default=0.0625,
        help="absolute slack above the percentage limit, for page noise",
    )
    parser.add_argument("--force", action="store_true")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        status = "Name:\tbaton\nRssAnon:\t   12345 kB\n"
        assert rss_anon_kb(status) == 12345
        assert rss_anon_kb("VmRSS:\t   999 kB\n") is None
        assert rss_anon_kb("RssAnon:\tnot-a-number\n") is None
        assert rss_limit_mb(5.18359375, 0.10, 0.0625) > 5.70703125
        assert rss_limit_mb(5.0, 0.10, 0.0625) < 6.0
        home = Path("/tmp/baton-rss-home")
        harness = Path("/tmp/baton-rss-bin")
        env = isolated_env(
            home,
            harness,
            {"HOME": "/real", "PATH": "/usr/bin", "BATON_TEST_NO_AUTO_IMPORT": "1"},
        )
        assert env["HOME"] == str(home)
        assert env["BATON_HOME"] == str(home)
        assert env["CODEX_HOME"] == str(home / ".codex")
        assert env["CLAUDE_CONFIG_DIR"] == str(home / ".claude")
        assert env["BATON_OPENCODE_BIN"] == str(harness / "opencode")
        assert env["PATH"] == f"{harness}:/usr/bin"
        assert "BATON_TEST_NO_AUTO_IMPORT" not in env
        print("rss metric self-test passed")
        return 0

    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2

    home = tempfile.mkdtemp(prefix="baton-rss-home-")
    workdir = tempfile.mkdtemp(prefix="baton-rss-cwd-")
    harness_dir = Path(workdir) / "bin"
    harness_dir.mkdir()
    fake_codex = harness_dir / "codex"
    fake_codex.write_text(FAKE_CODEX)
    fake_codex.chmod(0o755)
    fake_opencode = harness_dir / "opencode"
    fake_opencode.write_text(FAKE_OPENCODE)
    fake_opencode.chmod(0o755)
    Path(home, "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    child_env = isolated_env(Path(home), harness_dir)
    pid, master = pty.fork()
    if pid == 0:
        os.chdir(workdir)
        os.execvpe(str(binary), [str(binary)], child_env)

    set_size(master, args.width, args.height)
    idle_samples: list[int] = []
    load_samples: list[int] = []
    provider_samples: list[int] = []
    transcript = bytearray()

    def pump(seconds: float) -> None:
        deadline = time.perf_counter() + seconds
        while time.perf_counter() < deadline:
            ready, _, _ = select.select([master], [], [], SAMPLE_INTERVAL_S)
            if ready:
                try:
                    transcript.extend(os.read(master, 65536))
                except OSError:
                    return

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
        pump(args.warmup)

        for _ in range(20):
            value = rss_kb(pid)
            if value is not None:
                idle_samples.append(value)
            pump(0.05)

        # Exercise the render-heavy paths: the slash list, a thread switch picker,
        # and typing, without a provider turn.
        for keystrokes in (b"/", b"\x1b", b"the quick brown fox", b"\x03"):
            os.write(master, keystrokes)
            for _ in range(20):
                value = rss_kb(pid)
                if value is not None:
                    load_samples.append(value)
                pump(0.05)

        # A provider turn through a fake Codex app server. The fake streams
        # deltas for about 1.5 seconds so the parent can sample during the turn.
        os.write(master, b"memory test\r")
        for _ in range(40):
            value = rss_kb(pid)
            if value is not None:
                provider_samples.append(value)
            pump(SAMPLE_INTERVAL_S)
        if b"chunk 0" not in transcript:
            print("the provider turn did not stream", file=sys.stderr)
            return 1

        # Two control-c presses exit; the third write can hit EIO once the tty
        # closes, which is an exit, not a failure.
        for _ in range(3):
            try:
                os.write(master, b"\x03")
            except OSError:
                break
            pump(0.3)
        exit_code = reap(pid, 10)
    finally:
        try:
            os.close(master)
        except OSError:
            pass

    if not idle_samples:
        print("no RSS samples collected", file=sys.stderr)
        return 1
    result = {
        "machine": f"{platform.system()}-{platform.machine()}",
        "metric": rss_metric(),
        "binary": str(args.binary),
        "idle_mb": max(idle_samples) / 1024.0,
        "load_peak_mb": max(load_samples or idle_samples) / 1024.0,
        "provider_peak_mb": max(provider_samples or idle_samples) / 1024.0,
        "exit_code": exit_code,
    }
    print(
        json.dumps(result, indent=2)
        if args.json
        else (
            f"rss: idle {result['idle_mb']:.1f} MB, load peak "
            f"{result['load_peak_mb']:.1f} MB, provider peak "
            f"{result['provider_peak_mb']:.1f} MB"
        )
    )
    if exit_code != 0:
        return 1
    if args.baseline:
        args.baseline.write_text(json.dumps(result, indent=2) + "\n")
        print(f"wrote {args.baseline}", file=sys.stderr)
    if args.check:
        baseline = json.loads(args.check.read_text())
        if baseline.get("metric") != result["metric"]:
            print(
                f"baseline metric {baseline.get('metric')!r} does not match {result['metric']!r}; record a new baseline with --baseline",
                file=sys.stderr,
            )
            return 2
        if baseline["machine"] != result["machine"] and not args.force:
            print(
                f"baseline is from {baseline['machine']}, this host is {result['machine']}; pass --force",
                file=sys.stderr,
            )
            return 2
        failures = []
        for key in ("idle_mb", "load_peak_mb", "provider_peak_mb"):
            limit = rss_limit_mb(baseline[key], args.tolerance, args.floor_mb)
            if result[key] > limit:
                failures.append(f"{key} {result[key]:.1f} MB > {limit:.1f} MB ({baseline[key]:.1f} baseline)")
        for failure in failures:
            print(f"regression: {failure}", file=sys.stderr)
        return 1 if failures else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
