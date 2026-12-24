"""Scripted runs of Cursor: what the server sends, and the results of the tools that it asks for."""

import json
import random
import struct
from pathlib import Path


def varint(value: int) -> bytes:
    value &= (1 << 64) - 1
    out = b""
    while value >= 128:
        out += bytes([value & 127 | 128])
        value >>= 7
    return out + bytes([value])


def field(number: int, value) -> bytes:
    """One field of a Protobuf message. A default value is left out, as proto3 does."""
    if isinstance(value, bytes):
        return varint(number << 3 | 2) + varint(len(value)) + value
    if isinstance(value, str):
        return field(number, value.encode()) if value else b""
    return varint(number << 3) + varint(int(value)) if value else b""


def proto_value(value) -> bytes:
    """A JSON value as `google.protobuf.Value`. Only one member, because Rust keeps no order."""
    if value is None:
        return b"\x08\x00"
    if isinstance(value, bool):
        return bytes([0x20, value])
    if isinstance(value, (int, float)):
        return b"\x11" + struct.pack("<d", value)
    if isinstance(value, str):
        return field(3, value.encode())
    if isinstance(value, list):
        return field(6, b"".join(field(1, proto_value(item)) for item in value))
    return field(5, b"".join(field(1, field(1, key) + field(2, proto_value(item))) for key, item in value.items()))


def framed(*messages: bytes) -> str:
    return "".join((b"\x00" + struct.pack(">I", len(m)) + m).hex() for m in messages)


def update(kind: int, inner: bytes) -> bytes:
    return field(1, field(kind, inner))


def text(value: str) -> bytes:
    return update(1, field(1, value))


ENDED = update(14, b"")


def tool(number: int, kind: int, args: bytes) -> bytes:
    return field(2, field(1, number) + field(kind, args) + field(15, f"exec-{number}"))


FILES = {"src/a-1-b.rs": "one\ntwo", "lib.rs": "fn main() {}\n", "docs/read me.md": "x\n", "empty.txt": "", "long.txt": "é" * 40 + "\n" * 5}
PATHS = [*FILES, "src", ".", "missing.rs", "", "./lib.rs", "/etc/hosts-missing"]


def grep_text(r: random.Random) -> str:
    lines = []
    for _ in range(r.randint(0, 5)):
        path = r.choice(PATHS)
        lines.append(r.choice([f"{path}:{r.randint(1, 40)}:let x = y:2:z", f"{path}-{r.randint(1, 40)}-around - it", path, f"{path}:{r.randint(0, 9)}", "a-1-b.rs", "", "just text", f"{path}:99999999999:x"]))
    return r.choice(["", "", "No matches found", "(no output)", "rg: not found"]) if not lines else "\n".join(lines) + r.choice(["", "", "\n\n[Match limit reached.]", "\n\n "])


def request(r: random.Random, number: int) -> tuple[bytes, str]:
    """A tool request, and a text that fits as its result."""
    kind = r.choice(["mcp", "mcp", "shell", "stream", "read", "write", "grep", "grep", "grep", "ls", "odd"])
    call = r.choice([f"call-{number}", f"call-{number}", ""])
    if kind == "mcp":
        value = r.choice([{"path": "a"}, 1, -2, 1.5, 1e300, "x", None, True, [1, "b", None], {"a": {"b": [2.5]}}, ""])
        raw = proto_value(value) if r.random() < 0.85 else r.choice([b"plain text", b"\x0f\x01", b""])
        args = field(1, r.choice(["mcp_kiss_read", "read", "bash"])) + field(2, field(1, "arg") + field(2, raw)) + field(3, call) + field(4, "kiss") + field(5, r.choice(["", "mcp_kiss_read", "read"]))
        return tool(number, 11, args), r.choice(["done", "", "two\nlines"])
    if kind in ("shell", "stream"):
        args = field(1, "date") + field(2, r.choice(["", "workspace"])) + field(3, r.choice([0, 1500, 2000, -1])) + field(4, call) + field(14, r.choice([0, 900, 5000]))
        return tool(number, 2 if kind == "shell" else 14, args), r.choice(["out\n", ""])
    if kind == "read":
        args = field(1, r.choice(PATHS)) + field(2, call) + field(4, r.choice([0, 3, -1])) + field(5, r.choice([0, 10])) + field(8, r.choice([0, 0, 4]))
        return tool(number, 7, args), r.choice(["one\ntwo", "éé éé é", "a\nb\n\n[Showing lines 1-2 of 9. Use offset=3 to continue.]", "x\n\n[More lines remain. Use offset=3 to continue.]", "x\n\n[Other to continue.]", ""])
    if kind == "write":
        content = r.choice(["hello\n", "a\nb", "", "é"])
        body = field(2, content) if r.random() < 0.6 else field(5, r.choice([content.encode() or b"z", b"\xff\x00"]))
        return tool(number, 3, field(1, "out.txt") + body + field(3, call)), "written"
    if kind == "grep":
        args = field(1, r.choice(["", "", "x'y", "fn main"]))
        for tag, values in [(2, ["src", ".", "it's", "src/"]), (3, ["*.rs", "**/*"]), (4, ["content", "files_with_matches", "count", "files_with_matches", "odd"]), (5, [2, -1]), (6, [3]), (7, [1]), (8, [1]), (10, [5, -1])]:
            if r.random() < 0.4:
                args += field(tag, r.choice(values))
        return tool(number, 5, args + field(14, call)), grep_text(r)
    if kind == "ls":
        return tool(number, 8, field(1, r.choice(PATHS)) + field(3, call)), r.choice(["nested/\nfile.rs\n\n[1 entries limit reached]", "(empty directory)", "", "a\nb/"])
    return tool(number, r.choice([4, 9, 23]), b""), ""


