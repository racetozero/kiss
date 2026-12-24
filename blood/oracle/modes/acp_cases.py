"""Conversations over the Agent Client Protocol."""

from __future__ import annotations

import json
from collections.abc import Callable

from harness import Case, Client, Reply, calls, text, thinks

ARGS = ["--model", "mock/mock-1", "acp"]
MEMORY = ["--model", "mock/mock-1", "--no-session", "acp"]
INIT: dict[str, object] = {"protocolVersion": 1, "clientCapabilities": {}}


class Editor:
    """The client side: requests with counted ids."""

    def __init__(self, client: Client) -> None:
        self.client = client
        self.next = 0
        self.work = str(client.root / "work")

    def ask(self, method: str, params: object = None) -> dict[str, object]:
        self.next += 1
        message: dict[str, object] = {"jsonrpc": "2.0", "id": self.next, "method": method}
        if params is not None:
            message["params"] = params
        return self.client.ask(message)

    def start(self, method: str, params: object) -> int:
        """Sends a request without waiting for its answer."""
        self.next += 1
        self.client.send({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})
        return self.next

    def answer(self, request: int) -> dict[str, object]:
        return self.client.wait(lambda v: v.get("id") == request and "method" not in v)

    def tell(self, method: str, params: object) -> None:
        self.client.send({"jsonrpc": "2.0", "method": method, "params": params})

    def open(self, **more: object) -> str:
        self.ask("initialize", INIT)
        return str(self.ask("session/new", {"cwd": self.work, "mcpServers": [], **more}).get("result", {}).get("sessionId"))  # type: ignore[union-attr]

    def prompt(self, session: str, *blocks: object) -> dict[str, object]:
        return self.ask("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": b} if isinstance(b, str) else b for b in blocks]})


def talk(script: Callable[[Editor], None]) -> Callable[[Client], None]:
    return lambda client: script(Editor(client))


def basic(e: Editor) -> None:
    session = e.open()
    e.prompt(session, "hello")
    e.ask("session/list", {})
    e.ask("session/close", {"sessionId": session})
    e.prompt(session, "again")
    e.ask("session/load", {"sessionId": session, "cwd": e.work, "mcpServers": []})
    e.prompt(session, "third")
    e.ask("session/close", {"sessionId": session})
    e.ask("session/resume", {"sessionId": session, "cwd": e.work})
    e.ask("session/list", {"cwd": e.work})
    e.ask("session/delete", {"sessionId": session})
    e.ask("session/delete", {"sessionId": session})
    e.ask("session/list", {"cwd": e.work})


def tools(e: Editor) -> None:
    session = e.open()
    e.prompt(session, "use tools")
    e.ask("session/load", {"sessionId": session, "cwd": e.work, "mcpServers": []})


def blocks(e: Editor) -> None:
    session = e.open()
    e.prompt(
        session, "look",
        {"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"},
        {"type": "resource_link", "name": "main", "uri": "file:///w/main.rs"},
        {"type": "resource", "resource": {"uri": "file:///w/a.txt", "text": "content", "mimeType": "text/plain"}},
        {"type": "resource", "resource": {"uri": "file:///w/b.bin", "blob": "AAE="}},
        {"type": "resource", "resource": {"uri": "file:///w/c.bin", "blob": "AAE=", "mimeType": "x/y"}},
    )
    e.prompt(session, {"type": "audio", "data": "AA==", "mimeType": "audio/wav"})
    e.prompt(session)
    e.prompt(session, {"type": "video", "data": ""})
    e.prompt(session, {"type": "text"})
    e.prompt(session, {"type": "resource", "resource": {"uri": "x"}})
    e.prompt(session, {"type": "resource"})
    e.prompt(session, {"type": "image", "data": "AA=="})
    e.prompt(session, {"type": "resource_link", "uri": "x"})
    e.prompt(session, {"kind": "text"})
    e.ask("session/load", {"sessionId": session, "cwd": e.work, "mcpServers": []})


