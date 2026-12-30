#!/usr/bin/env python3
"""Prove a turn with no provider-reported cost is priced from the cached rate table."""

from __future__ import annotations

import argparse
import json
import os
import pty
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from tui_probe import (  # noqa: E402
    Screen,
    binary_identity,
    pump,
    reap,
    set_size,
    wait_for,
    walk_switch_flow,
)

FAKE_CODEX = r"""#!/usr/bin/env python3
import json
import sys

def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)

thread = "priced-thread"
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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": thread, "path": None}}})
    elif method == "turn/start":
        turn = "priced-turn"
        send({"jsonrpc": "2.0", "id": request_id, "result": {"turn": {"id": turn, "status": "inProgress"}}})
        send({
            "jsonrpc": "2.0",
            "method": "thread/tokenUsage/updated",
            "params": {
                "threadId": thread,
                "turnId": turn,
                "tokenUsage": {
                    "last": {"inputTokens": 6000, "cachedInputTokens": 5000, "cacheWriteInputTokens": 0, "outputTokens": 300, "totalTokens": 6300},
                    "total": {"inputTokens": 6000, "cachedInputTokens": 5000, "cacheWriteInputTokens": 0, "outputTokens": 300, "totalTokens": 6300},
                    "modelContextWindow": 128000,
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": thread,
                "turn": {
                    "id": turn,
                    "status": "completed",
                    "items": [{"type": "agentMessage", "id": "msg", "text": "done"}],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
"""

FAKE_CLAUDE = r"""#!/usr/bin/env python3
import json
import sys

if "--version" in sys.argv or "-v" in sys.argv:
    print("claude 0.0.0")
    sys.exit(0)

for _line in sys.stdin:
    event = {
        "type": "stream_event",
        "session_id": "priced-claude",
        "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "priced"}},
    }
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()
    result = {
        "type": "result",
        "subtype": "success",
        "result": "priced",
        "session_id": "priced-claude",
        "total_cost_usd": 7.25,
        "usage": {"input_tokens": 100, "output_tokens": 20},
    }
    sys.stdout.write(json.dumps(result) + "\n")
    sys.stdout.flush()
    break
"""

RATE_TABLE = {
    "openai/gpt-6.3-astra": {
        "input_cost_per_token": 1e-5,
        "output_cost_per_token": 5e-5,
        "cache_read_input_token_cost": 1e-6,
    },
    "kyma/gpt-6.3-astra": {
        "input_cost_per_token": 5e-5,
        "output_cost_per_token": 2.5e-4,
    },
}

OTHER_TABLE = {
    "openai/other-model": {
        "input_cost_per_token": 1e-5,
        "output_cost_per_token": 5e-5,
        "cache_read_input_token_cost": 1e-6,
    },
}


MAKERS = {"openai", "anthropic", "google", "mistral", "cohere", "xai", "deepseek", "meta"}


def token_rates(input_cost: float, output_cost: float, cache_read: float | None) -> dict:
    return {
        "input_cost_per_token": input_cost,
        "output_cost_per_token": output_cost,
        "cache_read_cost_per_token": cache_read,
        "cache_creation_cost_per_token": input_cost,
        "cache_creation_1h_cost_per_token": input_cost,
    }


def model_rate(input_cost: float, output_cost: float, cache_read: float | None) -> dict:
    return {
        "rates": {
            "standard": token_rates(input_cost, output_cost, cache_read),
            "fast": None,
            "ultrafast": None,
        },
        "context_tiers": [],
    }


def resolved_rates(document: dict) -> dict[str, tuple]:
    """Mirror the maker-preferred bare alias for these small fixtures."""
    resolved: dict[str, tuple] = {}
    bare: dict[str, tuple] = {}
    for name, raw in document.items():
        rate = (raw["input_cost_per_token"], raw["output_cost_per_token"], raw.get("cache_read_input_token_cost"))
        key = name.lower()
        resolved[key] = rate
        bare_name = key.rsplit("/", 1)[-1]
        maker = key.split("/", 1)[0] if "/" in key else ""
        if bare_name not in bare or maker in MAKERS:
            bare[bare_name] = rate
    resolved.update(bare)
    return resolved


def index_text(document: dict) -> str:
    compact = {"separators": (",", ":"), "ensure_ascii": False}
    lines = [json.dumps({"version": 1, "fetchedAtMs": int(time.time() * 1000)}, **compact)]
    for model, (input_cost, output_cost, cache_read) in resolved_rates(document).items():
        lines.append(json.dumps({"model": model, "rate": model_rate(input_cost, output_cost, cache_read)}, **compact))
    return "\n".join(lines) + "\n"


