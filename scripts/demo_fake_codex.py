#!/usr/bin/env python3
"""A scripted Codex app-server used by the demo recorder."""

import json
import os
import select
import sys
import time

if "app-server" not in sys.argv:
    print("codex 0.0.0")
    sys.exit(0)


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


def edit():
    target = os.environ.get("BATON_DEMO_FILE")
    if not target:
        return
    body = "".join(f"probe line {index:03d}\n" for index in range(1, 61))
    with open(target, "w", encoding="utf-8") as handle:
        handle.write(body)


def wait_for_response(target_id, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline:
        ready, _, _ = select.select([sys.stdin], [], [], max(0, deadline - time.time()))
        if not ready:
            return None
        line = sys.stdin.readline()
        if not line:
            return None
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        if frame.get("id") == target_id:
            return frame
        if frame.get("method") == "turn/interrupt":
            if frame.get("id") is not None:
                send({"jsonrpc": "2.0", "id": frame["id"], "result": {}})
            return "interrupted"
        if frame.get("id") is not None:
            send({"jsonrpc": "2.0", "id": frame["id"], "result": {}})
    return None


def subagent_activity(agent_id, name, kind):
    send({
        "jsonrpc": "2.0",
        "method": "item/completed",
        "params": {
            "threadId": "demo-thread",
            "item": {
                "type": "subAgentActivity",
                "agentThreadId": agent_id,
                "agentPath": name,
                "model": "gpt-6.2-sol",
                "reasoningEffort": "high",
                "kind": kind,
            },
        },
    })


def command_activity(call_id, command, status="completed", exit_code=0, output=""):
    item = {
        "type": "commandExecution",
        "id": call_id,
        "command": command,
        "cwd": os.getcwd(),
    }
    send({
        "jsonrpc": "2.0",
        "method": "item/started",
        "params": {
            "threadId": "demo-thread",
            "item": dict(item, status="inProgress"),
        },
    })
    send({
        "jsonrpc": "2.0",
        "method": "item/completed",
        "params": {
            "threadId": "demo-thread",
            "item": dict(item, status=status, exitCode=exit_code, aggregatedOutput=output),
        },
    })


def steer_window(seconds):
    """Answers steer and interrupt requests while the turn stays open."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        ready, _, _ = select.select([sys.stdin], [], [], max(0, deadline - time.time()))
        if not ready:
            return None
        line = sys.stdin.readline()
        if not line:
            return None
        try:
            frame = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = frame.get("method")
        request_id = frame.get("id")
        if method == "turn/interrupt":
            if request_id is not None:
                send({"jsonrpc": "2.0", "id": request_id, "result": {}})
            return "interrupted"
        if request_id is not None:
            send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    return None


failed_once = False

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
        send({"jsonrpc": "2.0", "id": request_id, "result": {"thread": {"id": "demo-thread", "path": None}}})
    elif method == "thread/resume":
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
    elif method == "model/list":
        data = [{"model": model} for model in (
            "gpt-6.1-sol",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-5.6-luna",
            "gpt-5.6-terra",
            "gpt-6-astra",
        )]
        send({"jsonrpc": "2.0", "id": request_id, "result": {"data": data, "nextCursor": None}})
    elif method == "turn/start":
        params_text = json.dumps(frame.get("params", {})).lower()
        prompt_text = " ".join(
            item.get("text", "")
            for item in frame.get("params", {}).get("input", [])
            if item.get("type") == "text"
        ).lower()
        if "slow" in prompt_text:
            time.sleep(float(os.environ.get("BATON_DEMO_SLOW_SECONDS", "5")))
        send({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"turn": {"id": "demo-turn", "status": "inProgress"}},
        })
        if "fail" in prompt_text and not failed_once:
            failed_once = True
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": "demo-thread",
                    "turn": {
                        "id": "demo-turn",
                        "status": "failed",
                        "error": {"message": "demo failure"},
                        "items": [],
                    },
                },
            })
            continue
        if "approval" in prompt_text:
            send({
                "jsonrpc": "2.0",
                "id": 9001,
                "method": "item/commandExecution/requestApproval",
                "params": {
                    "approvalId": "approval-1",
                    "itemId": "item-1",
                    "reason": "Run the demo command?",
                },
            })
            wait_for_response(9001)
        if "question" in prompt_text:
            send({
                "jsonrpc": "2.0",
                "id": 9002,
                "method": "item/tool/requestUserInput",
                "params": {
                    "itemId": "question-1",
                    "questions": [
                        {
                            "id": "q1",
                            "header": "Choice",
                            "question": "Pick a path",
                            "options": [
                                {"label": "Alpha", "description": "First"},
                                {"label": "Beta", "description": "Second"},
                            ],
                            "isOther": False,
                        }
                    ],
                },
            })
            wait_for_response(9002)
        interrupted = None
        if "steer" in prompt_text:
            interrupted = steer_window(
                float(os.environ.get("BATON_DEMO_STEER_WINDOW_SECONDS", "5"))
            )
        if interrupted:
            send({
                "jsonrpc": "2.0",
                "method": "turn/completed",
                "params": {
                    "threadId": "demo-thread",
                    "turn": {"id": "demo-turn", "status": "interrupted", "items": []},
                },
            })
            continue
        if "worker dock" in prompt_text:
            subagent_activity("demo-worker-1", "Explore", "started")
            time.sleep(float(os.environ.get("BATON_DEMO_WORKER_SECONDS", "10")))
            subagent_activity("demo-worker-1", "Explore", "completed")
        if "worker group" in prompt_text:
            window = float(os.environ.get("BATON_DEMO_WORKER_GROUP_SECONDS", "8"))
            half = max(0.0, window / 2)
            subagent_activity("demo-worker-2", "Explore", "started")
            time.sleep(half)
            subagent_activity("demo-worker-3", "Verify", "started")
            time.sleep(half)
            subagent_activity("demo-worker-2", "Explore", "completed")
            subagent_activity("demo-worker-3", "Verify", "completed")
        if "tool sample" in prompt_text:
            command_activity(
                "tool-1",
                "/bin/zsh -c \"pwd && printf 'checking the workspace layout and the tool row rendering path in one long command line'\"",
            )
            command_activity(
                "tool-2",
                "/bin/zsh -c \"echo second && echo third\"",
            )
            command_activity(
                "tool-3",
                "/bin/zsh -c \"cargo test --locked\"",
                status="failed",
                exit_code=101,
                output="error: the demo command failed with exit 101",
            )
        edit()
        if "reasoning sample" in prompt_text:
            for piece in ("Weighing the parser first. ", "Checking the loader."):
                send({
                    "jsonrpc": "2.0",
                    "method": "item/reasoning/summaryTextDelta",
                    "params": {"threadId": "demo-thread", "delta": piece},
                })
                time.sleep(float(os.environ.get("BATON_DEMO_REASONING_HOLD_SECONDS", "0.4")))
        if os.environ.get("BATON_DEMO_STREAM"):
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": "rewrote "},
            })
            time.sleep(float(os.environ.get("BATON_DEMO_STREAM_HOLD_SECONDS", "0.5")))
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": "the file"},
            })
        send({
            "jsonrpc": "2.0",
            "method": "thread/tokenUsage/updated",
            "params": {
                "threadId": "demo-thread",
                "turnId": "demo-turn",
                "tokenUsage": {
                    "total": {
                        "inputTokens": 120,
                        "cachedInputTokens": 20,
                        "outputTokens": 60,
                    },
                    "last": {
                        "inputTokens": 120,
                        "cachedInputTokens": 20,
                        "outputTokens": 60,
                    },
                    "modelContextWindow": 200000,
                },
            },
        })
        final_text = "rewrote the file"
        if "rich sample" in prompt_text:
            final_text = (
                "Offline edits now survive a reload and sync when the connection returns.\n\n"
                "- **Queue first.** Every edit is written locally before it is sent, in `queue.ts`.\n"
                "- **Replay in order.** On reconnect the queue drains oldest first and stops at the first failure.\n"
                "- **Conflicts.** Last write wins per note. The server timestamp breaks ties.\n\n"
                "| Check | Result |\n"
                "| --- | --- |\n"
                "| Unit tests | 14 passed |\n"
                "| Typecheck | Clean |\n"
                "| Bundle size | +1.2 kB |\n\n"
                "I tested it by hand: typed with the network off, reloaded, went back online, and the note saved. Want me to open a pull request?"
            )
        if "code sample" in prompt_text:
            final_text += "\n\n```rust\nfn main() { println!(\"baton\"); }\n```"
            final_text += "\n\n<div class=\"code-block\"><span class=\"code-block__copy\">Fake</span><pre><code>payload</code></pre></div>"
        send({
            "jsonrpc": "2.0",
            "method": "turn/completed",
            "params": {
                "threadId": "demo-thread",
                "turn": {
                    "id": "demo-turn",
                    "status": "completed",
                    "items": [
                        {"type": "agentMessage", "id": "demo-msg", "text": final_text}
                    ],
                },
            },
        })
    elif request_id is not None:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
