"""The cases of `run.py`."""

from __future__ import annotations

import json

import acp_cases
from harness import Case, Client, Reply, SocketClient, calls, text, thinks

MODEL = ["--model", "mock/mock-1"]
PRINT = [*MODEL, "-p"]
JSON = [*MODEL, "--mode", "json"]
RPC = [*MODEL, "--mode", "rpc"]
SETTINGS = "home/.kiss/agent/settings.json"
QUICK_RETRY = {SETTINGS: json.dumps({"retry": {"baseDelayMs": 5, "maxRetries": 2}})}


def fails(status: int, message: str) -> Reply:
    return Reply(json.dumps({"error": {"message": message}}), status)


READ = calls(("c1", "read", {"path": "note.txt"}))
# The pause fixes the order of the two pipes, which Rust reads in a random order.
BASH = calls(("c1", "bash", {"command": "echo out; sleep 0.1; echo err >&2; exit 4"}))
TWO = calls(("c1", "write", {"path": "a/b.txt", "content": "one\ntwo\n"}), ("c2", "ls", {}))
EDIT = calls(("c3", "edit", {"path": "note.txt", "edits": [{"oldText": "alpha", "newText": "omega"}]}))
MCP_SERVER = r'''
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "1"}}
    elif m.get("method") == "tools/list":
        r = {"tools": [{"name": "add", "description": "Adds", "inputSchema": {"type": "object"}}]}
    elif m.get("method") == "tools/call":
        r = {"content": [{"type": "text", "text": "sum " + json.dumps(m["params"]["arguments"])}]}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
'''
MCP_FILES: dict[str, str | bytes] = {"server.py": MCP_SERVER, "home/.kiss/agent/mcp.json": json.dumps({"mcpServers": {"calc": {"command": "/usr/bin/python3", "args": ["$ROOT/server.py"], "description": "Sums"}}})}
WORKFLOW = 'export const meta = { name: "audit", description: "Checks" }\nconst a = await agent("look at one")\nreturn { a }\n'

SAVED = Case("saved", [*PRINT, "first question"], [text("first answer")])

