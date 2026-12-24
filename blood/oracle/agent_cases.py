"""Writes the cases that `agent_check.sh` gives to the Rust crate and to the Blood package.

    agent_cases.py DIRECTORY SEED CONVERSATIONS TEXTS [--engines]

`--engines` adds the cases that need the packages `schema` and `textdiff`: loose and invalid
arguments, and the edit tool.
"""

import json
import random
import sys
from pathlib import Path

import ai_cases as base

ENGINES = "--engines" in sys.argv
MODEL = {"api": "fake", "provider": "fake", "id": "m1"}


def dump(path: Path, rows: list) -> None:
    path.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows))


def agent_message(r: random.Random) -> dict:
    kind = r.choice(["provider", "provider", "provider", "bash", "custom", "branch", "compaction"])
    if kind == "provider":
        return base.message(r, MODEL)
    stamp = {"timestamp": r.randint(0, 50)}
    if kind == "bash":
        out = {"role": "bashExecution", "command": base.text(r), "output": base.text(r)}
        base.maybe(r, out, "exitCode", lambda: r.choice([0, 1, -9, 255]))
        out |= {"cancelled": r.random() < 0.3, "truncated": r.random() < 0.3}
        base.maybe(r, out, "fullOutputPath", lambda: "/tmp/x")
        base.maybe(r, out, "excludeFromContext", lambda: r.random() < 0.7)
        return out | stamp
    if kind == "custom":
        content = base.text(r) if r.random() < 0.5 else [base.block(r, ["text", "image"]) for _ in range(r.randint(0, 2))]
        out = {"role": "custom", "customType": "note", "content": content, "display": r.random() < 0.5}
        base.maybe(r, out, "details", lambda: base.value(r))
        return out | stamp
    if kind == "branch":
        return {"role": "branchSummary", "summary": base.text(r), "fromId": "ab12"} | stamp
    return {"role": "compactionSummary", "summary": base.text(r), "tokensBefore": r.choice([0, 7, 2**64 - 1])} | stamp


def damaged(r: random.Random, m: dict) -> dict:
    """One member is missing or has a value of another type."""
    m = dict(m)
    key = r.choice(list(m))
    if r.random() < 0.4:
        del m[key]
    else:
        m[key] = r.choice([None, True, 5, -5, 2.5, 3_000_000_000, "text", [], {}, [1], {"a": 1}])
    return m


def tool_call(r: random.Random, index: int, name: str, args: dict, can_fail: bool = True) -> dict:
    out = {"type": "toolCall", "id": f"call_{index}", "name": name, "arguments": args}
    if can_fail and r.random() < 0.03:
        out["argumentsError"] = "expected value at line 1 column 1"
    return out


def typed_args(r: random.Random, index: int) -> dict:
    """Arguments as models write them: right, nearly right and wrong."""
    args: dict = {"value": r.choice([f"v{index}", f"v{index}", 7, 2.5, True, None, {"text": 42}, ["x"]])}
    base.maybe(r, args, "count", lambda: r.choice([3, "3", "3.7", "many", 3.0, 3.5, None, True, " 4 "]))
    base.maybe(r, args, "paths", lambda: r.choice([["a"], "a", [1, None], None, {}, []]))
    base.maybe(r, args, "force", lambda: r.choice([True, "true", "yes", 1, 0, 2, None]))
    base.maybe(r, args, "mode", lambda: r.choice(["a", "c", 1, "1", None]))
    base.maybe(r, args, "other", lambda: base.value(r), 0.2)
    if r.random() < 0.1:
        del args["value"]
    return args


def quick_call(r: random.Random, index: int) -> dict:
    """A call that ends at once."""
    if ENGINES and r.random() < 0.4:
        return tool_call(r, index, "typed", typed_args(r, index))
    name = r.choice(["echo", "echo", "chatty", "fail", "finish", "empty", "rich", "missing", "alone"])
    args = {"value": f"v{index}"}
    if name == "echo" and r.random() < 0.2:
        args = {"old": f"v{index}"}
    if name == "rich":
        args |= {
            "content": [base.block(r, ["text", "image"]) for _ in range(r.randint(0, 2))],
            "details": base.value(r), "isError": r.random() < 0.3, "terminate": r.random() < 0.3,
            "usage": base.usage(r) if r.random() < 0.5 else None,
        }
    return tool_call(r, index, name, args)


