#!/usr/bin/env python3
"""Measure the CLI provider-turn path with a fake Codex app server.

The fake emits one delta every 50 ms, so the difference between the first and
last delta is the provider's schedule. The probe records process start to the
first delta, to the last delta, and to exit, then fails above the recorded
baseline or the absolute budget.
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import select
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FAKE_CODEX = '''#!/usr/bin/env python3
import json
import os
import sys
import time

started = time.time()
timing_path = os.environ.get("BATON_TURN_TIMING_FILE")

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "native-latency", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": [], "nextCursor": None}})
    elif method == "turn/start":
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": "turn-latency", "status": "inProgress"}}})
        first_delta = None
        last_delta = None
        for index in range(30):
            now = time.time()
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {
                    "threadId": "native-latency",
                    "turnId": "turn-latency",
                    "itemId": "msg-latency",
                    "delta": "chunk %d " % index,
                },
            })
            if first_delta is None:
                first_delta = now
            last_delta = now
            time.sleep(0.05)
        if timing_path:
            with open(timing_path, "w") as handle:
                json.dump({
                    "started": started,
                    "first_delta": first_delta,
                    "last_delta": last_delta,
                }, handle)
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "native-latency",
                "turn": {
                    "id": "turn-latency",
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "msg-latency", "text": "latency done"}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
'''


def write_fake(directory: Path) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / "codex"
    path.write_text(FAKE_CODEX)
    path.chmod(0o755)
    return path


def read_turn(binary: Path, cwd: Path, env: dict[str, str], timeout: float) -> dict:
    timing_file = env.get("BATON_TURN_TIMING_FILE")
    if timing_file:
        Path(timing_file).unlink(missing_ok=True)
    started = time.perf_counter()
    started_wall = time.time()
    process = subprocess.Popen(
        [str(binary), "-C", str(cwd), "exec", "latency probe"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env=env,
        bufsize=0,
    )
    assert process.stdout is not None
    fd = process.stdout.fileno()
    seen = ""
    first = None
    first_wall = None
    last = None
    deadline = started + timeout
    try:
        while time.perf_counter() < deadline:
            ready, _, _ = select.select([fd], [], [], 0.01)
            if ready:
                chunk = os.read(fd, 65536)
                if chunk:
                    seen += chunk.decode("utf-8", "replace")
                    now = time.perf_counter()
                    if first is None and "chunk 0 " in seen:
                        first = now
                        first_wall = time.time()
                    if last is None and "chunk 29 " in seen:
                        last = now
                else:
                    break
            if process.poll() is not None:
                break
        else:
            process.kill()
        process.wait(timeout=5)
    finally:
        if process.stdout is not None:
            process.stdout.close()
    ended = time.perf_counter()
    if process.returncode != 0:
        raise RuntimeError(f"baton exec exited {process.returncode}")
    if first is None or last is None:
        raise RuntimeError("the fake turn did not stream both markers")
    if not timing_file or not Path(timing_file).is_file():
        raise RuntimeError("the fake turn did not write its timing file")
    timings = json.loads(Path(timing_file).read_text())
    return {
        "first_chunk_ms": (first - started) * 1000.0,
        "last_chunk_ms": (last - started) * 1000.0,
        "process_ms": (ended - started) * 1000.0,
        "provider_start_ms": (timings["started"] - started_wall) * 1000.0,
        "handshake_ms": (timings["first_delta"] - timings["started"]) * 1000.0,
        "forward_ms": (first_wall - timings["first_delta"]) * 1000.0,
    }


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, round((len(ordered) - 1) * fraction)))
    return ordered[index]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=Path("target/debug/baton"))
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--warmup-runs", type=int, default=2)
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--baseline", type=Path, help="record these numbers here")
    parser.add_argument("--check", type=Path, help="baseline to compare against")
    parser.add_argument("--tolerance", type=float, default=0.20)
    parser.add_argument("--budget-first-chunk-ms", type=float, default=1000.0)
    parser.add_argument("--budget-first-chunk-p95-ms", type=float, default=1500.0)
    parser.add_argument("--budget-process-ms", type=float, default=5000.0)
    parser.add_argument("--force", action="store_true")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    binary = args.binary.resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    root = Path(tempfile.mkdtemp(prefix="baton-turn-latency-"))
    home = root / "home"
    workdir = root / "work"
    bin_dir = root / "bin"
    home.mkdir(parents=True)
    workdir.mkdir(parents=True)
    write_fake(bin_dir)
    (home / "config.json").write_text(
        json.dumps({"defaultProvider": "codex", "defaultMode": "single"}) + "\n"
    )
    env = os.environ.copy()
    env["BATON_HOME"] = str(home)
    env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
    env["NO_COLOR"] = "1"
    env["TERM"] = "dumb"
    env["BATON_TURN_TIMING_FILE"] = str(root / "turn-timings.json")
    try:
        for _ in range(args.warmup_runs):
            read_turn(binary, workdir, env, args.timeout)
        samples = [read_turn(binary, workdir, env, args.timeout) for _ in range(args.runs)]
    finally:
        shutil.rmtree(root, ignore_errors=True)

    firsts = [sample["first_chunk_ms"] for sample in samples]
    lasts = [sample["last_chunk_ms"] for sample in samples]
    processes = [sample["process_ms"] for sample in samples]
    provider_starts = [sample["provider_start_ms"] for sample in samples]
    handshakes = [sample["handshake_ms"] for sample in samples]
    forwards = [sample["forward_ms"] for sample in samples]
    result = {
        "machine": f"{platform.system()}-{platform.machine()}",
        "binary": str(args.binary),
        "runs": args.runs,
        "warmup_runs": args.warmup_runs,
        "first_chunk_ms": statistics.median(firsts),
        "first_chunk_min_ms": min(firsts),
        "first_chunk_p95_ms": percentile(firsts, 0.95),
        "last_chunk_ms": statistics.median(lasts),
        "last_chunk_min_ms": min(lasts),
        "process_ms": statistics.median(processes),
        "process_min_ms": min(processes),
        "provider_start_ms": statistics.median(provider_starts),
        "handshake_ms": statistics.median(handshakes),
        "forward_ms": statistics.median(forwards),
        "samples_ms": samples,
        "exit_code": 0,
    }
    print(
        json.dumps(result, indent=2)
        if args.json
        else (
            f"turn latency: first {result['first_chunk_ms']:.1f} ms p50, "
            f"{result['first_chunk_p95_ms']:.1f} ms p95; "
            f"last {result['last_chunk_ms']:.1f} ms; "
            f"process {result['process_ms']:.1f} ms"
        )
    )
    if args.baseline:
        args.baseline.write_text(json.dumps(result, indent=2) + "\n")
        print(f"wrote {args.baseline}", file=sys.stderr)
    failures = []
    if result["first_chunk_ms"] > args.budget_first_chunk_ms:
        failures.append(
            f"first chunk {result['first_chunk_ms']:.1f} ms > {args.budget_first_chunk_ms:.1f} ms budget"
        )
    if result["first_chunk_p95_ms"] > args.budget_first_chunk_p95_ms:
        failures.append(
            f"first chunk p95 {result['first_chunk_p95_ms']:.1f} ms > "
            f"{args.budget_first_chunk_p95_ms:.1f} ms budget"
        )
    if result["process_ms"] > args.budget_process_ms:
        failures.append(
            f"process {result['process_ms']:.1f} ms > {args.budget_process_ms:.1f} ms budget"
        )
    if args.check:
        baseline = json.loads(args.check.read_text())
        if baseline["machine"] != result["machine"] and not args.force:
            print(
                f"baseline is from {baseline['machine']}, this host is {result['machine']}; pass --force",
                file=sys.stderr,
            )
            return 2
        for key in (
            "first_chunk_min_ms",
            "first_chunk_ms",
            "last_chunk_min_ms",
            "process_ms",
            "process_min_ms",
        ):
            limit = baseline[key] * (1.0 + args.tolerance)
            if result[key] > limit:
                failures.append(
                    f"{key} {result[key]:.1f} ms > {limit:.1f} ms ({baseline[key]:.1f} ms baseline)"
                )
    for failure in failures:
        print(f"regression: {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