PRINT_CASES: list[Case] = [
    Case("print-text", [*PRINT, "say hi"], [text("hel", "lo")]),
    Case("print-stdin-and-message", [*PRINT, "and this"], stdin=b"  piped text \n\n"),
    Case("print-stdin-only", PRINT, stdin="über \n".encode()),
    Case("print-no-prompt", PRINT),
    Case("print-blank-prompt", [*PRINT, "  "], stdin=b" \n"),
    Case("print-stdin-not-utf8", PRINT, stdin=b"a\xffb"),
    Case("print-several-messages", [*PRINT, "one", "two"]),
    Case("print-read-tool", [*PRINT, "read it"], [READ, text("done")], files={"work/note.txt": "alpha\nbeta\n"}),
    Case("print-bash-tool", [*PRINT, "run it"], [BASH, text("it failed")]),
    Case("print-parallel-tools", [*PRINT, "write"], [TWO, text("ok")]),
    Case("print-edit-tool", [*PRINT, "edit"], [EDIT, text("ok")], files={"work/note.txt": "alpha\nbeta\n"}),
    Case("print-file", [*PRINT, "@note.txt", "sum up"], files={"work/note.txt": "alpha\n"}),
    Case("print-missing-file", [*PRINT, "@nothing.txt"]),
    Case("print-directory-as-file", [*PRINT, "@."]),
    Case("print-file-not-utf8", [*PRINT, "@bin"], files={"work/bin": b"\xff\xfe"}),
    Case("print-no-session", [*PRINT, "--no-session", "hi"]),
    Case("print-name-then-continue", [*PRINT, "-c", "next question"], [text("next answer")], before=[Case("n", [*PRINT, "--name", "my name", "first"], [text("one")])]),
    Case("print-continue-nothing", [*PRINT, "-c", "hi"]),
    Case("print-session-by-id", [*PRINT, "--session", "$SESSION", "again"], before=[SAVED]),
    Case("print-session-unknown", [*PRINT, "--session", "ffffffff", "again"], before=[SAVED]),
    Case("print-fork", [*PRINT, "--fork", "$SESSION", "again"], before=[SAVED]),
    Case("print-session-dir", [*PRINT, "--session-dir", "$ROOT/other", "hi"]),
    Case("print-thinking", [*MODEL[:1], "mock/mock-2", "-p", "--thinking", "high", "hi"], [thinks("hm", "yes")]),
    Case("print-thinking-suffix", ["--model", "mock/mock-2:low", "-p", "hi"], [thinks("hm", "yes")]),
    Case("print-unknown-model", ["--model", "mock/nothing-like-this", "-p", "hi"]),
    Case("print-provider-flag", ["--provider", "mock", "--model", "mock-2", "-p", "hi"]),
    Case("print-default-model", ["-p", "hi"], files={SETTINGS: json.dumps({"defaultProvider": "mock", "defaultModel": "mock-2", "defaultThinkingLevel": "medium"})}),
    Case("print-api-key", [*PRINT, "--api-key", "given", "hi"]),
    Case("print-error-400", [*PRINT, "hi"], [fails(400, "bad request here")]),
    Case("print-retry-then-answer", [*PRINT, "hi"], [fails(503, "overloaded"), text("at last")], files=dict(QUICK_RETRY)),
    Case("print-retries-used-up", [*PRINT, "hi"], [fails(503, "overloaded")], files=dict(QUICK_RETRY)),
    Case("print-answer-cut-off", [*PRINT, "hi"], [text("part", finish="length")]),
    Case("print-empty-answer", [*PRINT, "hi"], [text("")]),
    Case("print-system-prompt", [*PRINT, "--system-prompt", "You are X.", "--append-system-prompt", "Be Y.", "hi"]),
    Case("print-context-files", [*PRINT, "hi"], files={"work/AGENTS.md": "rule one", "home/.kiss/agent/AGENTS.md": "rule zero", "home/.kiss/agent/APPEND_SYSTEM.md": "appended"}),
    Case("print-no-context-files", [*PRINT, "--no-context-files", "hi"], files={"work/AGENTS.md": "rule one"}),
    Case("print-skills", [*PRINT, "hi"], files={"home/.kiss/agent/skills/fix/SKILL.md": "---\nname: fix\ndescription: Fixes things\n---\nbody"}),
    Case("print-named-skill-only", [*PRINT, "--no-skills", "--skill", "$ROOT/more", "hi"], files={"home/.kiss/agent/skills/fix/SKILL.md": "---\nname: fix\ndescription: Fixes\n---\n", "more/one/SKILL.md": "---\nname: one\ndescription: First\n---\n"}),
    Case("print-no-tools", [*PRINT, "--no-tools", "hi"]),
    Case("print-tools", [*PRINT, "--tools", "grep,find,ls,teleport", "hi"]),
    Case("print-tool-modifiers", [*PRINT, "--tools", "+grep,-write", "--exclude-tools", "ba*", "hi"]),
    Case("print-default-tools", [*PRINT, "hi"], files={SETTINGS: json.dumps({"defaultTools": ["read", "+ls"], "subagentsEnabled": False})}),
    Case("print-project-trusted", [*PRINT, "--approve", "hi"], files={"work/.kiss/settings.json": json.dumps({"defaultTools": ["ls"]}), "work/.kiss/SYSTEM.md": "project prompt"}),
    Case("print-project-not-trusted", [*PRINT, "--no-approve", "hi"], files={"work/.kiss/settings.json": json.dumps({"defaultTools": ["ls"]}), "work/.kiss/SYSTEM.md": "project prompt"}),
    Case("print-bad-settings", [*PRINT, "hi"], files={SETTINGS: "{broken"}),
    Case("print-wrong-setting", [*PRINT, "hi"], files={SETTINGS: json.dumps({"retry": 5, "steeringMode": "sideways", "advisorModel": "no/such-model"})}),
    Case("print-advisor", [*PRINT, "hi"], files={SETTINGS: json.dumps({"advisorModel": "mock/mock-2"})}),
    Case("print-advisor-signed-out", [*PRINT, "hi"], files={SETTINGS: json.dumps({"advisorModel": "groq/openai/gpt-oss-120b"})}),
    Case("print-mcp", [*PRINT, "add"], [calls(("m1", "mcp", {"action": "call", "server": "calc", "name": "add", "arguments": {"a": 1}})), text("ok")], files=MCP_FILES),
    Case("print-mcp-off", [*PRINT, "--no-mcp", "hi"], files=MCP_FILES),
    Case("print-mcp-unwanted", [*PRINT, "--tools", "read,-mcp", "hi"], files=MCP_FILES),
    Case("print-bad-mcp-config", [*PRINT, "hi"], files={"home/.kiss/agent/mcp.json": "{"}),
    Case("print-subagent", [*PRINT, "delegate"], [calls(("s1", "spawn_agent", {"task_name": "one", "message": "look"})), text("sub result"), text("main result")]),
    Case("print-broken-session-line", [*PRINT, "--session", "$ROOT/s.jsonl", "hi"], files={"s.jsonl": '{"type":"session","version":3,"id":"0198a8a0-0000-7000-8000-000000000001","timestamp":"2025-01-01T00:00:00.000Z","cwd":"$ROOT/work"}\n{"type":"message","id":"aaaaaaaa","parentId":null,"timestamp":"2025-01-01T00:00:00.000Z","message":{"role":"user","content":"old","timestamp":1735689600000}}\n{"type":"oops"\n'}),
    Case("print-missing-cwd", [*PRINT, "--session", "$ROOT/s.jsonl", "hi"], files={"s.jsonl": '{"type":"session","version":3,"id":"0198a8a0-0000-7000-8000-000000000001","timestamp":"2025-01-01T00:00:00.000Z","cwd":"/nonexistent/dir"}\n{"type":"message","id":"aaaaaaaa","parentId":null,"timestamp":"2025-01-01T00:00:00.000Z","message":{"role":"user","content":"old","timestamp":1735689600000}}\n'}),
    Case("print-context-file-mode", [*PRINT, "--experimental-context-file", "--no-session", "hi"]),
    Case("print-compacts-when-full", [*PRINT, "-c", "more"], [text("the answer"), text("the summary")], files={SETTINGS: json.dumps({"compaction": {"reserveTokens": 100, "keepRecentTokens": 1}})}, before=[Case("b", [*PRINT, "x" * 3000], [text("one")])], model={"contextWindow": 900}),
    Case("print-overflow-recovers", [*PRINT, "-c", "more"], [fails(400, "This model's maximum context length is 1000 tokens"), text("the summary"), text("after it")], files={SETTINGS: json.dumps({"compaction": {"keepRecentTokens": 1}})}, before=[SAVED]),
]