def waits(r: random.Random, count: int, limit: int) -> list[int]:
    """Times for a batch whose calls all end at least 40 ms apart."""
    while True:
        times = [r.randint(1, 8) * 40 for _ in range(count)]
        busy: list[int] = []
        ends = []
        now = 0
        for ms in times:
            if len(busy) == limit:
                now = min(busy)
                busy.remove(now)
            busy.append(now + ms)
            ends.append(now + ms)
        if len(set(ends)) == count:
            return times


def conversation(r: random.Random) -> dict:
    case = {
        "system": base.text(r), "level": r.choice(["off", "low", "high", "max"]), "sequential": r.random() < 0.3,
        "history": [agent_message(r) for _ in range(r.randint(0, 4))],
        "prompts": None if r.random() < 0.15 else [agent_message(r) for _ in range(r.randint(0, 2))],
        "tools": ["echo", "alone", "wait", "chatty", "fail", "finish", "empty", "rich", "typed"],
    }
    if r.random() < 0.1:
        case["tools"] = ["echo"]
    base.maybe(r, case, "maxTokens", lambda: 900, 0.2)
    base.maybe(r, case, "temperature", lambda: r.choice([0.5, 1.0]), 0.2)
    base.maybe(r, case, "fast", lambda: True, 0.2)
    base.maybe(r, case, "session", lambda: "s1", 0.2)
    base.maybe(r, case, "input", lambda: [base.value(r)], 0.1)
    base.maybe(r, case, "limit", lambda: r.choice([0, 1, 2, 3]), 0.4)
    limit = max(1, case.get("limit", 32))

    index = 0
    timed = set()  # calls that must run, because the times of a full batch count on them
    answers = []
    for _ in range(r.randint(1, 4)):
        m = {
            "content": [base.block(r, ["text", "thinking"]) for _ in range(r.randint(0, 2))], "api": "fake", "provider": "fake",
            "model": "m1", "usage": base.usage(r), "stopReason": "stop", "timestamp": 7,
        }
        shape = r.random()
        if shape < 0.35:
            # Calls that end at once run in one batch only when their order is fixed.
            count = r.randint(1, 4) if case["sequential"] or limit == 1 else 1
            m["content"] += [quick_call(r, index + i) for i in range(count)]
        elif shape < 0.55:
            count = r.randint(2, 5)
            times = waits(r, count, limit)
            is_full = count > limit
            if is_full:
                timed |= {index + i for i in range(count)}
            m["content"] += [tool_call(r, index + i, "wait", {"value": f"v{index + i}", "ms": ms}, not is_full) for i, ms in enumerate(times)]
            if not is_full and r.random() < 0.3:
                m["content"].insert(r.randint(0, len(m["content"])), tool_call(r, index + count, "missing", {}))
                count += 1
        else:
            count = 0
        index += count
        if count:
            m["stopReason"] = r.choices(["toolUse", "stop", "length", "error", "aborted"], [12, 2, 2, 1, 1])[0]
        elif r.random() < 0.1:
            m["stopReason"] = r.choice(["length", "error", "aborted"])
        if m["stopReason"] in ("error", "aborted"):
            m["errorMessage"] = base.text(r)
        answers.append({"message": m, "start": r.random() < 0.8, "pieces": r.random() < 0.6, "lost": r.random() < 0.03})
    if r.random() < 0.9:
        done = {"content": [{"type": "text", "text": "done"}], "api": "fake", "provider": "fake", "model": "m1", "usage": base.usage(r),
                "stopReason": "stop", "timestamp": 7}
        answers.append({"message": done, "start": True, "pieces": True})
    case["answers"] = answers

    for name in ["steering", "followUps"]:
        if r.random() < 0.4:
            case[name] = [[agent_message(r) for _ in range(r.randint(0, 2))] for _ in range(r.randint(1, 3))]
    hooks: dict = {}
    some = f"v{r.randint(0, max(index, 1))}"
    base.maybe(r, hooks, "credentialError", lambda: "token refresh failed: invalid_grant", 0.03)
    base.maybe(r, hooks, "cancelBefore", lambda: some, 0.06)
    base.maybe(r, hooks, "cancelAfter", lambda: some, 0.06)
    base.maybe(r, hooks, "cancelGeneration", lambda: r.randint(0, 2), 0.04)
    base.maybe(r, hooks, "cancelTurn", lambda: r.randint(0, 2), 0.04)
    base.maybe(r, hooks, "stopAfter", lambda: r.randint(1, 6), 0.08)

    def block() -> dict:
        out = {"block": r.random() < 0.8, "terminate": r.random() < 0.4}
        base.maybe(r, out, "reason", lambda: "not allowed", 0.6)
        return out

    def after() -> dict:
        out: dict = {}
        base.maybe(r, out, "content", lambda: [base.block(r, ["text", "image"]) for _ in range(r.randint(0, 2))])
        base.maybe(r, out, "details", lambda: base.value(r))
        base.maybe(r, out, "isError", lambda: r.random() < 0.5)
        base.maybe(r, out, "usage", lambda: base.usage(r))
        base.maybe(r, out, "terminate", lambda: r.random() < 0.7)
        return out

    def update() -> dict | None:
        if r.random() < 0.4:
            return None
        out: dict = {"notify": r.random() < 0.5}
        base.maybe(r, out, "context", lambda: {"system": "new", "messages": [agent_message(r) for _ in range(r.randint(0, 2))],
                                               "tools": r.choice([["echo"], case["tools"]])}, 0.3)
        base.maybe(r, out, "model", lambda: "m2", 0.3)
        base.maybe(r, out, "level", lambda: r.choice(["low", "xhigh"]))
        base.maybe(r, out, "fast", lambda: r.random() < 0.5)
        return out

    if r.random() < 0.3:
        hooks["block"] = {f"v{i}": block() for i in range(index) if i not in timed and r.random() < 0.4}
    if r.random() < 0.3:
        hooks["after"] = {f"v{i}": after() for i in range(index) if r.random() < 0.5}
    if r.random() < 0.3:
        hooks["generations"] = [update() for _ in range(3)]
    if r.random() < 0.3:
        hooks["turns"] = [update() for _ in range(3)]
    case["hooks"] = hooks
    return case