def config(e: Editor) -> None:
    session = e.open()
    for option, value in [("model", "mock/mock-2"), ("thought_level", "high"), ("thought_level", "warp"), ("model", "x/y"), ("colour", "red"), ("model", "mock/mock-1"), ("thought_level", "high")]:
        e.ask("session/set_config_option", {"sessionId": session, "configId": option, "value": value})
    e.ask("session/set_config_option", {"sessionId": session, "configId": "model", "type": "boolean", "value": True})
    e.ask("session/set_config_option", {"sessionId": session, "configId": "model", "value": 5})
    e.ask("session/set_config_option", {"sessionId": session, "configId": "model"})
    e.ask("session/set_config_option", {"sessionId": "nope", "configId": "model", "value": "x"})
    e.prompt(session, "hello")


def faults(e: Editor) -> None:
    e.ask("session/new", {"cwd": e.work, "mcpServers": []})
    e.ask("initialize", {})
    e.ask("initialize")
    e.ask("initialize", {"protocolVersion": "one"})
    e.ask("initialize", {"protocolVersion": 1, "clientCapabilities": 5})
    e.ask("initialize", {"protocolVersion": 1, "clientInfo": {"name": "x"}})
    e.ask("initialize", INIT)
    e.ask("initialize", INIT)
    for method in ["teleport", "authenticate", "session/set_mode", "session/set_model", "session/fork", "logout", "_mine/thing"]:
        e.ask(method, {})
    e.ask("session/new", {})
    e.ask("session/new")
    e.ask("session/new", [])
    e.ask("session/new", {"cwd": 5})
    e.ask("session/new", {"cwd": "relative", "mcpServers": []})
    e.ask("session/new", {"cwd": e.work})
    e.ask("session/new", {"cwd": e.work, "mcpServers": 5})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"name": "a"}]})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"name": "a", "command": "tool", "args": [], "env": []}]})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"name": "a", "command": "/x", "args": [], "env": []}, {"name": "a", "command": "/x", "args": [], "env": []}]})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"type": "sse", "name": "s", "url": "http://x", "headers": []}]})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"type": "http", "name": "h", "url": "nope", "headers": []}]})
    e.ask("session/new", {"cwd": e.work, "mcpServers": [{"type": "warp", "name": "h"}]})
    e.ask("session/load", {"sessionId": "nope", "cwd": e.work, "mcpServers": []})
    e.ask("session/load", {"sessionId": "nope"})
    e.ask("session/resume", {"sessionId": "nope", "cwd": e.work})
    e.ask("session/resume", {"cwd": e.work})
    e.ask("session/prompt", {"sessionId": "nope", "prompt": [{"type": "text", "text": "x"}]})
    e.ask("session/prompt", {"sessionId": "nope"})
    e.ask("session/prompt", {"sessionId": "nope", "prompt": "x"})
    e.ask("session/close", {"sessionId": "nope"})
    e.ask("session/close", {})
    e.ask("session/delete", {"sessionId": "nope"})
    e.ask("session/list", {"cwd": "relative"})
    e.ask("session/list", {"cursor": "bad"})
    e.ask("session/list", {"cursor": "kiss:9"})
    e.ask("session/list", {"cursor": "kiss:0"})
    e.ask("session/list", {"cwd": 5})
    e.ask("session/list")
    e.tell("session/cancel", {"sessionId": "nope"})
    e.tell("session/cancel", {})
    e.tell("unknown/thing", {})


