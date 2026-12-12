#!/usr/bin/env python3
"""Turn a cargo-nextest log into a name<TAB>seconds map for the shard planner."""

import re
import sys


ANSI = re.compile(r"\x1b\[[0-9;]*m")
RESULT = re.compile(
    r"(?:PASS|LEAK) \[\s*([0-9]+(?:\.[0-9]+)?)s\][^\n]*\bbaton (\S+)$", re.M
)


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: nextest-timings.py <log> <output.tsv>", file=sys.stderr)
        return 2
    log_path, output_path = sys.argv[1], sys.argv[2]
    text = ANSI.sub("", open(log_path, encoding="utf-8", errors="replace").read())
    rows = {}
    for seconds, name in RESULT.findall(text):
        rows.setdefault(name, float(seconds))
    if not rows:
        print("nextest-timings: no PASS or LEAK lines found", file=sys.stderr)
        return 1
    with open(output_path, "w", encoding="utf-8") as handle:
        for name in sorted(rows):
            handle.write(f"{name}\t{rows[name]:.3f}\n")
    print(f"nextest-timings: {len(rows)} tests")
    return 0


if __name__ == "__main__":
    sys.exit(main())
