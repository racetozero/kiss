#!/usr/bin/env python3
"""Write the input files of the `coding` oracles into a directory.

    python3 blood/oracle/coding_cases.py OUT_DIR [SEED] [SCALE]

`coding_check.sh` runs it. The same seed gives the same files. SCALE multiplies the number of cases.
"""

from __future__ import annotations

import json
import random
import sys
from pathlib import Path

import coding_resources as more

WORDS = ["a", "read", "Hello", " ", "é", "😀", "\n", "\t", '"', "\\", "/", "<b>", "&", "\x01", "漢字", "0", "{", "}", "…", "old_"]


def text(r: random.Random, most: int = 6) -> str:
    return "".join(r.choice(WORDS) for _ in range(r.randint(0, most)))


def value(r: random.Random, depth: int = 2):
    match r.choice(["text", "number", "bool", "null"] + (["list", "map"] if depth else [])):
        case "text":
            return text(r)
        case "number":
            return r.choice([0, 1, -1, 7, 2**53, 1.5, 0.1, 1e-7, 1e21, 123456.789, -0.0])
        case "bool":
            return r.random() < 0.5
        case "null":
            return None
        case "list":
            return [value(r, depth - 1) for _ in range(r.randint(0, 3))]
        case _:
            return {text(r, 2): value(r, depth - 1) for _ in range(r.randint(0, 3))}


def some(r: random.Random, make, chance: float = 0.4):
    return make() if r.random() < chance else None


def usage(r: random.Random) -> dict:
    out = {k: r.choice([0, 0, 5, 1200, 90000]) for k in ["input", "output", "cacheRead", "cacheWrite"]}
    if r.random() < 0.5:
        out["cacheReadAvailable"] = r.random() < 0.7
    if r.random() < 0.5:
        out["reasoning"] = r.randint(0, 9)
    out["totalTokens"] = r.choice([0, 0, 5000])
    out["cost"] = {k: r.choice([0, 0.25, 1e-6, 3, 1 / 7]) for k in ["input", "output", "cacheRead", "cacheWrite", "total"]}
    if r.random() < 0.3:
        out["cost"]["totalFromProvider"] = True
    return out


def block(r: random.Random, kinds: list[str]) -> dict:
    match r.choice(kinds):
        case "text":
            return {"type": "text", "text": text(r)} | ({"textSignature": "sig"} if r.random() < 0.2 else {})
        case "thinking":
            out = {"type": "thinking", "thinking": text(r)}
            if r.random() < 0.3:
                out["thinkingSignature"] = "s"
            if r.random() < 0.2:
                out["redacted"] = True
            return out
        case "image":
            return {"type": "image", "data": "aGk=", "mimeType": "image/png"}
        case _:
            name = r.choice(["read", "edit", "write", "bash", "odd<name>"])
            args = {"path": f"src/{r.randint(0, 5)}.rs"} if r.random() < 0.7 else {"command": text(r), "n": value(r, 1)}
            if r.random() < 0.1:
                args = value(r, 1)
            return {"type": "toolCall", "id": f"call_{r.randint(0, 12)}", "name": name, "arguments": args}


def message(r: random.Random) -> dict:
    stamp = r.randint(0, 10**9)
    match r.choice(["user", "user", "assistant", "assistant", "toolResult", "bashExecution", "custom", "branchSummary", "compactionSummary"]):
        case "user":
            content = text(r) if r.random() < 0.6 else [block(r, ["text", "image"]) for _ in range(r.randint(0, 3))]
            return {"role": "user", "content": content, "timestamp": stamp}
        case "assistant":
            out = {
                "role": "assistant",
                "content": [block(r, ["text", "thinking", "toolCall", "toolCall"]) for _ in range(r.randint(0, 4))],
                "api": r.choice(["openai-responses", "anthropic-messages"]),
                "provider": r.choice(["openai", "anthropic"]),
                "model": r.choice(["gpt-test", "claude <x>"]),
                "usage": usage(r),
                "stopReason": r.choice(["stop", "toolUse", "error", "aborted", "length", "pending"]),
            }
            if r.random() < 0.3:
                out["errorMessage"] = text(r)
            if r.random() < 0.3:
                out["responseId"] = "resp"
            return out | {"timestamp": stamp}
        case "toolResult":
            out = {
                "role": "toolResult",
                "toolCallId": f"call_{r.randint(0, 12)}",
                "toolName": r.choice(["read", "edit", "bash"]),
                "content": [block(r, ["text", "text", "image"]) for _ in range(r.randint(0, 3))],
            }
            if r.random() < 0.4:
                out["details"] = value(r)
            return out | {"isError": r.random() < 0.3, "timestamp": stamp}
        case "bashExecution":
            out = {"role": "bashExecution", "command": text(r), "output": text(r, 20)}
            if r.random() < 0.7:
                out["exitCode"] = r.choice([0, 1, -9])
            out |= {"cancelled": r.random() < 0.2, "truncated": r.random() < 0.2}
            if r.random() < 0.3:
                out["excludeFromContext"] = True
            return out | {"timestamp": stamp}
        case "custom":
            out = {"role": "custom", "customType": text(r, 2), "content": text(r), "display": r.random() < 0.5}
            if r.random() < 0.4:
                out["details"] = value(r)
            return out | {"timestamp": stamp}
        case "branchSummary":
            return {"role": "branchSummary", "summary": text(r), "fromId": "f", "timestamp": stamp}
        case _:
            return {"role": "compactionSummary", "summary": text(r), "tokensBefore": r.randint(0, 9), "timestamp": stamp}