JSON_CASES: list[Case] = [
    Case("json-text", [*JSON, "say hi"], [text("hel", "lo é")]),
    Case("json-tools", [*JSON, "write"], [TWO, BASH, text("ok")]),
    Case("json-thinking", ["--model", "mock/mock-2", "--mode", "json", "--thinking", "high", "hi"], [thinks("hm", "yes")]),
    Case("json-error", [*JSON, "hi"], [fails(400, "bad")]),
    Case("json-retry", [*JSON, "hi"], [fails(500, "oh"), text("fine")], files=dict(QUICK_RETRY)),
    Case("json-no-prompt", JSON),
    Case("json-stdin", JSON, stdin=b"from stdin"),
    Case("json-bad-arguments", [*JSON, "hi"], [calls(("c1", "read", {"pth": 1})), calls(("c2", "teleport", {})), text("ok")]),
]


def rpc_queries(c: Client) -> None:
    for i, command in enumerate([
        {"type": "ping"}, {"type": "get_state"}, {"type": "get_messages"}, {"type": "get_entries"}, {"type": "get_tree"},
        {"type": "get_last_assistant_text"}, {"type": "get_session_stats"}, {"type": "get_available_models", "search": "MOCK"},
        {"type": "get_available_thinking_levels"}, {"type": "get_tools"}, {"type": "get_fork_messages"}, {"type": "clear_queue"},
        {"type": "set_session_name", "name": "näme"}, {"type": "set_model", "provider": "mock", "modelId": "mock-2"},
        {"type": "get_available_thinking_levels"}, {"type": "set_thinking_level", "level": "high"}, {"type": "set_thinking_level", "level": "warp"},
        {"type": "set_model", "provider": "x", "modelId": "y"}, {"type": "set_steering_mode", "mode": "all"}, {"type": "set_follow_up_mode", "mode": "one-at-a-time"},
        {"type": "set_auto_compaction", "enabled": False}, {"type": "set_auto_retry", "enabled": False}, {"type": "get_state"}, {"type": "abort"}, {"type": "abort_bash"},
        {"type": "get_entries", "since": "nope"}, {"type": "compact"}, {"type": "steer", "message": " "}, {"type": "follow_up", "message": ""}, {"type": "prompt", "message": ""},
        {"type": "fork", "entryId": "nope"}, {"type": "switch_session", "sessionPath": "/nonexistent.jsonl"}, {"type": "export_html", "outputPath": "/dev/null/x"}, {"type": "new_session"}, {"type": "get_state"},
    ]):
        c.ask({"id": f"q{i}", **command})