def cases(r: random.Random, count: int) -> list[dict]:
    out = []
    for number in range(count):
        tools = r.choice([["bash", "read", "write"], ["bash", "read", "write", "grep", "find", "ls"], ["read"], ["bash"], []])
        messages = []
        for _ in range(r.randint(0, 3)):
            messages.append({"role": "user", "content": r.choice(["old", "", "é \"q\""]), "timestamp": 0})
            reply = [{"type": "text", "text": r.choice(["", "said"])}, {"type": "thinking", "thinking": "t"}, {"type": "toolCall", "id": "c1", "name": "read", "arguments": {"path": "x", "n": 1.5}}]
            messages.append({"role": "assistant", "content": r.sample(reply, r.randint(0, 3)), "api": "a", "provider": r.choice(["cursor", "p"]), "model": "m", "responseId": "cursor:none", "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}, "stopReason": "stop", "timestamp": 0})
            if r.random() < 0.5:
                messages.append({"role": "toolResult", "toolCallId": "c1", "toolName": "read", "content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}], "isError": r.random() < 0.3, "timestamp": 0})
        if r.random() < 0.85:
            messages.append({"role": "user", "content": r.choice(["new", [{"type": "text", "text": "look"}, {"type": "image", "data": "AAECAw==", "mimeType": "image/png"}, {"type": "text", "text": "here"}], [{"type": "image", "data": "%%", "mimeType": "image/png"}]]), "timestamp": 0})

        # The first message is one exchange. Each step says how many more follow from it.
        steps, results = [], []
        if r.random() < 0.3:
            steps.append({"blobs": True})
        opening = [text(r.choice(["hi ", "", "é"])) for _ in range(r.randint(0, 2))]
        if r.random() < 0.4:
            opening.append(update(4, field(1, "thinking")))
        opening.append(update(8, field(1, r.choice([5, -5]))))
        steps.append({"send": framed(*opening, tool(8, 10, b"")), "wait": 1})
        extras = [(field(4, field(1, 3) + field(3, field(1, b"id") + field(2, b"data"))), 1), (field(4, field(2, field(1, b"id"))), 1), (field(3, field(1, b"x")), 0), (tool(7, 36, field(1, "kiss")), 1), (field(9, b"\x08\x01"), 0), (field(4, b""), 0)]
        extras += [(field(7, field(1, 5) + field(kind, b"")), 1) for kind in (2, 3, 4, 5, 6, 7, 9)]
        for message, answers in r.sample(extras, r.randint(0, 4)):
            steps.append({"send": framed(message, text("t")) if answers == 0 else framed(message), "wait": answers})
        for index in range(r.randint(0, 3)):
            message, result = request(r, 10 + index)
            before = [text("x")] * r.randint(0, 1) + [update(4, field(1, "y"))] * r.randint(0, 1)
            steps.append({"send": framed(*before, message), "wait": 1})
            blocks = [{"type": "text", "text": result}] + ([{"type": "image", "data": "AAEC", "mimeType": "image/png"}] if r.random() < 0.15 else [])
            results.append({"content": blocks, "isError": r.random() < 0.2})
        end = r.choice([framed(text("bye"), ENDED)] * 5 + ["END", "ERROR", "BAD", framed(text("cut")), framed(field(7, field(8, b""))), framed(field(7, field(12, b"")))])
        flags = {"END": b"{}", "ERROR": b'{"error":{"code":"internal","message":"no"}}', "BAD": b"not json"}
        if end in flags:
            end = framed(text("last")) + (b"\x02" + struct.pack(">I", len(flags[end])) + flags[end]).hex()
        steps.append({"send": end, "wait": 0})

        options = {"credential": "test-key", "reasoning": r.choice(["off", "minimal", "low", "medium", "high", "xhigh", "max"]), "fastMode": r.random() < 0.3}
        if r.random() < 0.5:
            options["sessionId"] = f"session-{number}"
        name = r.choice(["auto", "auto", "gpt-5.5", "cursor-grok-4.5-high"])
        default = field(1, field(1, r.choice(["cursor-grok-4.5-high", "gpt-5.5"])) + field(4, r.choice(["", "Grok"])) + field(7, r.choice([0, 1])))
        case = {
            "model": {"id": name, "name": "Name", "api": "cursor-agent", "provider": "cursor", "baseUrl": "", "reasoning": True, "input": ["text", "image"], "contextWindow": 200000, "maxTokens": 1000},
            "system": r.choice([None, "Be exact.", " \n"]), "messages": messages, "tools": [{"name": t, "description": "d " + t, "parameters": {"type": "object", "properties": {"p": {"type": "string", "n": [1, None]}}}} for t in tools],
            "options": options, "steps": steps, "results": results, "defaultModel": (default if r.random() < 0.9 else r.choice([b"", field(1, field(1, "auto"))])).hex(),
        }
        if r.random() < 0.03:
            case["refuse"] = True
        out.append(case)
    return out


def write(folder: Path, r: random.Random, count: int) -> None:
    (folder / "cursor.jsonl").write_text("".join(json.dumps(case) + "\n" for case in cases(r, count)))
    for path, body in FILES.items():
        target = folder / "cursor-files" / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(body)