def serve_document(document: dict) -> tuple[ThreadingHTTPServer, int, list[int]]:
    """Serve the raw LiteLLM document from localhost and count requests."""
    body = json.dumps(document).encode()
    requests: list[int] = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:  # noqa: N802
            requests.append(1)
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args) -> None:
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, server.server_address[1], requests


class Scenario:
    def __init__(self, binary: Path, prefix: str, width: int, height: int) -> None:
        self.binary = binary
        self.width = width
        self.height = height
        self.root = Path(tempfile.mkdtemp(prefix=prefix))
        self.home = self.root / "home"
        self.project = self.root / "project"
        self.codex_home = self.root / "codex"
        self.claude_home = self.root / "claude"
        self.bin_dir = self.root / "bin"
        for path in (self.home, self.project, self.codex_home, self.claude_home, self.bin_dir):
            path.mkdir(parents=True, exist_ok=True)
        codex = self.bin_dir / "codex"
        codex.write_text(FAKE_CODEX)
        codex.chmod(0o755)
        claude = self.bin_dir / "claude"
        claude.write_text(FAKE_CLAUDE)
        claude.chmod(0o755)
        self.env = os.environ.copy()
        self.env.update(
            BATON_HOME=str(self.home),
            CODEX_HOME=str(self.codex_home),
            CLAUDE_CONFIG_DIR=str(self.claude_home),
            PATH=f"{self.bin_dir}:{self.env.get('PATH', '')}",
            TERM="xterm-256color",
            NO_COLOR="1",
            BATON_USAGE_PRICING_URL="http://127.0.0.1:9/usage-pricing.json",
        )
        self.transcript = bytearray()

    def seed_rates(self, document: dict) -> None:
        (self.home / "usage-pricing.json").write_text(index_text(document))

    def screen(self) -> str:
        parsed = Screen(self.width, self.height)
        parsed.feed(bytes(self.transcript).decode("utf-8", "replace"))
        return "\n".join(parsed.lines())

    def wait_screen(self, predicate, timeout: float) -> str:
        deadline = time.time() + timeout
        while time.time() < deadline:
            pump(self.master, 0.1, self.transcript)
            text = self.screen()
            if predicate(text):
                return text
        return self.screen()

    def start(self) -> None:
        pid, master = pty.fork()
        if pid == 0:
            os.chdir(self.project)
            os.execvpe(str(self.binary), [str(self.binary)], self.env)
        self.pid = pid
        self.master = master
        set_size(master, self.width, self.height)

    def quit(self) -> None:
        try:
            os.write(self.master, b"\x03")
            pump(self.master, 0.3, self.transcript)
            os.write(self.master, b"\x03")
        except OSError:
            pass
        self.master = -1
        reap(self.pid, 5)

    def usage_rows(self) -> list[tuple]:
        connection = sqlite3.connect(str(self.home / "baton.sqlite"))
        try:
            return connection.execute(
                "SELECT provider, model, input_tokens, cache_read_tokens, output_tokens, cost_usd, cost_source FROM usage ORDER BY id"
            ).fetchall()
        finally:
            connection.close()

    def usage_json(self) -> dict:
        result = subprocess.run(
            [str(self.binary), "usage", "--json"],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        if result.returncode != 0:
            return {"error": (result.stdout + result.stderr).strip()}
        try:
            return json.loads(result.stdout)
        except json.JSONDecodeError:
            return {"error": result.stdout.strip()}

    def cleanup(self) -> None:
        shutil.rmtree(self.root, ignore_errors=True)


def checks_codex(binary: Path, width: int, height: int, document: dict, expected: str | None) -> list[dict]:
    scenario = Scenario(binary, "baton-usage-pricing-", width, height)
    checks: list[dict] = []
    try:
        scenario.seed_rates(document)
        scenario.start()
        checks.append({"name": "ready", "ok": wait_for(scenario.master, "Ask anything", 20, scenario.transcript)})
        pump(scenario.master, 2.0, scenario.transcript)
        walk_switch_flow(scenario.master, "codex", scenario.transcript, effort=True, settle=0.5)
        os.write(scenario.master, b"hello\r")
        screen = scenario.wait_screen(lambda text: "done" in text, 12)
        checks.append({"name": "turn completed", "ok": "done" in screen})
        pump(scenario.master, 0.6, scenario.transcript)
        os.write(scenario.master, b"/usage this\r")
        screen = scenario.wait_screen(lambda text: "usage | this thread" in text and "cache 83%" in text, 8)
        overlay = "usage | this thread" in screen and "cache 83%" in screen
        checks.append({"name": "usage report shows the turn", "ok": overlay})
        usage_lines = [line for line in screen.splitlines() if "cache 83%" in line]
        if expected is None:
            checks.append({
                "name": "no dollar estimate without a listed rate",
                "ok": bool(usage_lines) and all("$" not in line for line in usage_lines),
            })
        else:
            checks.append({
                "name": "estimated cost is shown",
                "ok": bool(usage_lines) and any(expected in line for line in usage_lines),
            })
            checks.append({
                "name": "the reseller markup is not shown",
                "ok": all("0.38" not in line for line in usage_lines),
            })
        scenario.quit()
        rows = scenario.usage_rows()
        checks.append({"name": "one usage row is stored", "ok": len(rows) == 1})
        if rows:
            provider, model, input_tokens, cache_read, output, cost_usd, cost_source = rows[0]
            checks.append({
                "name": "stored token totals match the Codex snapshot",
                "ok": (provider, model, input_tokens, cache_read, output) == ("codex", "gpt-6.3-astra", 1000, 5000, 300),
            })
            if expected is None:
                checks.append({"name": "unlisted model stores no cost", "ok": cost_usd is None})
                checks.append({"name": "unlisted model stores the unpriced source", "ok": cost_source == "unpriced"})
            else:
                checks.append({"name": "listed model stores the first-party estimate", "ok": cost_usd is not None and abs(cost_usd - 0.03) < 1e-9})
                checks.append({"name": "listed model stores the model_priced source", "ok": cost_source == "model_priced"})
        payload = scenario.usage_json()
        threads = payload.get("threads") or []
        checks.append({"name": "baton usage --json lists the thread", "ok": bool(threads)})
        if threads:
            thread = threads[0]
            checks.append({"name": "baton usage --json model matches", "ok": thread.get("model") == "gpt-6.3-astra"})
            if expected is None:
                checks.append({"name": "baton usage --json cost is null", "ok": thread.get("cost_usd") is None})
                checks.append({"name": "baton usage --json cost_estimated is false", "ok": thread.get("cost_estimated") is False})
            else:
                checks.append({"name": "baton usage --json cost is 0.03", "ok": abs((thread.get("cost_usd") or 0) - 0.03) < 1e-9})
                checks.append({"name": "baton usage --json cost_estimated is true", "ok": thread.get("cost_estimated") is True})
    except Exception as error:  # noqa: BLE001
        checks.append({"name": f"scenario error: {error}", "ok": False})
        try:
            scenario.quit()
        except Exception:  # noqa: BLE001
            pass
    finally:
        scenario.cleanup()
    return checks


def checks_claude(binary: Path, width: int, height: int) -> list[dict]:
    scenario = Scenario(binary, "baton-usage-pricing-claude-", width, height)
    checks: list[dict] = []
    try:
        scenario.seed_rates(RATE_TABLE)
        scenario.start()
        checks.append({"name": "ready", "ok": wait_for(scenario.master, "Ask anything", 20, scenario.transcript)})
        pump(scenario.master, 2.0, scenario.transcript)
        walk_switch_flow(scenario.master, "claude", scenario.transcript, effort=True, settle=0.5)
        os.write(scenario.master, b"hello\r")
        screen = scenario.wait_screen(lambda text: "priced" in text, 15)
        checks.append({"name": "turn completed", "ok": "priced" in screen})
        pump(scenario.master, 0.6, scenario.transcript)
        os.write(scenario.master, b"/usage this\r")
        screen = scenario.wait_screen(lambda text: "usage | this thread" in text and "7.25" in text, 8)
        usage_lines = [line for line in screen.splitlines() if "7.25" in line]
        checks.append({"name": "reported cost is shown", "ok": bool(usage_lines)})
        checks.append({
            "name": "reported cost has no estimate tilde",
            "ok": bool(usage_lines) and all("~$7.25" not in line for line in usage_lines),
        })
        scenario.quit()
        rows = scenario.usage_rows()
        checks.append({"name": "one usage row is stored", "ok": len(rows) == 1})
        if rows:
            provider, _model, _input, _cache, _output, cost_usd, cost_source = rows[0]
            checks.append({"name": "provider row is Claude", "ok": provider == "claude"})
            checks.append({"name": "reported cost is kept", "ok": cost_usd == 7.25})
            checks.append({"name": "reported source is stored", "ok": cost_source == "provider_reported"})
        payload = scenario.usage_json()
        threads = payload.get("threads") or []
        if threads:
            checks.append({"name": "baton usage --json keeps reported cost", "ok": threads[0].get("cost_usd") == 7.25})
            checks.append({"name": "baton usage --json cost_estimated is false", "ok": threads[0].get("cost_estimated") is False})
        else:
            checks.append({"name": "baton usage --json lists the thread", "ok": False})
    except Exception as error:  # noqa: BLE001
        checks.append({"name": f"scenario error: {error}", "ok": False})
        try:
            scenario.quit()
        except Exception:  # noqa: BLE001
            pass
    finally:
        scenario.cleanup()
    return checks


def checks_codex_refresh(binary: Path, width: int, height: int) -> list[dict]:
    """A fresh home fetches the document in the refresh child and prices the turn from it."""
    server, port, requests = serve_document(RATE_TABLE)
    scenario = Scenario(binary, "baton-usage-pricing-refresh-", width, height)
    checks: list[dict] = []
    try:
        scenario.env["BATON_USAGE_PRICING_URL"] = f"http://127.0.0.1:{port}/prices.json"
        scenario.start()
        checks.append({"name": "ready", "ok": wait_for(scenario.master, "Ask anything", 20, scenario.transcript)})
        index_path = scenario.home / "usage-pricing.json"
        deadline = time.time() + 10
        while time.time() < deadline and not index_path.exists():
            pump(scenario.master, 0.1, scenario.transcript)
        checks.append({"name": "the refresh child writes the index", "ok": index_path.exists()})
        if index_path.exists():
            header = json.loads(index_path.read_text().splitlines()[0])
            checks.append({"name": "the index is versioned with a fetch time", "ok": header.get("version") == 1 and isinstance(header.get("fetchedAtMs"), int)})
        checks.append({"name": "the document was fetched once", "ok": len(requests) == 1})
        pump(scenario.master, 1.0, scenario.transcript)
        walk_switch_flow(scenario.master, "codex", scenario.transcript, effort=True, settle=0.5)
        os.write(scenario.master, b"hello\r")
        screen = scenario.wait_screen(lambda text: "done" in text, 12)
        checks.append({"name": "turn completed", "ok": "done" in screen})
        pump(scenario.master, 0.6, scenario.transcript)
        os.write(scenario.master, b"/usage this\r")
        screen = scenario.wait_screen(lambda text: "usage | this thread" in text and "cache 83%" in text, 8)
        usage_lines = [line for line in screen.splitlines() if "cache 83%" in line]
        checks.append({"name": "refreshed index prices the turn at the bare-name maker rate", "ok": bool(usage_lines) and any("~$0.03" in line for line in usage_lines)})
        scenario.quit()
        rows = scenario.usage_rows()
        checks.append({"name": "one usage row is stored", "ok": len(rows) == 1})
        if rows:
            _provider, _model, _input, _cache, _output, cost_usd, cost_source = rows[0]
            checks.append({"name": "refreshed estimate is stored", "ok": cost_usd is not None and abs(cost_usd - 0.03) < 1e-9})
            checks.append({"name": "refreshed source is model_priced", "ok": cost_source == "model_priced"})
    except Exception as error:  # noqa: BLE001
        checks.append({"name": f"scenario error: {error}", "ok": False})
        try:
            scenario.quit()
        except Exception:  # noqa: BLE001
            pass
    finally:
        server.shutdown()
        scenario.cleanup()
    return checks


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/baton")
    parser.add_argument("--evidence-dir", default="local_docs/verification/evidence")
    parser.add_argument("--width", type=int, default=120)
    parser.add_argument("--height", type=int, default=40)
    args = parser.parse_args()
    binary = Path(args.binary).expanduser().resolve()
    checks = []
    checks += checks_codex(binary, args.width, args.height, RATE_TABLE, "~$0.03")
    checks += checks_codex(binary, args.width, args.height, OTHER_TABLE, None)
    checks += checks_claude(binary, args.width, args.height)
    checks += checks_codex_refresh(binary, args.width, args.height)
    passed = sum(1 for check in checks if check["ok"])
    summary = {
        "probe": "usage_pricing",
        "verified": bool(checks) and passed == len(checks),
        "passed": passed,
        "total": len(checks),
        "checks": checks,
        "binary": binary_identity(binary),
    }
    evidence = Path(args.evidence_dir) / f"usage-pricing-{int(time.time())}-{os.getpid()}"
    evidence.mkdir(parents=True, exist_ok=True)
    (evidence / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary))
    return 0 if summary["verified"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