def remote(r: random.Random) -> dict:
    items = [{"type": "compaction", "encrypted_content": "x"}, {"type": "message", "role": "user"}, {"no": "type"}, 5]
    r.shuffle(items)
    return {
        "remoteCompaction": {
            "version": r.choice([2, 2, 2, 1]),
            "provider": "openai-responses-compaction",
            "modelKey": r.choice(["openai:openai-responses:gpt-test"] * 4 + ["other"]),
            "replacementHistory": items[: r.randint(0, 4)] if r.random() < 0.3 else items,
        }
    }


def operation(r: random.Random) -> dict:
    pick = r.randint(0, 10**6)
    details = some(r, lambda: remote(r) if r.random() < 0.6 else value(r), 0.6)
    match r.choice(["message"] * 8 + ["batch", "model", "level", "usage", "compact", "compact", "branch", "branch", "root", "summary", "label", "name", "custom", "reopen", "fork_branch", "fork_from", "fork_like", "child"]):
        case "message":
            return {"op": "message", "message": message(r)}
        case "batch":
            return {"op": "batch", "messages": [message(r) for _ in range(r.randint(0, 3))], "name": text(r)}
        case "model":
            return {"op": "model", "provider": r.choice(["openai", "x"]), "model": text(r, 2)}
        case "level":
            return {"op": "level", "level": r.choice(["off", "minimal", "low", "medium", "high", "xhigh", "max"])}
        case "usage":
            return {"op": "usage", "kind": "recap", "provider": "p", "model": "m", "usage": usage(r), "note": some(r, lambda: text(r))}
        case "compact":
            return {"op": "compact", "summary": some(r, lambda: text(r, 9), 0.8) or "", "before": r.randint(0, 10**6), "tail": r.randint(0, 4), "usage": some(r, lambda: usage(r)), "details": details}
        case "branch":
            return {"op": "branch", "pick": pick}
        case "root":
            return {"op": "root"} if r.random() < 0.3 else {"op": "branch", "pick": pick}
        case "summary":
            return {"op": "summary", "from": pick, "pick": some(r, lambda: r.randint(0, 10**6), 0.7), "summary": text(r), "usage": some(r, lambda: usage(r)), "details": details}
        case "label":
            return {"op": "label", "pick": pick, "label": some(r, lambda: text(r), 0.8)}
        case "name":
            return {"op": "name", "name": text(r)}
        case "custom":
            return {"op": "custom", "kind": text(r, 2), "data": some(r, lambda: value(r), 0.7)}
        case "reopen":
            return {"op": "reopen", "release": r.random() < 0.5}
        case "fork_branch":
            return {"op": "fork_branch", "pick": some(r, lambda: pick, 0.6), "include": r.random() < 0.5}
        case name:
            return {"op": name}


STAMPS = [
    "2026-01-01T00:00:00Z",
    "2026-01-01T00:00:00.123Z",
    "2025-06-30T23:59:59.999999999+05:30",
    "2025-06-30 12:00:00,5-08",
    "20250630T120000Z",
    "2025-12-31T23:59:60Z",
    "2025-06-30T12:00+01:00[Europe/Berlin]",
]


