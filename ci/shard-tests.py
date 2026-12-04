#!/usr/bin/env python3
"""Assign cargo tests to deterministic shards and print one shard's plan.

Inputs are the cargo test list and an optional timing map recorded with
cargo nextest. With a map, the planner fills shards longest-first so the
measured work balances; without one, an FNV hash of the test name balances
the count. A test missing from the map goes to the least-loaded shard.

cargo test filters are substrings, so a skipped name can hide a longer test
that contains it. The planner co-locates a longer test with any shorter name
it contains, then refuses to print a plan that would hide a test.
"""

import argparse
import logging
import math
import sys


LOGGER = logging.getLogger("shard-tests")


def fnv1a(text: str) -> int:
    value = 0xCBF29CE484222325
    for byte in text.encode():
        value ^= byte
        value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def read_tests(path: str) -> list[str]:
    names = []
    with open(path, encoding="utf-8", errors="replace") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if not line.endswith(": test"):
                continue
            names.append(line[: -len(": test")])
    if not names:
        LOGGER.error("no tests found in %s", path)
        sys.exit(1)
    if len(set(names)) != len(names):
        LOGGER.error("duplicate test names in %s", path)
        sys.exit(1)
    return sorted(names)


def read_timings(path) -> dict[str, float]:
    timings: dict[str, float] = {}
    if path is None:
        return timings
    with open(path, encoding="utf-8", errors="replace") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) != 2:
                LOGGER.error("bad timing row: %r", line)
                sys.exit(1)
            try:
                seconds = float(parts[1])
            except ValueError:
                LOGGER.error("bad timing value: %r", line)
                sys.exit(1)
            if not math.isfinite(seconds) or seconds < 0:
                LOGGER.error("timing must be a finite non-negative number: %r", line)
                sys.exit(1)
            timings[parts[0]] = seconds
    return timings


def assign(tests: list[str], timings: dict[str, float], shards: int) -> list[int]:
    loads = [0.0] * shards
    owners: dict[str, int] = {}
    known = [name for name in tests if name in timings]
    unknown = [name for name in tests if name not in timings]
    if known:
        known.sort(key=lambda name: (-timings[name], name))
        for name in known:
            shard = min(range(shards), key=lambda index: (loads[index], index))
            owners[name] = shard
            loads[shard] += timings[name]
    if unknown:
        if timings:
            weights = sorted(timings[name] for name in known) or [1.0]
            # A map of all-zero durations must not make every new test win the
            # shard-0 tie and pile onto one shard.
            default_weight = max(weights[len(weights) // 2], 0.001)
        else:
            default_weight = 1.0
        unknown.sort(key=lambda name: (fnv1a(name), name))
        for name in unknown:
            if timings:
                shard = min(range(shards), key=lambda index: (loads[index], index))
            else:
                shard = fnv1a(name) % shards
            owners[name] = shard
            loads[shard] += default_weight
    return [owners[name] for name in tests]


def resolve_filters(tests: list[str], owners: list[int], timings: dict[str, float], shards: int) -> list[int]:
    # cargo test filters are substrings, so two names where one contains the
    # other must share a shard. Co-locate every connected component of the
    # containment graph, choosing the shard that already holds most of the
    # component's recorded weight.
    parent = list(range(len(tests)))

    def find(index: int) -> int:
        while parent[index] != index:
            parent[index] = parent[parent[index]]
            index = parent[index]
        return index

    def union(left: int, right: int) -> None:
        left_root, right_root = find(left), find(right)
        if left_root != right_root:
            parent[right_root] = left_root

    for longer_index, longer in enumerate(tests):
        for shorter_index, shorter in enumerate(tests):
            if shorter_index != longer_index and shorter in longer:
                union(longer_index, shorter_index)

    members: dict[int, list[int]] = {}
    for index in range(len(tests)):
        members.setdefault(find(index), []).append(index)

    resolved = list(owners)
    for indexes in members.values():
        if len({owners[index] for index in indexes}) == 1:
            continue
        weights = [0.0] * shards
        for index in indexes:
            weights[owners[index]] += max(timings.get(tests[index], 0.001), 0.001)
        target = max(range(shards), key=lambda shard: (weights[shard], -shard))
        for index in indexes:
            resolved[index] = target
    return resolved


def plan(tests: list[str], timings: dict[str, float], shards: int, shard: int) -> tuple[list[str], list[str], float]:
    owners = resolve_filters(tests, assign(tests, timings, shards), timings, shards)
    allow = [name for name, owner in zip(tests, owners) if owner == shard]
    skips = [name for name, owner in zip(tests, owners) if owner != shard]
    for skip in skips:
        for allowed in allow:
            if skip in allowed:
                LOGGER.error("skip %r would hide %r", skip, allowed)
                sys.exit(1)
    seconds = sum(timings.get(name, 0.0) for name in allow)
    return allow, skips, seconds


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tests", required=True, help="cargo test -- --list output")
    parser.add_argument("--timings", help="name<TAB>seconds map from cargo nextest")
    parser.add_argument("--shard", type=int, required=True, help="1-based shard number")
    parser.add_argument("--of", type=int, required=True, dest="shards")
    parser.add_argument("--mode", choices=("skip", "counts"), default="skip")
    parser.add_argument(
        "--floors",
        help="comma-separated minimum test counts per shard; a map that would underfill one falls back to the hash split",
    )
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="shard-tests: %(message)s")

    if args.shards < 1 or not 1 <= args.shard <= args.shards:
        parser.error("--shard must be between 1 and --of")
    tests = read_tests(args.tests)
    timings = read_timings(args.timings)
    floors = None
    if args.floors:
        try:
            floors = [int(value) for value in args.floors.split(",")]
        except ValueError:
            parser.error("--floors must be comma-separated integers")
        if len(floors) != args.shards:
            parser.error("--floors must list one value per shard")
        if sum(floors) > len(tests):
            LOGGER.error("floors need %d tests but only %d exist", sum(floors), len(tests))
            sys.exit(1)
    if timings:
        missing = [name for name in tests if name not in timings]
        if missing:
            LOGGER.info("%d tests have no timing yet", len(missing))
    if floors and timings:
        counts = [0] * args.shards
        for owner in resolve_filters(tests, assign(tests, timings, args.shards), timings, args.shards):
            counts[owner] += 1
        if any(count < floor for count, floor in zip(counts, floors)):
            LOGGER.warning(
                "recorded map would underfill a shard (%s against floors %s); using the hash split",
                counts,
                floors,
            )
            timings = {}
    allow, skips, seconds = plan(tests, timings, args.shards, args.shard - 1)
    if floors:
        owners = resolve_filters(tests, assign(tests, timings, args.shards), timings, args.shards)
        counts = [0] * args.shards
        for owner in owners:
            counts[owner] += 1
        if any(count < floor for count, floor in zip(counts, floors)):
            LOGGER.error("shard counts %s do not meet floors %s", counts, floors)
            sys.exit(1)
    if args.mode == "counts":
        print(f"tests={len(allow)} skips={len(skips)} seconds={seconds:.3f}")
        return 0
    for name in sorted(skips):
        print(name)
    return 0


if __name__ == "__main__":
    sys.exit(main())