def lines(e: Editor) -> None:
    c = e.client
    for i, line in enumerate([
        "{not json", "", "[]", "[1]", "5", '"x"', "{}", '{"jsonrpc":"2.0"}', '{"id":1,"method":"initialize"}', '{"jsonrpc":"1.0","id":1,"method":"initialize"}',
        '{"jsonrpc":"2.0","id":1.5,"method":"x"}', '{"jsonrpc":"2.0","id":true,"method":"x"}', '{"jsonrpc":"2.0","id":2,"method":5}', '{"jsonrpc":"2.0","id":2,"method":"x","params":5}',
        '{"jsonrpc":"2.0","id":"s","method":"x"}', '{"jsonrpc":"2.0","id":null,"method":"x"}', '{"jsonrpc":"2.0","id":3,"method":"x","result":1}', '{"jsonrpc":"2.0","id":9223372036854775807,"method":"x"}',
    ]):
        before = len(c.lines)
        c.send(line)
        c.wait(lambda _: True, before + 1)
    # These get no answer.
    c.send('{"jsonrpc":"2.0","id":3,"result":1}')
    c.send('{"jsonrpc":"2.0","result":1}')
    c.send('{"jsonrpc":"2.0","id":3,"error":{"code":1,"message":"x"}}')
    c.send_raw(b'{"jsonrpc":"2.0","id":"\xff","method":"y"}\r\n')
    c.wait(lambda v: v.get("id") == "�")


def versions(number: object) -> Callable[[Editor], None]:
    def script(e: Editor) -> None:
        e.ask("initialize", {"protocolVersion": number, "clientCapabilities": {"fs": {"readTextFile": True}}, "clientInfo": {"name": "t", "version": "1"}})
        e.ask("session/list", {})
    return script


def cancel(e: Editor) -> None:
    session = e.open()
    first = e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "slow"}]})
    e.client.wait(lambda v: "in_progress" in json.dumps(v))
    second = e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "queued"}]})
    e.ask("session/set_config_option", {"sessionId": session, "configId": "model", "value": "mock/mock-2"})
    e.ask("session/delete", {"sessionId": session})
    e.tell("session/cancel", {"sessionId": session})
    e.answer(first)
    e.answer(second)
    e.prompt(session, "after")


def close_running(e: Editor) -> None:
    session = e.open()
    first = e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "slow"}]})
    e.client.wait(lambda v: "in_progress" in json.dumps(v))
    second = e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "queued"}]})
    e.start("session/close", {"sessionId": session})
    e.answer(first)
    e.answer(second)


def request_cancel(e: Editor) -> None:
    session = e.open()
    first = e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "slow"}]})
    e.client.wait(lambda v: "in_progress" in json.dumps(v))
    e.tell("$/cancel_request", {"requestId": first})
    e.tell("$/cancel_request", {"id": first})
    e.ask("teleport", {})
    e.tell("session/cancel", {"sessionId": session})
    e.answer(first)