def foreign_entry(r: random.Random, ids: list[str], kept: set[str]) -> dict:
    """An entry as another program may write it: with other orders, more members and old forms."""
    name = r.choice([f"{r.randrange(2**32):08x}", f"{r.randrange(2**32):08x}", f"s{len(ids)}", f"an-id-that-is-longer-than-usual-in-kiss-{len(ids)}"])
    above = r.choice(ids[-3:]) if ids and r.random() < 0.95 else r.choice([None, "missing"])
    repeats = bool(ids) and r.random() < 0.04
    if repeats:
        # Without a parent: a repeated id can make a circle, and the Rust build then never ends. The
        # id must also not be the first kept one of a compaction, and not that of a compaction with a
        # first kept one: when the kept entry is then behind its compaction, the Rust build stops with
        # an index fault. The Blood build opens all of these files.
        name, above = r.choice([i for i in ids if i not in kept] or ["again"]), None
    base = {"id": name, "parentId": above, "timestamp": r.choice(STAMPS)}
    kind = r.choice(["message"] * 8 + ["model_change", "thinking_level_change", "usage", "compaction", "compaction", "branch_summary", "custom", "custom_message", "label", "session_info"])
    match kind:
        case "message":
            body = {"message": message(r)}
        case "model_change":
            body = {"provider": "openai", "modelId": "gpt-test"}
        case "thinking_level_change":
            body = {"thinkingLevel": r.choice(["off", "high", "max"])}
        case "usage":
            body = {"kind": "k", "provider": "p", "model": "m", "usage": usage(r), "note": some(r, lambda: text(r))}
        case "compaction":
            body = {"summary": text(r), "tokensBefore": r.randint(0, 9)}
            if r.random() < 0.6 and not repeats:
                body["firstKeptEntryId"] = r.choice(ids + ["missing"])
                kept.add(body["firstKeptEntryId"])
            if r.random() < 0.5:
                body["retainedTail"] = [message(r) for _ in range(r.randint(0, 2))]
            if r.random() < 0.5:
                body["details"] = remote(r)
        case "branch_summary":
            body = {"fromId": "x", "summary": text(r), "usage": some(r, lambda: usage(r)), "details": some(r, lambda: value(r))}
        case "custom":
            body = {"customType": "c", "data": value(r)}
        case "custom_message":
            body = {"customType": "c", "content": text(r) if r.random() < 0.5 else [block(r, ["text", "image"])], "display": r.random() < 0.5, "details": value(r)}
        case "label":
            body = {"targetId": r.choice(ids + ["missing"]), "label": some(r, lambda: text(r), 0.7)}
        case _:
            body = {"name": some(r, lambda: text(r), 0.8)}
    out = {"type": kind} | base | body
    if r.random() < 0.25:
        out |= {f"x{i}{text(r, 1)}": value(r) for i in range(r.randint(1, 20 if r.random() < 0.1 else 3))}
    if r.random() < 0.3:
        members = list(out.items())
        r.shuffle(members)
        out = dict(members)
    ids.append(name)
    return out


def damage(r: random.Random, entry: dict) -> str:
    """The line of an entry with one fault."""
    line = json.dumps(entry, ensure_ascii=r.random() < 0.5)
    match r.randint(0, 6):
        case 0:
            return line[: r.randint(1, len(line) - 1)].rstrip() or "{"
        case 1:
            return json.dumps(entry | {"type": r.choice(["note", 5, None])})
        case 2:
            key = r.choice([k for k in entry])
            return json.dumps({k: v for k, v in entry.items() if k != key})
        case 3:
            key = r.choice([k for k in entry if k != "type"])
            return json.dumps(entry | {key: r.choice([5, "text", True, [], {}, None, -1, 1.5])})
        case 4:
            return line + r.choice(["x", "}", ",", " {}"])
        case 5:
            return r.choice(["null", "[]", "5", '"text"', "{}", "nul", "﻿{}"])
        case _:
            return line.replace('"', "", 1)