def histories(r: random.Random, count: int) -> list[list[dict]]:
    out = []
    for _ in range(count):
        messages = [agent_message(r) for _ in range(r.randint(0, 6))]
        ids = [b["id"] for m in messages if m["role"] == "assistant" for b in m["content"] if b["type"] == "toolCall"]
        for m in messages:
            if m["role"] == "toolResult" and ids and r.random() < 0.7:
                m["toolCallId"] = r.choice(ids)
        out.append(messages)
    return out


PIECES = ["a", "word ", "é", "🙂", "\n", "\n", "\n\n", " ", "\t", "\r\n", " ", " ", "x" * 9, "\u0085"]


def shaped_text(r: random.Random, most: int = 60) -> str:
    return "".join(r.choice(PIECES) for _ in range(r.randint(0, most)))


def text_rows(r: random.Random, count: int) -> list[dict]:
    return [{"text": shaped_text(r), "lines": r.randint(0, 12), "bytes": r.choice([0, 1, 3, 9, 30, 60, 120, 40000, 7_000_000])} for _ in range(count)]


def bash(command: str, **more) -> dict:
    outside = {k: more.pop(k) for k in ["cancelMs", "progress"] if k in more}
    return {"tool": "bash", "args": {"command": command} | more} | outside


def awkward_bytes(r: random.Random) -> list[int]:
    parts = [b"ok", b"\n", b"\xff", b"\xc3\xa9", b"\xf0\x9f\x99\x82", b"\xf0\x9f\x99", b"\xe2\x82", b"\xed\xa0\x80", b"\xc0\x80", b"\xf4\x90\x80\x80", b"\x80", b"\x00",
             b"\r\n", b"\r", b" "]
    return list(b"".join(r.choice(parts) for _ in range(r.randint(0, 60))))