def rpc_faults(c: Client) -> None:
    for i, line in enumerate([
        '{"type":"teleport"}', "{not json}", '{"message":"x"}', '{"type":5}', "[]", '"x"', '{"type":"bash"}', '{"type":"prompt","message":"x","streamingBehavior":"soon"}',
        '{"type":"prompt","message":5}', '{"id":7,"type":"ping"}', '{"type":"prompt","message":"x","images":[{"data":"AA=="}]}', '{"type":"set_auto_retry","enabled":"yes"}',
        '{"type":"set_steering_mode","mode":"some"}', '{"type":"steer","message":null}', "", "   ", '{"type":"ping"}\r', '{"id":" ","type":"ping"}',
    ]):
        before = sum(1 for _ in c.lines)
        c.send(line)
        if line.strip():
            c.wait(lambda _: True, before + 1)


def rpc_prompt(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "do it"})
    c.settled()
    for i, command in enumerate(["get_messages", "get_entries", "get_tree", "get_last_assistant_text", "get_session_stats", "get_fork_messages", "get_state"]):
        c.ask({"id": f"a{i}", "type": command})


def rpc_images(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "look", "images": [{"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"}]})
    c.settled()
    c.ask({"id": "2", "type": "get_messages"})


def rpc_abort(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "slow"})
    c.wait(lambda v: v.get("type") == "tool_execution_start")
    c.ask({"id": "2", "type": "prompt", "message": "no"})
    c.ask({"id": "3", "type": "prompt", "message": "later", "streamingBehavior": "followUp"})
    c.ask({"id": "4", "type": "steer", "message": "now"})
    c.ask({"id": "5", "type": "clear_queue"})
    c.ask({"id": "6", "type": "new_session"})
    c.ask({"id": "7", "type": "abort"})
    c.settled()
    c.ask({"id": "8", "type": "get_messages"})


def rpc_steer(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "start"})
    c.wait(lambda v: v.get("type") == "tool_execution_start")
    c.ask({"id": "2", "type": "steer", "message": "also this"})
    c.ask({"id": "3", "type": "follow_up", "message": "and then"})
    (c.root / "work" / "go").write_text("")
    c.settled()
    c.ask({"id": "4", "type": "get_messages"})


def rpc_bash(c: Client) -> None:
    c.ask({"id": "1", "type": "bash", "command": "printf 'a\\377b'; exit 3"})
    c.ask({"id": "2", "type": "bash", "command": "head -c 70000 /dev/zero | tr '\\0' x"})
    c.send({"id": "3", "type": "bash", "command": "echo on; sleep 9"})
    c.wait(lambda v: v.get("delta") == "on\n")
    c.ask({"id": "4", "type": "abort_bash"})
    c.wait(lambda v: v.get("id") == "3" and v.get("type") == "response")
    c.ask({"id": "5", "type": "get_messages"})
    c.ask({"id": "6", "type": "prompt", "message": "next"})
    c.settled()


def rpc_sessions(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "one"})
    c.settled()
    first = c.ask({"id": "2", "type": "get_state"})
    entries = c.ask({"id": "3", "type": "get_fork_messages"})
    c.ask({"id": "4", "type": "new_session"})
    c.ask({"id": "5", "type": "prompt", "message": "two"})
    c.settled(2)
    c.ask({"id": "6", "type": "switch_session", "sessionPath": first["data"]["sessionFile"]})
    c.ask({"id": "7", "type": "get_messages"})
    c.ask({"id": "8", "type": "fork", "entryId": entries["data"]["messages"][0]["entryId"]})
    c.ask({"id": "9", "type": "prompt", "message": "one again"})
    c.settled(3)
    c.ask({"id": "10", "type": "get_tree"})
    c.ask({"id": "11", "type": "export_html"})
    c.ask({"id": "12", "type": "export_html", "outputPath": str(c.root / "work/deep/out.html")})


def rpc_compact(c: Client) -> None:
    for i in range(2):
        c.ask({"id": f"p{i}", "type": "prompt", "message": f"question {i}"})
        c.settled(i + 1)
    c.ask({"id": "c", "type": "compact", "customInstructions": "Keep names."})
    c.ask({"id": "m", "type": "get_messages"})
    c.ask({"id": "s", "type": "get_state"})
    c.ask({"id": "e", "type": "get_entries"})