def foreign_file(r: random.Random) -> bytes:
    header = {"type": "session", "version": 3, "id": f"foreign-{r.randrange(10**9)}", "timestamp": r.choice(STAMPS), "cwd": r.choice(["/work", "/none/such", ""])}
    if r.random() < 0.3:
        header["parentSession"] = "/a/b.jsonl"
    if r.random() < 0.3:
        header["branchedFrom"] = value(r)
    if r.random() < 0.15:
        header = r.choice([{k: v for k, v in header.items() if k != r.choice(list(header))}, header | {"version": r.choice([-1, "3", 2**32, 1])}, header | {"id": 5}])
    lines = [json.dumps(header, ensure_ascii=False)]
    if r.random() < 0.1:
        lines.insert(0, r.choice(["", " \t", " "]))
    ids: list[str] = []
    kept: set[str] = set()
    faults = r.choice([0, 0, 0.1])
    for _ in range(r.randint(0, 25)):
        entry = foreign_entry(r, ids, kept)
        lines.append(damage(r, entry) if r.random() < faults else json.dumps(entry, ensure_ascii=r.random() < 0.5))
        if r.random() < 0.05:
            lines.append(r.choice(["", "   ", " "]))
    data = r.choice(["\n", "\n", "\n", "\r\n"]).join(lines).encode()
    match r.randint(0, 9):
        case 0:
            return data
        case 1:
            # Half a character is not UTF-8. See the next case for why it does not go with bad lines.
            cut = data[: r.randint(0, len(data))]
            return cut.decode(errors="ignore").encode() if faults else cut
        case 2:
            # Rust prints its warnings while it reads, also for a file that it then cannot open. The
            # Blood build hands them over with the session, so a file has bad lines or bad bytes.
            return data + b"\n\xff\xfe\n" if r.random() < 0.3 and not faults else data + b"\n\n"
        case _:
            return data + b"\n"


def main() -> None:
    out = Path(sys.argv[1])
    r = random.Random(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
    scale = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
    out.mkdir(parents=True, exist_ok=True)

    def write(name: str, lines: list[str]) -> None:
        (out / name).write_text("".join(f"{line}\n" for line in lines))

    cases = []
    for index in range(int(400 * scale)):
        memory = index % 8 != 0
        cases.append(json.dumps({"memory": memory, "ops": [operation(r) for _ in range(r.randint(1, 40))]}))
    write("sessions.jsonl", cases)

    for index in range(int(1500 * scale)):
        folder = out / "foreign" / f"{index // 100:03}" / "--work--"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"{index:05}.jsonl").write_bytes(foreign_file(r))
    write("references.txt", ["foreign-1", "foreign-", "none", "foreign-12"])

    parts = ["2026", "-", "02", "29", "T", " ", "t", "10", ":", "59", "60", "23", "24", ".", ",", "5", "123456789", "0", "Z", "z", "+", "05", "[UTC]", "[]", "31", "12", "00"]
    brackets = ["UTC", "Europe/Berlin", "Etc/GMT+5", "_a.b/c", "a//b", "a/", "/a", "Europe/2026", "+01", "+01:30", "-0130", "+01:30:15", "+013015", "+26", "+1", "u-ca=gregory", "u-ca=a-b1", "k=", "=v", "k=a--b", "k=a-", "K=v", "-k=v", "1k=v", "k/j=v", "a.b=v", "k=v=w", "k=v_w", "", " "]
    stamps = list(STAMPS)
    for _ in range(int(20000 * scale)):
        base = r.choice(STAMPS)
        match r.randint(0, 4):
            case 4:
                stamps.append("2025-06-30T12:00+01:00" + "".join(f"[{r.choice(['', '', '!'])}{r.choice(brackets)}]" for _ in range(r.randint(1, 3))))
            case 0:
                stamps.append("".join(r.choice(parts) for _ in range(r.randint(1, 12))))
            case 1:
                at = r.randint(0, len(base) - 1)
                stamps.append(base[:at] + base[at + 1 :])
            case 2:
                at = r.randint(0, len(base))
                stamps.append(base[:at] + r.choice(parts) + base[at:])
            case _:
                stamps.append(f"{r.randint(1970, 9998):04}-{r.randint(1, 13):02}-{r.randint(1, 31):02}{r.choice('T t')}{r.randint(0, 24):02}:{r.randint(0, 60):02}:{r.randint(0, 61):02}{r.choice(['', '.5', ',123456', '.1234567891'])}{r.choice(['Z', '+02', '-0330', '+05:30', '+25:59:59', '', '-26'])}")
    write("times.txt", stamps)

    for index in range(int(300 * scale)):
        more.resource_tree(r, out / "resources" / f"{index:04}", text)
    write("talks.jsonl", [json.dumps(more.talk(r, text, message, usage)) for _ in range(int(1500 * scale))])
    write("live.jsonl", [json.dumps(more.live_case(r, text, usage)) for _ in range(int(400 * scale))])
    write("headers.jsonl", [json.dumps(more.front_matter(r)) for _ in range(int(20000 * scale))])
    write("inputs.jsonl", [json.dumps(more.typed(r)) for _ in range(int(20000 * scale))])


if __name__ == "__main__":
    main()