def tool_rows(r: random.Random) -> list[dict]:
    rows = [
        {"name": "output", "files": {"sub/f.txt": "in sub"}, "calls": [
            bash("echo out"), bash("echo err 1>&2"), bash("echo out; sleep 0.1; echo err 1>&2; sleep 0.1; echo out"), bash("true"),
            bash("exit 3"), bash("echo boom; exit 3"), bash("printf no-newline; exit 1"), bash("kill -9 $$"), bash("echo x; kill -TERM $$"),
            bash("printf ' \\n\\t\\n'"), bash("cat f.txt", cwd="sub"), bash("cat f.txt", cwd="sub/"), bash("pwd", cwd="/"), bash("echo hi", cwd="missing"),
            bash("echo hi", cwd="sub/f.txt"), bash("cat"), bash("read x; echo \"[$x]\""), bash("echo $0; echo $#"), bash(""), bash("nonexistent-command-x 2>/dev/null"),
            bash("echo 'a\nb'\necho $LINENO"), bash("printf 'a\\0b'"), bash("echo nul \u0000 byte"), bash("echo é🙂"), bash("[ -t 0 ] || echo no terminal"),
            bash("ps -o pgid= -p $$ | tr -d ' ' | grep -qx $$ && echo own group"), bash("trap '' PIPE; echo ok"), bash("yes | head -n 3"),
            bash("exec 1>&-; exec 2>&-; exit 4"), {"tool": "bash", "args": {}}, bash("umask; ulimit -c")]},
        {"name": "limits", "files": {}, "calls": [
            bash("sleep 5", timeout=0.3), bash("echo first; sleep 5", timeout=0.4), bash("echo x", timeout=0), bash("echo x", timeout=-2), bash("echo x", timeout=30),
            bash("sleep 0.1; echo late", timeout="0.01"), bash("echo x; sleep 5", timeout=1), bash("(sleep 5) & exit 0", timeout=0.4),
            bash("(sleep 5) & echo started; exit 7", timeout=0.4), bash("trap '' TERM INT HUP; echo stubborn; sleep 5", timeout=0.4),
            bash("sleep 5", cancelMs=200), bash("echo first; sleep 5", cancelMs=300), bash("echo x; sleep 5", cancelMs=0),
            bash("(sleep 0.3; echo child) & echo parent")]},
        {"name": "long", "files": {"big": {"text": "line of text\n", "times": 200_000}, "wide": {"text": "é🙂", "times": 60_000}}, "calls": [
            bash("cat big"), bash("cat wide"), bash("cat wide; echo; echo end"), bash("cat wide; printf '\\n\\n \\n'"), bash("cat big; exit 2"), bash("cat big 1>&2"),
            bash("cat big; sleep 5", timeout=1), bash("cat big wide big"), bash("yes '' | head -n 3000"), bash("yes '' | head -n 1999"), bash("yes '' | head -n 2000"),
            bash("seq 1 1999"), bash("seq 1 2000"), bash("seq 1 2001"), bash("printf '%051200d' 0"), bash("printf '%051201d' 0"), bash("printf '%051199d\\n' 0"),
            bash("printf '%051200d\\n' 0"), bash("printf '%051201d\\n' 0"), bash("printf '%051202d\\n\\n' 0"), bash("printf '%051100d\\n' 0; seq 1 50"),
            bash("printf '%0100000d\\n' 0; seq 1 1990"), bash("printf '%0100000d\\n' 0; seq 1 2100"), bash("for i in 1 2 3 4 5; do printf '%020000d\\n' $i; done")]},
        # Partial results come at most every 100 ms, so these sleep longer between two outputs.
        {"name": "progress", "files": {}, "calls": [
            bash("echo a; sleep 0.3; echo b; sleep 0.3", progress=True), bash("sleep 0.3; echo late; sleep 0.3", progress=True),
            bash("seq 1 2500; sleep 0.3; printf partial; sleep 0.3; exit 1", progress=True), bash("exec 2>&-; sleep 0.3; echo x; sleep 0.3", progress=True),
            bash("(sleep 0.6; echo child) & sleep 0.3", progress=True), bash("echo x; sleep 5", timeout=0.4, progress=True)]},
        {"name": "zsh", "files": {}, "shell": "/bin/zsh", "calls": [bash("echo $ZSH_NAME; exit 5")]},
        {"name": "sh", "files": {}, "shell": "sh", "prefix": "export GREETING=hello", "calls": [bash("echo $GREETING"), bash("exit 9")]},
        {"name": "blank-shell", "files": {}, "shell": "  ", "calls": [bash("echo $BASH_VERSION | grep -c .")]},
        {"name": "no-shell", "files": {}, "shell": "/no/such/shell", "calls": [bash("echo x")]},
        {"name": "own-shell", "files": {"tools/run.sh": "#!/bin/sh\necho \"ran: $2\"\n"}, "shell": "tools/run.sh", "calls": [bash("x")]},
        {"name": "read", "files": {"dir/x": "x", "empty": "", "one": "one", "lines": "l1\nl2\r\nl3\n", "wide": {"text": "x", "times": 60_000}, "edge": {"text": "y\n", "times": 2000},
                                   "over": {"text": "y\n", "times": 2001}, "fat": {"text": "0123456789" * 6 + "\n", "times": 1500}, "gif": "GIF89a.......", "webp": "RIFF....WEBPVP8 ",
                                   "short-webp": "RIFF....WEBP", "bad-photo": [255, 216, 255, 224] + [0] * 40}, "calls": [
            {"tool": "read", "args": args} for args in [
                {"path": "one"}, {"path": "empty"}, {"path": "empty", "offset": 1}, {"path": "empty", "offset": 3}, {"path": "missing"}, {"path": "dir"}, {"path": ""}, {"path": "one/x"}, {},
                {"path": "lines"}, {"path": "lines", "offset": 2}, {"path": "lines", "offset": 4}, {"path": "lines", "offset": 5}, {"path": "lines", "offset": 0}, {"path": "lines", "offset": -3},
                {"path": "lines", "offset": 2.9, "limit": 1.9}, {"path": "lines", "limit": 0}, {"path": "lines", "limit": 3}, {"path": "lines", "limit": 4}, {"path": "lines", "limit": 1e30},
                {"path": "lines", "offset": 1e30}, {"path": "lines", "offset": None, "limit": None}, {"path": "lines", "offset": "2"}, {"path": "wide"}, {"path": "wide", "limit": 1}, {"path": "edge"}, {"path": "over"},
                {"path": "edge", "limit": 2000}, {"path": "edge", "limit": 2001}, {"path": "over", "offset": 2}, {"path": "over", "limit": 2500}, {"path": "fat"}, {"path": "fat", "offset": 700},
                {"path": "fat", "limit": 900}, {"path": "gif"}, {"path": "webp"}, {"path": "short-webp"}, {"path": "bad-photo"}, {"path": "~/not-there"}, {"path": "./dir/../one"}]] + [
            {"tool": "read", "args": {"path": "one"}, "cancelMs": 0}, {"tool": "read", "args": {"path": "empty"}, "cancelMs": 0}]},
        {"name": "write", "files": {"old": "old text", "dir/x": "x"}, "calls": [
            {"tool": "write", "args": args} for args in [
                {"path": "a/b/c.txt", "content": "hello"}, {"path": "old", "content": "é"}, {"path": "dir", "content": "x"}, {"path": "old/x", "content": "x"}, {"path": "old/x/y", "content": "x"},
                {"path": "blank", "content": ""}, {"path": "none"}, {"content": "x"}, {"path": "", "content": "x"}, {"path": "dir/", "content": "x"}, {"path": "/no-such-root/x", "content": "x"}]] + [
            {"tool": "write", "args": {"path": "never", "content": "x"}, "cancelMs": 0}], "show": ["a/b/c.txt", "old", "blank", "none", "never", "dir/x"]},
    ]
    for i in range(60):
        files = {f"f{j}": awkward_bytes(r) for j in range(3)}
        files["t"] = shaped_text(r, 200)
        calls = [bash("cat f0 f1 f2"), bash("cat f0; sleep 0.05; cat f1; sleep 0.05; cat f2")]
        for name in ["f0", "t", "t", "t"]:
            args: dict = {"path": name}
            base.maybe(r, args, "offset", lambda: r.randint(0, 30), 0.6)
            base.maybe(r, args, "limit", lambda: r.randint(0, 30), 0.6)
            calls.append({"tool": "read", "args": args})
        rows.append({"name": f"random-{i}", "files": files, "calls": calls})
    for i in range(12):
        # Long outputs of awkward bytes, with the cut at any place.
        files = {"part": {"text": shaped_text(r, 200) + "z", "times": r.randint(80, 900)}, "tail": awkward_bytes(r)}
        rows.append({"name": f"cut-{i}", "files": files, "calls": [bash("cat part tail"), bash("cat part; sleep 0.02; cat tail part"), {"tool": "read", "args": {"path": "part"}}]})
    if ENGINES:
        rows += edit_rows(r)
    return rows