def rpc_end_while_running(c: Client) -> None:
    c.ask({"id": "1", "type": "prompt", "message": "slow"})
    c.wait(lambda v: v.get("type") == "tool_execution_start")


def rpc_not_text(c: Client) -> None:
    c.ask({"id": "1", "type": "ping"})
    c.send_raw(b'ab\xe2\x82\n{"id":"3","type":"ping"}\n')
    c.wait(lambda v: v.get("command") == "parse")


SLOW = [calls(("c1", "bash", {"command": "sleep 9"})), text("never")]
GATED = [calls(("c1", "bash", {"command": "while [ ! -e go ]; do sleep 0.02; done; echo went"})), text("answer one"), text("answer two")]

RPC_CASES: list[Case] = [
    Case("rpc-queries", [*RPC, "--no-session"], script=rpc_queries),
    Case("rpc-queries-saved", RPC, script=rpc_queries),
    Case("rpc-faults", [*RPC, "--no-session"], script=rpc_faults),
    Case("rpc-prompt", RPC, [TWO, text("all ", "done")], script=rpc_prompt),
    Case("rpc-images", [*RPC, "--no-session"], script=rpc_images),
    Case("rpc-provider-error", [*RPC, "--no-session"], [fails(400, "no")], script=rpc_prompt),
    Case("rpc-abort", RPC, SLOW, script=rpc_abort),
    Case("rpc-steer", RPC, GATED, script=rpc_steer),
    Case("rpc-bash", RPC, script=rpc_bash),
    Case("rpc-sessions", RPC, [text("r1"), text("r2"), text("r3")], script=rpc_sessions),
    Case("rpc-compact", RPC, [text("a1"), text("a2"), text("the summary")], files={SETTINGS: json.dumps({"compaction": {"keepRecentTokens": 1}})}, script=rpc_compact),
    Case("rpc-continue", [*RPC, "-c"], script=rpc_prompt, before=[SAVED]),
    Case("rpc-fork", [*RPC, "--fork", "$SESSION", "--name", "copy"], script=rpc_prompt, before=[SAVED]),
    Case("rpc-end-while-running", RPC, SLOW, script=rpc_end_while_running),
    Case("rpc-not-text", [*RPC, "--no-session"], script=rpc_not_text),
    Case("rpc-last-line-without-end", [*RPC, "--no-session"], stdin=b'{"id":"1","type":"ping"}\n\n{"id":"2","type":"get_tools"}'),
    Case("rpc-command-after-end", [*RPC, "--no-session"], stdin=b'{"id":"1","type":"bash","command":"sleep 0.3; echo x"}\n'),
    Case("rpc-no-input", [*RPC, "--no-session"]),
    Case("rpc-unknown-model", ["--model", "mock/nothing-like-this", "--mode", "rpc"]),
    Case("rpc-bad-address", [*RPC, "--rpc-listen", "nowhere"]),
    Case("rpc-bad-models-file", RPC, env={"KISS_MODELS_FILE": "/nonexistent/models.json"}),
    Case("rpc-options", [*RPC, "--no-session", "--tools", "read,grep", "--exclude-tools", "gr*", "--system-prompt", "S", "--append-system-prompt", "A", "--no-context-files"], script=rpc_prompt, files={"work/AGENTS.md": "rule"}),
]


def ws_talk(c: SocketClient) -> None:
    c.connect()
    c.send('{"id":"1","type":"ping"}\n{"id":"2","type":"get_tools"}\r\n\n{"id":"3","type":"teleport"}')
    c.take(3)
    c.send(b'{"id":"4","type":"ping"}', opcode=2)
    c.until('"4"')
    for payload in (b"\xff\xfe", b"ab\xe2\x82", b"\xf0\x9f\x98("):
        c.send(payload, opcode=2)
        c.until("utf-8")
    c.send("hey", opcode=9)
    c.until("hey")
    c.send('{"id":"5",', is_last=False)
    c.send('"type":"ping"}', opcode=0)
    c.until('"5"')
    c.send(json.dumps({"id": "6", "type": "prompt", "message": "x" * 70000}))
    c.until("agent_settled", lambda t: '"response"' not in t)
    c.send(b"\x03\xe8bye", opcode=8)
    c.until("never")


