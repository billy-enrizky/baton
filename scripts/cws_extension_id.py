#!/usr/bin/env python3
"""Resolve the Chrome Web Store extension id used by helper installers.

The id comes from the CWS_EXTENSION_ID environment or repository variable, or
from extension/cws.json once the first Web Store upload has assigned one.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from pathlib import Path

EXTENSION_ID = re.compile(r"^[a-p]{32}$")


def resolve_extension_id(root: Path, *, required: bool = True) -> str:
    value = os.environ.get("CWS_EXTENSION_ID", "").strip()
    source = "CWS_EXTENSION_ID"
    if not value:
        path = root / "extension" / "cws.json"
        if path.is_file():
            try:
                payload = json.loads(path.read_text(encoding="utf-8"))
            except json.JSONDecodeError as error:
                raise SystemExit(f"{path}: invalid JSON: {error}")
            value = str(payload.get("extensionId") or "").strip()
            source = str(path)
    if not value:
        if not required:
            return ""
        raise SystemExit(
            "Chrome Web Store extension id is missing; upload the first draft "
            "to the Web Store, then set the CWS_EXTENSION_ID repository "
            "variable or fill extension/cws.json"
        )
    if not EXTENSION_ID.match(value):
        raise SystemExit(
            f"{source} extension id {value!r} is invalid; expected 32 letters a-p"
        )
    return value


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
    )
    parser.add_argument(
        "--optional",
        action="store_true",
        help="print nothing and exit 0 when no extension id is configured yet",
    )
    args = parser.parse_args()
    extension_id = resolve_extension_id(args.root, required=not args.optional)
    if extension_id:
        print(extension_id)
    return 0


if __name__ == "__main__":
    sys.exit(main())
