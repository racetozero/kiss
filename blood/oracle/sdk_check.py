#!/usr/bin/env python3
"""Compare the protocol of the Blood package `sdk` with the Rust crate on generated lines.

    cargo build --release --manifest-path blood/oracle/rust-sdk/Cargo.toml
    (cd blood && blood build oracle.sdk.main -o build/sdk-cases)
    python3 blood/oracle/sdk_check.py RUST_PROGRAM BLOOD_PROGRAM [SEED] [COUNT]

The groups are `requests` (lines of a client, most of them with a fault, whose error texts come from
serde), `answers` (lines of the agent) and `tools` (the choice of tools).
"""

from __future__ import annotations

import json
import random
import subprocess
import sys

FIELDS: dict[str, dict[str, str]] = {
    "prompt": {"message": "text", "images": "images", "streamingBehavior": "behavior"}, "steer": {"message": "text", "images": "images"},
    "follow_up": {"message": "text", "images": "images"}, "abort": {}, "clear_queue": {}, "new_session": {}, "get_state": {}, "get_messages": {},
    "get_entries": {"since": "text"}, "get_tree": {}, "get_last_assistant_text": {}, "get_session_stats": {}, "set_session_name": {"name": "text"},
    "set_model": {"provider": "text", "modelId": "text"}, "get_available_models": {"search": "text"}, "set_thinking_level": {"level": "text"},
    "get_available_thinking_levels": {}, "set_steering_mode": {"mode": "mode"}, "set_follow_up_mode": {"mode": "mode"}, "compact": {"customInstructions": "text"},
    "set_auto_compaction": {"enabled": "flag"}, "set_auto_retry": {"enabled": "flag"}, "bash": {"command": "text"}, "abort_bash": {}, "get_tools": {},
    "export_html": {"outputPath": "text"}, "switch_session": {"sessionPath": "text"}, "fork": {"entryId": "text"}, "get_fork_messages": {}, "ping": {},
}
TEXTS = ["", "hi", "a b", 'q"\\', "é\U0001f642", "\u0001"]
TOOLS = ["read", "write", "edit", "bash", "grep", "find", "ls", "mcp", "teleport", "", "*", "r*", "*i*", "m*p", "+grep", "-bash", "+", "-", "+mcp", "-mcp", "--x", "mcp__a", "+r*"]


def anything(r: random.Random, depth: int = 0) -> object:
    scalars: list[object] = [None, True, False, 0, -1, 7, 2**63, 1.5, 1e300, "", "x", *TEXTS]
    if depth > 1 or r.random() < 0.75:
        return r.choice(scalars)
    if r.random() < 0.5:
        return [anything(r, depth + 1) for _ in range(r.randint(0, 3))]
    return {r.choice(["type", "data", "mimeType", "steer", "all", "x"]): anything(r, depth + 1) for _ in range(r.randint(0, 3))}


def image(r: random.Random) -> object:
    if r.random() < 0.15:
        return [r.choice(TEXTS) if r.random() < 0.9 else anything(r) for _ in range(r.randint(0, 4))]
    out: dict[str, object] = {"type": "image", "data": "AA==", "mimeType": "image/png", "more": 1}
    for key in list(out):
        if r.random() < 0.15:
            del out[key]
        elif r.random() < 0.1:
            out[key] = anything(r)
    return shuffled(r, out)


def value(r: random.Random, kind: str) -> object:
    if r.random() < 0.15:
        return anything(r)
    if kind == "text":
        return r.choice(TEXTS)
    if kind == "flag":
        return r.random() < 0.5
    if kind == "images":
        return [image(r) for _ in range(r.randint(0, 3))]
    names = ["steer", "followUp", "follow_up", "x"] if kind == "behavior" else ["all", "one-at-a-time", "oneAtATime"]
    name = r.choice(names)
    return {name: r.choice([None, None, 1, "x"])} if r.random() < 0.15 else name


def shuffled(r: random.Random, members: dict[str, object]) -> dict[str, object]:
    keys = list(members)
    r.shuffle(keys)
    return {key: members[key] for key in keys}


def damaged(r: random.Random, line: str) -> str:
    if r.random() > 0.06 or not line:
        return line
    at = r.randrange(len(line))
    return line[:at] + r.choice(["", "{", "}", '"', ",", "x", "\\", "0"]) + line[at + r.randint(0, 2):]


def request(r: random.Random) -> str:
    kind = r.choice(list(FIELDS)) if r.random() < 0.95 else r.choice(["teleport", "", "Prompt"])
    members: dict[str, object] = {"type": kind}
    for key, wanted in FIELDS.get(kind, {}).items():
        if r.random() < 0.85:
            members[key] = value(r, wanted)
    if r.random() < 0.5:
        members["id"] = r.choice(TEXTS) if r.random() < 0.85 else anything(r)
    if r.random() < 0.2:
        members[r.choice(["message", "extra", "command", "name"])] = anything(r)
    if r.random() < 0.03:
        members["type"] = anything(r)
    return damaged(r, json.dumps(shuffled(r, members), ensure_ascii=r.random() < 0.5))


def answer(r: random.Random) -> str:
    members: dict[str, object] = {"type": r.choice(["response"] * 4 + ["agent_start", ""]), "command": "ping", "success": True}
    for key in ("id", "data", "error"):
        if r.random() < 0.5:
            members[key] = anything(r) if key == "data" or r.random() < 0.2 else r.choice(TEXTS)
    for key in ("command", "success", "type"):
        if r.random() < 0.06:
            members[key] = anything(r)
        elif r.random() < 0.06:
            del members[key]
    return damaged(r, json.dumps(members, ensure_ascii=r.random() < 0.5))


def tools(r: random.Random) -> str:
    return "|".join("-" if r.random() < 0.3 else " ".join(r.choice(TOOLS) for _ in range(r.randint(0, 4))) for _ in range(3))


def main() -> int:
    rust, blood = sys.argv[1:3]
    r = random.Random(int(sys.argv[3]) if len(sys.argv) > 3 else 1)
    count = int(sys.argv[4]) if len(sys.argv) > 4 else 20000
    failed = 0
    for group, make in (("requests", request), ("answers", answer), ("tools", tools)):
        lines = [make(r).replace("\n", " ") for _ in range(count)]
        text = ("\n".join(lines) + "\n").encode()
        outputs = [subprocess.run([program, group], input=text, capture_output=True, timeout=120, check=True).stdout.decode().split("\n") for program in (rust, blood)]
        wrong = [(line, a, b) for line, a, b in zip(lines, *outputs) if a != b]
        print(f"{'DIFF' if wrong else 'ok  '} {group}: {count} lines, {len(wrong)} differences")
        for line, a, b in wrong[:10]:
            print(f"  line  {line!r}\n  rust  {a!r}\n  blood {b!r}")
        failed |= bool(wrong) or len(outputs[0]) != len(outputs[1])
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
