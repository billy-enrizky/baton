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
            approval_delay = float(
                os.environ.get("BATON_DEMO_APPROVAL_DELAY_SECONDS", "0")
            )
            if approval_delay > 0:
                time.sleep(approval_delay)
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
        if "multi question" in prompt_text:
            send({
                "jsonrpc": "2.0",
                "id": 9003,
                "method": "item/tool/requestUserInput",
                "params": {
                    "itemId": "question-multi",
                    "questions": [
                        {
                            "id": "q1",
                            "header": "Extras",
                            "question": "Pick extras",
                            "options": [
                                {"label": "Alpha", "description": "First"},
                                {"label": "Beta", "description": "Second"},
                            ],
                            "isOther": True,
                            "multiSelect": True,
                        }
                    ],
                },
            })
            wait_for_response(9003)
        elif "question" in prompt_text:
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
        if os.environ.get("BATON_DEMO_STREAM") and "stream rich sample" not in prompt_text:
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": "rewrote "},
            })
            follow_gate = os.environ.get("BATON_DEMO_FOLLOW_GATE")
            if follow_gate and "follow sample" in prompt_text:
                deadline = time.time() + 30
                while not os.path.exists(follow_gate) and time.time() < deadline:
                    time.sleep(0.05)
            else:
                time.sleep(float(os.environ.get("BATON_DEMO_STREAM_HOLD_SECONDS", "0.5")))
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": "the file"},
            })
        stream_rich = None
        if "stream rich sample" in prompt_text:
            stream_chart = {
                "type": "bar",
                "title": "Streaming chart",
                "categories": ["A", "B"],
                "series": [
                    {"name": "One", "values": [1, 2]},
                    {"name": "Two", "values": [3, 4]},
                ],
            }
            stream_ui = {
                "title": "Streaming controls",
                "blocks": [
                    {"type": "checklist", "title": "Checks", "items": ["Alpha", "Beta"]},
                    {
                        "type": "slider",
                        "title": "Progress",
                        "min": 0,
                        "max": 10,
                        "value": 0,
                        "labels": [
                            {"at": 0, "text": "Start"},
                            {"at": 5, "text": "Middle"},
                        ],
                    },
                ],
            }
            prefix = (
                "Streaming with $E = mc^2$.\n\n"
                "```chart\n" + json.dumps(stream_chart) + "\n```\n\n"
                "```ui\n" + json.dumps(stream_ui) + "\n```"
            )
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": prefix},
            })
            gate = os.environ.get("BATON_DEMO_STREAM_RICH_GATE")
            if gate:
                deadline = time.time() + 30
                while not os.path.exists(gate) and time.time() < deadline:
                    time.sleep(0.05)
            tail = "\n\nStreaming complete."
            send({
                "jsonrpc": "2.0",
                "method": "item/agentMessage/delta",
                "params": {"threadId": "demo-thread", "delta": tail},
            })
            done_gate = os.environ.get("BATON_DEMO_STREAM_RICH_DONE_GATE")
            if done_gate:
                deadline = time.time() + 30
                while not os.path.exists(done_gate) and time.time() < deadline:
                    time.sleep(0.05)
            stream_rich = prefix + tail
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
        if "orchestration demo" in prompt_text:
            workers = (
                ("demo-worker-orchestration-1", "Feature split"),
                ("demo-worker-orchestration-2", "Layer split"),
                ("demo-worker-orchestration-3", "Size split"),
            )
            for worker_id, name in workers:
                subagent_activity(worker_id, name, "started")
                time.sleep(0.05)
            time.sleep(float(os.environ.get("BATON_DEMO_ORCHESTRATION_SECONDS", "0.8")))
            for worker_id, name in workers:
                subagent_activity(worker_id, name, "completed")
                time.sleep(0.05)
            final_text = (
                "Three subagents compared ways to split the utilities folder.\n\n"
                "- **By feature.** Group related helpers so changes stay local.\n"
                "- **By layer.** Separate parsing, formatting, and file access for easier testing.\n"
                "- **By size.** Keep files small and split one when it grows.\n\n"
                "The feature split is the easiest to grow."
            )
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
        if "chart sample" in prompt_text:
            chart = {
                "type": "bar",
                "title": "Daylight by month",
                "unit": "h",
                "categories": ["Jan", "Mar", "Jun", "Sep"],
                "series": [
                    {"name": "Sunrise", "values": [7.6, 6.9, 5.4, 6.5]},
                    {"name": "Sunset", "values": [16.9, 18.7, 20.4, 19.0]},
                ],
            }
            ui = {
                "title": "Sunset planner",
                "blocks": [
                    {
                        "type": "stats",
                        "items": [
                            {"label": "Earliest sunset", "value": "16:53", "hint": "December"},
                            {"label": "Latest sunset", "value": "20:55", "hint": "June"},
                        ],
                    },
                    {
                        "type": "checklist",
                        "title": "Prep",
                        "items": ["Charge battery", "Pick a spot"],
                    },
                    {
                        "type": "progress",
                        "title": "Day split",
                        "segments": [
                            {"label": "Daylight", "value": 15.1},
                            {"label": "Twilight", "value": 1.4},
                            {"label": "Night", "value": 7.5},
                        ],
                    },
                    {
                        "type": "slider",
                        "title": "Simulated date",
                        "min": 0,
                        "max": 364,
                        "value": 0,
                        "labels": [
                            {"at": 0, "text": "January 1"},
                            {"at": 171, "text": "June 21"},
                        ],
                    },
                    {
                        "type": "callout",
                        "tone": "tip",
                        "title": "Golden hour",
                        "text": "Arrive 40 minutes before sunset.",
                    },
                    {
                        "type": "buttons",
                        "title": "Next",
                        "items": [
                            {"label": "Explain the shift", "prompt": "Explain the sunset shift"},
                            {"label": "Open sun times", "url": os.environ.get("BATON_DEMO_TAB_URL", "https://www.timeanddate.com/sun/")},
                        ],
                    },
                ],
            }
            final_text = (
                "Here is a quick read on the sunset shift.\n\n"
                "> [!NOTE]\n"
                "> Sunset moves later each day until June 21.\n\n"
                "- **Earliest sunset.** Mid December.\n"
                "  - Shortest daylight in the Northern Hemisphere.\n"
                "  - The clock change moves the wall time earlier.\n"
                "- **Latest sunset.** Late June.\n"
                "  1. Measure the daylight span.\n"
                "  2. Compare against last month.\n"
                "     1. Note the trend.\n"
                "     2. Share the chart.\n\n"
                "```chart\n" + json.dumps(chart) + "\n```\n\n"
                "```ui\n" + json.dumps(ui) + "\n```\n\n"
                "Everything else stays the same."
            )
        if "line chart sample" in prompt_text:
            line_chart = {
                "type": "line",
                "title": "Weekly trend",
                "unit": "h",
                "categories": ["Mon", "Tue", "Wed", "Thu", "Fri"],
                "series": [
                    {"name": "Trend", "values": [1.5, 2.5, None, 3.5, None]},
                ],
            }
            final_text = (
                "Here is a line chart with a gap and one isolated point.\n\n"
                "```chart\n" + json.dumps(line_chart) + "\n```"
            )
        if "mermaid sample" in prompt_text:
            final_text = (
                "Here is the request flow, a sequence, and a broken diagram.\n\n"
                "```mermaid\n"
                "flowchart LR\n"
                "  A[Prompt] --> B{Harness}\n"
                "  B -->|codex| C[Thread]\n"
                "  B -->|claude| C\n"
                "```\n\n"
                "```mermaid\n"
                "sequenceDiagram\n"
                "  User->>Baton: Send prompt\n"
                "  Baton->>Codex: Start turn\n"
                "  Codex-->>Baton: Stream reply\n"
                "```\n\n"
                "```mermaid\n"
                "not a diagram\n"
                "```"
            )
        if "mermaid math" in prompt_text:
            final_text = (
                "Here is a diagram with math labels.\n\n"
                "```mermaid\n"
                "flowchart LR\n"
                '  A["$$x^2$$"] --> B["$$\\frac{a}{b}$$"]\n'
                '  B --> C["$$\\sum_{i=1}^{n} i$$"]\n'
                "```"
            )
        if "math sample" in prompt_text:
            final_text = (
                "Here is prose math with prices and shell variables left alone.\n\n"
                "Inline $E = mc^2$ and \\(y_1\\), then display:\n\n"
                "$$\n"
                "\\frac{a}{b}\n"
                "$$\n\n"
                "\\[\n"
                "\\sum_{i=1}^{n} \\sqrt{i}\n"
                "\\]\n\n"
                "```math\n"
                "\\int_0^1 x^2 \\, dx = \\frac{1}{3}\n"
                "```\n\n"
                "It costs $5 and $10. Set $HOME,$PATH before running. Use `$x$` in code.\n\n"
                "CJK names and prices: 把$name改成$title，再检查“$user”和“$pass”。\n\n"
                "每月100$到200$左右。\n\n"
                "CJK formulas: 共$n$个，速度$v$等于$距离/时间$。每月$5，公式$x+1$\n\n"
                "Invalid: $\\notacommand{x}$."
            )
        if "table sample" in prompt_text:
            final_text = (
                "Tables, tasks, and numbering.\n\n"
                "| Check | Status | Total |\n"
                "| :--- | :---: | ---: |\n"
                "| Unit tests | Passed | 14 |\n"
                "| `cargo test` | Running | 108 |\n"
                "| $\\sum_{i=1}^{n} i$ | Done | 42 |\n\n"
                "| Package | Runtime | Version | Installer | Host | Notes |\n"
                "| --- | --- | ---: | --- | --- | --- |\n"
                "| baton.extension.package | chromiummanifestv3extensionruntime | 0.4.406 | batonnativehostregistration | com.baton.host.nativeMessagingHost | Wide tables scroll inside the wrapper instead of widening the transcript |\n\n"
                "- [ ] Draft the release note\n"
                "- [x] Update the changelog\n"
                "  - [ ] Nested follow-up\n\n"
                "98. Step ninety-eight\n"
                "99. Step ninety-nine\n"
                "100. Step one hundred\n"
                "101. Step one hundred one\n\n"
                "- Before you start\n"
                "  1. Install the helper\n"
                "     - macOS\n"
                "     - Windows\n"
                "  2. Connect a provider\n"
                "     1. Sign in\n"
                "        1. Open the browser"
            )
        if stream_rich is not None:
            final_text = stream_rich
        if "heading sample" in prompt_text:
            final_text = (
                "# Release notes\n\n"
                "## Compatibility\n\n"
                "### Parser\n\n"
                "#### Details\n\n"
                "##### Footnote\n\n"
                "###### Sixth level\n\n"
                "Nested lists show the hierarchy:\n\n"
                "- top bullet\n"
                "  - nested bullet\n"
                "    - deep bullet\n\n"
                "1. first step\n"
                "2. second step\n"
                "   1. nested step\n"
                "      1. deep step"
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
