#!/usr/bin/env python3
"""A scripted ACP agent used by the demo recorder."""

import json
import sys
from pathlib import Path

MODELS = {
    "cursor-agent": ["composer-2.5"],
    "grok": ["grok-build", "grok-4.6", "grok-4.5"],
    "agy": [
        "gemini-3.7-flash",
        "gemini-3.6-flash",
        "gemini-3.1-pro",
        "gemini-4-carbon",
        "gemini-4-hydrogen",
        "gemini-4-argon",
    ],
}


def send(value):
    sys.stdout.write(json.dumps(value) + "\n")
    sys.stdout.flush()


provider = Path(sys.argv[0]).name
if len(sys.argv) > 1 and sys.argv[1] == "status":
    print("logged in")
    sys.exit(0)

models = MODELS.get(provider, [])
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except json.JSONDecodeError:
        continue
    method = frame.get("method")
    request_id = frame.get("id")
    if request_id is None:
        continue
    if method == "session/new":
        options = [{"value": model, "name": model} for model in models]
        send(
            {
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {
                    "sessionId": "demo-session",
                    "configOptions": [
                        {
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "options": options,
                        }
                    ],
                },
            }
        )
    else:
        send({"jsonrpc": "2.0", "id": request_id, "result": {}})