def end_while_running(e: Editor) -> None:
    session = e.open()
    e.start("session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "slow"}]})
    e.client.wait(lambda v: "in_progress" in json.dumps(v))


def two_sessions(e: Editor) -> None:
    one = e.open()
    two = str(e.ask("session/new", {"cwd": e.work + "/other", "mcpServers": []})["result"]["sessionId"])  # type: ignore[index]
    e.ask("initialize", INIT)
    e.prompt(one, "in one")
    e.prompt(two, "in two")
    e.ask("session/list", {})
    e.ask("session/list", {"cwd": e.work})
    e.ask("session/load", {"sessionId": two, "cwd": e.work, "mcpServers": []})
    e.ask("session/close", {"sessionId": two})
    e.ask("session/load", {"sessionId": two, "cwd": e.work, "mcpServers": []})


def many(e: Editor) -> None:
    e.ask("initialize", INIT)
    first = e.ask("session/list", {})
    e.ask("session/list", {"cursor": first["result"]["nextCursor"]})  # type: ignore[index]


def load_saved(e: Editor) -> None:
    e.ask("initialize", INIT)
    session = e.ask("session/list", {})["result"]["sessions"][0]["sessionId"]  # type: ignore[index]
    e.ask("session/load", {"sessionId": session, "cwd": e.work, "mcpServers": []})
    e.ask("session/load", {"sessionId": session, "cwd": "/elsewhere", "mcpServers": []})
    e.prompt(session, "more")


def with_mcp(e: Editor) -> None:
    e.ask("initialize", INIT)
    server = {"name": "calc", "command": "/usr/bin/python3", "args": [str(e.client.root / "server.py")], "env": [{"name": "A", "value": "1"}]}
    session = str(e.ask("session/new", {"cwd": e.work, "mcpServers": [server]})["result"]["sessionId"])  # type: ignore[index]
    e.prompt(session, "add")


def saved_files(count: int) -> dict[str, str | bytes]:
    out: dict[str, str | bytes] = {}
    for i in range(count):
        session = f"0198a8a0-0000-7000-8000-{i:012d}"
        head = {"type": "session", "version": 3, "id": session, "timestamp": "2025-01-01T00:00:00.000Z", "cwd": f"/dir/{i % 3}"}
        entry = {"type": "message", "id": "aaaaaaaa", "parentId": None, "timestamp": "2025-01-01T00:00:00.000Z", "message": {"role": "user", "content": f"question {i}", "timestamp": 1735689600000}}
        out[f"home/.kiss/agent/sessions/--dir-{i % 3}--/2025-01-01-00-00-00_{session}.jsonl"] = json.dumps(head) + "\n" + json.dumps(entry) + "\n"
    return out


SLOW = [calls(("c1", "bash", {"command": "sleep 9"})), text("after it")]
WORK = [
    # Two calls in one answer end in any order, so only a slow one stands beside others.
    calls(("c1", "write", {"path": "new.txt", "content": "one\n"})),
    calls(("c2", "ls", {"path": "."})),
    calls(("c3", "edit", {"path": "new.txt", "edits": [{"oldText": "one", "newText": "two"}]})),
    calls(("c4", "bash", {"command": "echo a; sleep 0.2; exit 2"}), ("c5", "read", {"filePath": "/nonexistent"}), ("c6", "teleport", {})),
    calls(("c7", "grep", {"pattern": "two"})),
    calls(("c8", "find", {"pattern": "*.txt"})),
    calls(("c9", "write", {"content": "no path"})),
    text("all ", "done"),
]


def fails(status: int, message: str) -> Reply:
    return Reply(json.dumps({"error": {"message": message}}), status)


def case(name: str, script: Callable[[Editor], None], replies: list[Reply] | None = None, args: list[str] | None = None, **more: object) -> Case:
    return Case(f"acp-{name}", args or ARGS, replies or [text("hel", "lo")], script=talk(script), is_ordered=True, **more)  # type: ignore[arg-type]


def cases() -> list[Case]:
    from cases import MCP_SERVER

    return [
        case("basic", basic),
        case("basic-in-memory", basic, args=MEMORY),
        case("tools", tools, WORK, args=["--tools", "read,write,edit,bash,ls,grep,find", *ARGS]),
        case("blocks", blocks),
        case("config", config),
        case("thinking", basic, [thinks("hm", "yes")], args=["--model", "mock/mock-2", "--thinking", "low", "acp"]),
        case("faults", faults),
        case("faults-in-memory", faults, args=MEMORY),
        case("lines", lines),
        case("version-0", versions(0)),
        case("version-2", versions(2)),
        case("version-99", versions(99)),
        case("version-text", versions("2024-11-05")),
        case("version-big", versions(70000)),
        case("cancel", cancel, SLOW),
        case("close-running", close_running, SLOW),
        case("request-cancel", request_cancel, SLOW),
        case("end-while-running", end_while_running, SLOW),
        case("two-sessions", two_sessions),
        case("many-sessions", many, files=saved_files(120)),
        case("load-saved", load_saved, before=[Case("s", ["--model", "mock/mock-1", "-p", "first"], [calls(("c1", "ls", {})), text("one")])]),
        case("provider-error", basic, [fails(400, "no")]),
        case("cut-off", basic, [text("part", finish="length")]),
        case("mcp", with_mcp, [calls(("m1", "mcp", {"action": "call", "server": "calc", "name": "add", "arguments": {"a": 1}})), text("ok")], files={"server.py": MCP_SERVER}),
        case("ignored-options", basic, args=["--model", "mock/mock-1", "--session", "zzz", "acp"]),
        case("unknown-model", basic, args=["--model", "mock/nothing-like-this", "acp"]),
        Case("acp-no-input", ARGS),
    ]