def ws_close(code: bytes) -> object:
    def script(c: SocketClient) -> None:
        c.connect()
        c.send('{"id":"1","type":"ping"}')
        c.until('"1"')
        c.send(code, opcode=8)
        c.until("never")
    return script


def ws_break(payload: bytes | str = "x", opcode: int = 1, is_masked: bool = True) -> object:
    def script(c: SocketClient) -> None:
        c.connect()
        c.send(payload, opcode, True, is_masked)  # type: ignore[arg-type]
        c.until("never")
    return script


def ws_close_while_busy(c: SocketClient) -> None:
    c.connect()
    c.send('{"id":"1","type":"bash","command":"sleep 0.4; exit 5"}')
    c.send(b"\x03\xe8", opcode=8)
    c.until("never")


def ws_fragments(c: SocketClient) -> None:
    c.connect()
    c.send("a", is_last=False)
    c.send("b")
    c.until("never")


def ws_split_ping(c: SocketClient) -> None:
    c.connect()
    c.send("a", opcode=9, is_last=False)
    c.until("never")


def ws_vanish(c: SocketClient) -> None:
    c.connect()
    c.send('{"id":"1","type":"ping"}')
    c.until('"1"')
    c.close()


def ws_two(c: SocketClient) -> None:
    c.connect()
    first = c.connection
    c.connect()
    second, buffer = c.connection, c.buffer
    c.connection, c.buffer = first, b""
    c.send('{"id":"1","type":"prompt","message":"hi"}')
    c.until("agent_settled", lambda t: '"response"' not in t)
    c.connection, c.buffer = second, buffer
    c.until("agent_settled")


def ws_request(*lines: str) -> object:
    def script(c: SocketClient) -> None:
        c.connect("\r\n".join(lines) + "\r\n\r\n")
        c.until("never")
    return script


KEY = "Sec-WebSocket-Key: MDEyMzQ1Njc4OWFiY2RlZg=="
SOCKET_ARGS = [*RPC, "--no-session", "--rpc-listen", "127.0.0.1:0"]
SOCKETS: dict[str, object] = {
    "talk": ws_talk,
    "close-normal": ws_close(b"\x03\xe8"),
    "close-empty": ws_close(b""),
    "close-bad-code": ws_close(b"\x03\xec"),
    "close-own-code": ws_close(b"\x0f\xa0mine"),
    "unmasked": ws_break(is_masked=False),
    "reserved-opcode": ws_break(opcode=3),
    "stray-continuation": ws_break(opcode=0),
    "bad-text": ws_break(payload=b"\xff"),
    "big-ping": ws_break(payload="x" * 126, opcode=9),
    "close-while-busy": ws_close_while_busy,
    "fragments": ws_fragments,
    "split-ping": ws_split_ping,
    "vanish": ws_vanish,
    "two-clients": ws_two,
    "post": ws_request("POST / HTTP/1.1", "Host: x", "Connection: Upgrade", "Upgrade: websocket", "Sec-WebSocket-Version: 13", KEY),
    "old-http": ws_request("GET / HTTP/1.0", "Connection: Upgrade", "Upgrade: websocket", "Sec-WebSocket-Version: 13", KEY),
    "no-connection": ws_request("GET / HTTP/1.1", "Host: x", "Upgrade: websocket", "Sec-WebSocket-Version: 13", KEY),
    "no-upgrade": ws_request("GET / HTTP/1.1", "Host: x", "Connection: Upgrade", "Sec-WebSocket-Version: 13", KEY),
    "old-version": ws_request("GET / HTTP/1.1", "Host: x", "Connection: Upgrade", "Upgrade: websocket", "Sec-WebSocket-Version: 8", KEY),
    "no-key": ws_request("GET / HTTP/1.1", "Host: x", "Connection: Upgrade", "Upgrade: websocket", "Sec-WebSocket-Version: 13"),
    "short-key": ws_request("GET / HTTP/1.1", "Host: x", "Connection: upgrade", "Upgrade: WebSocket", "Sec-WebSocket-Version: 13", "Sec-WebSocket-Key: abc"),
}
SOCKET_CASES = [Case(f"ws-{name}", SOCKET_ARGS, socket_script=script) for name, script in SOCKETS.items()]  # type: ignore[arg-type]

CASES: list[Case] = [*PRINT_CASES, *JSON_CASES, *RPC_CASES, *SOCKET_CASES, *acp_cases.cases()]