def edit_rows(r: random.Random) -> list[dict]:
    def edit(path: str, *pairs: tuple[str, str], **more) -> dict:
        return {"tool": "edit", "args": {"path": path, "edits": [{"oldText": a, "newText": b} for a, b in pairs]}} | more

    rows = [{"name": "edit", "files": {"f": "alpha\nbeta\ngamma\n", "crlf": "﻿a\r\nb\nc\r\n", "cr": "x\ry\rz\r", "bad": [97, 255, 10], "dir/x": "x"}, "calls": [
        edit("f", ("alpha", "ALPHA"), ("gamma", "GAMMA")), edit("f", ("nope", "x")), edit("f", ("a", "x")), edit("f", ("", "x")), edit("f", ("ALPHA\nbe", "1"), ("beta", "2")), edit("f"),
        edit("crlf", ("b", "B1\nB2")), edit("cr", ("y\nz", "Y\nZ")), edit("bad", ("a", "b")), edit("dir", ("a", "b")), edit("missing", ("a", "b")), edit("f", ("beta", "never"), cancelMs=0),
        {"tool": "edit", "args": {"path": "f", "oldText": "beta", "newText": "old shape"}}, {"tool": "edit", "args": {"path": "f", "edits": json.dumps([{"oldText": "old shape", "newText": "text"}])}},
        {"tool": "edit", "args": {"path": "f"}}, {"tool": "edit", "args": {}}], "show": ["f", "crlf", "cr", "bad", "missing"]}]
    for i in range(40):
        text = shaped_text(r, 300)
        pairs = []
        for _ in range(r.randint(1, 3)):
            at = r.randint(0, len(text))
            pairs.append((text[at:at + r.randint(1, 30)], shaped_text(r, 6)))
        rows.append({"name": f"edit-{i}", "files": {"t": text}, "calls": [edit("t", *pairs), edit("t", (text[:9], "start"))], "show": ["t"]})
    return rows


def main() -> None:
    directory = Path(sys.argv[1])
    r = random.Random(int(sys.argv[2]))
    count, texts = int(sys.argv[3]), int(sys.argv[4])
    directory.mkdir(parents=True, exist_ok=True)
    dump(directory / "loop.jsonl", [conversation(r) for _ in range(count)])
    messages = [agent_message(r) for _ in range(texts // 4)]
    dump(directory / "messages.jsonl", messages + [damaged(r, m) for m in messages])
    dump(directory / "convert.jsonl", histories(r, texts // 4))
    dump(directory / "texts.jsonl", text_rows(r, texts))
    dump(directory / "tools.jsonl", tool_rows(r))


if __name__ == "__main__":
    main()
