#!/usr/bin/env python3
"""Live MCP stdio probe for starting one orchestration run.

Uses a throwaway BATON_HOME and CODEX_HOME, a one-task plan, and a real Codex
worker through CODEX_ICA_API_KEY. Missing provider or credential is reported as
blocked unless --require-live is passed.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


class Rpc:
    def __init__(self, process: subprocess.Popen):
        self.process = process
        self.next_id = 0

    def call(self, method: str, params=None, timeout: float = 30.0) -> dict:
        self.next_id += 1
        frame = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            frame["params"] = params
        self.process.stdin.write(json.dumps(frame) + "\n")
        self.process.stdin.flush()
        result: dict[str, dict] = {}

        def read() -> None:
            line = self.process.stdout.readline()
            if not line:
                raise RuntimeError(f"baton mcp closed before answering {method}")
            result["response"] = json.loads(line)

        thread = threading.Thread(target=read, daemon=True)
        thread.start()
        thread.join(timeout)
        if thread.is_alive():
            self.process.kill()
            raise RuntimeError(f"baton mcp timed out answering {method}")
        response = result.get("response", {})
        if response.get("id") != self.next_id:
            raise RuntimeError(f"response id mismatch for {method}: {response}")
        return response

    def tool(self, name: str, arguments: dict, timeout: float = 300.0) -> tuple[bool, dict]:
        response = self.call(
            "tools/call",
            {"name": name, "arguments": arguments},
            timeout=timeout,
        )
        if "error" in response:
            raise RuntimeError(f"tool {name} returned a protocol error: {response['error']}")
        result = response["result"]
        text = result["content"][0]["text"]
        return bool(result.get("isError")), json.loads(text)


def run_command(
    args: list[str],
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    timeout: float = 30.0,
) -> subprocess.CompletedProcess:
    return subprocess.run(
        args,
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--key-env", default="CODEX_ICA_API_KEY")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--require-live", action="store_true")
    parser.add_argument(
        "--async",
        dest="asynchronous",
        action="store_true",
        help="Start with async=true, stop the MCP server, then wait for the detached run",
    )
    args = parser.parse_args()

    binary = str(Path(args.binary).resolve())
    if not Path(binary).is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 2
    if shutil.which("codex") is None:
        return blocked(args, "codex is not installed")
    key = os.environ.get(args.key_env)
    if not key:
        return blocked(args, f"{args.key_env} is not set")

    evidence = Path(args.evidence_dir) / f"mcp-orchestration-start-{int(time.time())}"
    evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="baton-mcp-start-") as root:
        root_path = Path(root)
        home = root_path / "home"
        repo = root_path / "repo"
        codex_home = root_path / "codex"
        home.mkdir()
        repo.mkdir()
        codex_home.mkdir()
        (home / "roles.json").write_text('{"review":false}\n')
        (codex_home / "config.toml").write_text(
            "\n".join(
                [
                    'model = "rits/deepseek-ai/DeepSeek-V4.1-Flash-1017"',
                    'model_provider = "ica"',
                    'approval_policy = "never"',
                    'sandbox_mode = "workspace-write"',
                    "check_for_update_on_startup = false",
                    "",
                    "[model_providers.ica]",
                    'name = "ICA"',
                    'wire_api = "responses"',
                    'base_url = "https://api.servicesessentials.ibm.com/v1"',
                    'query_params = { api-version = "2025-03-01-preview" }',
                    f'env_key = "{args.key_env}"',
                    "request_max_retries = 1",
                    "stream_max_retries = 1",
                    "stream_idle_timeout_ms = 300000",
                    "",
                ]
            )
        )
        plan = {
            "summary": "one worker",
            "tasks": [
                {
                    "id": "pwd",
                    "title": "pwd check",
                    "provider": "codex",
                    "model": "rits/deepseek-ai/DeepSeek-V4.1-Flash-1017",
                    "dependsOn": [],
                    "prompt": "Run pwd and reply with the exact output. Do not modify files.",
                }
            ],
        }
        (repo / "plan.json").write_text(json.dumps(plan, indent=2) + "\n")
        (repo / "README.md").write_text("# probe\n")
        run_command(["git", "init", "-q", "-b", "main"], cwd=repo)
        run_command(["git", "config", "user.email", "probe@example.com"], cwd=repo)
        run_command(["git", "config", "user.name", "probe"], cwd=repo)
        run_command(["git", "config", "commit.gpgsign", "false"], cwd=repo)
        run_command(["git", "add", "."], cwd=repo)
        run_command(["git", "commit", "-q", "-m", "init"], cwd=repo)

        env = os.environ.copy()
        env.update(
            {
                "BATON_HOME": str(home),
                "CODEX_HOME": str(codex_home),
                args.key_env: key,
            }
        )
        process = subprocess.Popen(
            [binary, "mcp"],
            cwd=repo,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        rpc = Rpc(process)
        server_stopped = False
        async_pid = None
        settled = False
        start_return_ms = None
        try:
            rpc.call("initialize", {"protocolVersion": "2025-06-18"})
            tools = rpc.call("tools/list")["result"]["tools"]
            names = [tool["name"] for tool in tools]
            if "baton_orchestration_start" not in names:
                raise RuntimeError("baton_orchestration_start is missing from tools/list")
            start_arguments = {
                "goal": "Run pwd in the worker",
                "plan_file": "plan.json",
                "confirm": True,
                "timeout_seconds": 240,
            }
            if args.asynchronous:
                start_arguments["async"] = True
            started = time.monotonic()
            error, value = rpc.tool(
                "baton_orchestration_start",
                start_arguments,
                timeout=30 if args.asynchronous else 300,
            )
            start_return_ms = round((time.monotonic() - started) * 1000)
            if error:
                raise RuntimeError(f"baton_orchestration_start failed: {value}")
            refusal_error, refusal_value = rpc.tool(
                "baton_orchestration_start",
                {"goal": "must not start", "confirm": False},
            )
            if args.asynchronous:
                if value.get("async") is not True or value.get("status") != "starting":
                    raise RuntimeError(f"async start did not return a starting run: {value}")
                if value.get("report") is not None:
                    raise RuntimeError(f"async start returned a report: {value}")
                run_id = value.get("run_id")
                if not isinstance(run_id, str) or not run_id:
                    raise RuntimeError(f"async start returned no run id: {value}")
                pid = value.get("pid")
                async_pid = pid if isinstance(pid, int) else None
                # Stop the server before waiting. A detached child keeps the
                # run alive; the store is the only authority.
                if process.stdin and not process.stdin.closed:
                    process.stdin.close()
                process.wait(timeout=20)
                server_stopped = True
                waited = run_command(
                    [
                        binary,
                        "runs",
                        "wait",
                        run_id,
                        "--timeout-seconds",
                        "180",
                        "--json",
                    ],
                    env=env,
                    timeout=200,
                )
                try:
                    report = json.loads(waited.stdout)
                except json.JSONDecodeError as error_text:
                    raise RuntimeError(
                        f"runs wait did not return JSON: {error_text}: {waited.stderr}"
                    ) from error_text
                if waited.returncode != 0 or report.get("timed_out"):
                    raise RuntimeError(
                        f"detached run did not settle: rc={waited.returncode} {report}"
                    )
                settled = True
            else:
                report = value.get("report") or {}
            task = (report.get("tasks") or [{}])[0]
            worktree = ((task.get("worktree") or {}).get("path")) or ""
            text = task.get("text") or ""
            audit = run_command([binary, "audit", "list", "--json"], env=env)
            audit_json = json.loads(audit.stdout) if audit.returncode == 0 else {}
            audit_rows = audit_json.get("events", [])
            runs = run_command([binary, "orchestrate", "--list", "--json"], env=env)
            runs_json = json.loads(runs.stdout) if runs.returncode == 0 else {}
            ps = run_command([binary, "ps", "--json"], env=env)
            ps_json = json.loads(ps.stdout) if ps.returncode == 0 else {}
            common = (
                    value.get("started_by") == "mcp"
                    and bool(value.get("audit_request_id"))
                    and report.get("status") == "completed"
                    and len(report.get("tasks") or []) == 1
                    and task.get("model") == "rits/deepseek-ai/DeepSeek-V4.1-Flash-1017"
                    and bool(text)
                    and bool(worktree)
                    and worktree in text
                    and any(
                        row.get("action") == "orchestration.start_request"
                        and row.get("actor") == "mcp_stdio"
                        and row.get("result") == "accepted"
                        and row.get("target") == value.get("audit_request_id")
                        for row in audit_rows
                    )
                    and any(
                        row.get("action") == "orchestration.start"
                        and row.get("target") == report.get("run_id")
                        and row.get("actor") == "local_cli"
                        for row in audit_rows
                    )
                    and any(
                        row.get("action") == "orchestration.settle"
                        and row.get("target") == report.get("run_id")
                        and row.get("actor") == "local_cli"
                        for row in audit_rows
                    )
                    and refusal_error
                    and refusal_value.get("error")
                    == "confirm must be true to start orchestration"
                    and len(runs_json.get("runs") or []) == 1
                    and ps_json.get("processes") == []
            )
            if args.asynchronous:
                common = (
                    common
                    and value.get("async") is True
                    and value.get("status") == "starting"
                    and start_return_ms < 5_000
                    and server_stopped
                    and report.get("run_id") == run_id
                )
            summary = {
                "passed": common,
                "async": args.asynchronous,
                "start_return_ms": start_return_ms,
                "server_stopped_before_wait": server_stopped,
                "started_by": value.get("started_by"),
                "audit_request_id": value.get("audit_request_id"),
                "validation_refusal_error": refusal_value.get("error"),
                "run_id": report.get("run_id"),
                "status": report.get("status"),
                "task_model": task.get("model"),
                "task_text": text,
                "worktree": worktree,
                "audit_actions": [row.get("action") for row in audit_rows],
                "run_count": len(runs_json.get("runs") or []),
                "processes": ps_json.get("processes"),
                "evidence": str(evidence),
            }
        finally:
            if args.asynchronous and async_pid and not settled:
                # The probe is about to remove its temporary home and
                # worktrees. Stop the detached child it started first.
                try:
                    os.kill(async_pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                else:
                    time.sleep(0.5)
                    try:
                        os.kill(async_pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
            if process.poll() is None:
                try:
                    if process.stdin and not process.stdin.closed:
                        process.stdin.close()
                except (BrokenPipeError, OSError):
                    pass
                try:
                    process.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
        (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary, indent=2))
        return 0 if summary["passed"] else 1


def blocked(args: argparse.Namespace, reason: str) -> int:
    print(json.dumps({"passed": False, "blocked": reason, "require_live": args.require_live}, indent=2))
    return 1 if args.require_live else 0


if __name__ == "__main__":
    sys.exit(main())
