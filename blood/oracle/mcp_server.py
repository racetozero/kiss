"""The scripted servers of the MCP oracle. Each one records every message that it receives.

    mcp_server.py stdio KIND LOG     a tool server on standard input and output

`mcp_cases.py` imports this file for the servers on loopback: `Http` and `Browser`.
"""

import base64
import hashlib
import json
import os
import socket
import socketserver
import struct
import sys
import threading
import time

IMAGE = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="

TOOLS = [
    {"name": "echo", "title": "Echo", "description": "Echo a value\nsecond line", "inputSchema": {"type": "object", "properties": {"value": {"type": "string"}}}, "annotations": {"readOnlyHint": True, "x": 1}},
    {"name": "beta", "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}, "unknown": [1]},
    {"name": "Alpha", "description": "The café tool", "inputSchema": {"z": 1, "a": {"b": None}}, "_meta": {"k": 2}},
    {"name": "headed", "inputSchema": {"type": "object", "properties": {"region": {"type": "string", "x-mcp-header": "Region"}, "n": {"type": "integer", "x-mcp-header": "Count"}}}},
]

BLOCKS = {
    "image": [{"type": "image", "data": IMAGE, "mimeType": "image/png"}],
    "audio": [{"type": "audio", "data": "AAAA", "mimeType": "audio/wav", "extra": 1}],
    "resource": [
        {"type": "resource", "resource": {"uri": "a:b", "mimeType": "text/plain", "text": "hi\n", "_meta": {"q": 1}, "zz": 0}, "annotations": {"priority": 0.8, "audience": ["user"], "lastModified": "2026"}},
        {"type": "resource", "resource": {"uri": "a:c", "blob": "AAAA"}, "_meta": {"z": 1, "a": 2}},
    ],
    "link": [{"type": "resource_link", "uri": "file:///x", "name": "x", "size": 5}],
    "mixed": [{"type": "text", "text": "one", "annotations": {"priority": 0.1}}, {"type": "text", "text": ""}],
    "empty": [],
    "long": [{"type": "text", "text": "é" * 60_000}],
}


def result(kind: str, name: str, params: dict) -> dict:
    if name in BLOCKS:
        return {"content": BLOCKS[name]}
    if name == "structured":
        return {"content": [], "structuredContent": {"b": 1.5, "a": [None]}, "_meta": {"m": True}, "other": 1}
    if name == "failing":
        return {"content": [{"type": "text", "text": "it broke"}], "isError": True}
    if name == "bad":
        return "text"
    if name == "bad_block":
        return {"content": [{"type": "picture"}]}
    if name == "bad_content":
        return {"content": 5}
    if name == "nothing":
        return {}
    if name == "custom":
        return {"foo": 1}
    if name == "task":
        return {"resultType": "task", "taskId": "t", "status": "working", "createdAt": "a", "lastUpdatedAt": "b", "ttlMs": 5}
    if name == "input":
        return {"resultType": "input_required", "requestState": "s"}
    return {"content": [{"type": "text", "text": json.dumps(params.get("arguments"), sort_keys=True)}], "isError": False}


REQUESTS = [
    {"jsonrpc": "2.0", "id": "p1", "method": "ping"},
    {"jsonrpc": "2.0", "id": 7, "method": "roots/list"},
    {"jsonrpc": "2.0", "id": 8, "method": "sampling/createMessage", "params": {"messages": [], "maxTokens": 5}},
    {"jsonrpc": "2.0", "id": 9, "method": "elicitation/create", "params": {"message": "m", "requestedSchema": {"type": "object", "properties": {}}}},
    {"jsonrpc": "2.0", "id": 10, "method": "made/up", "params": {"a": 1}},
]


def answers(kind: str, m: dict, state: dict) -> list:
    """What a server of `kind` does after the message `m`: messages, ("raw", text), ("sleep", s), ("exit",)."""
    method = m.get("method")
    if method is None or "id" not in m:
        return []
    params = m.get("params") or {}
    reply = lambda value: [{"jsonrpc": "2.0", "id": m["id"], "result": value}]
    refuse = lambda code, text, **more: [{"jsonrpc": "2.0", "id": m["id"], "error": {"code": code, "message": text, **more}}]
    if kind == "silent":
        return []
    if kind == "stateless" and method not in ("server/discover", "tools/list", "tools/call", "resources/list", "resources/read", "prompts/list", "prompts/get"):
        return refuse(-32022, "Unsupported protocol version", data={"supported": ["2026-07-28"]})
    if kind == "refuses" and method in ("initialize", "server/discover"):
        return refuse(-32600, "go away")
    if method == "initialize":
        if kind == "slow_start":
            return [("sleep", 0.6)] + reply({"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}})
        if kind == "old_version":
            return reply({"protocolVersion": "2024-11-05", "capabilities": {"tools": {"listChanged": True}}, "serverInfo": {"name": "s", "version": "1"}, "instructions": "Use well"})
        if kind == "odd_version":
            return reply({"protocolVersion": "1999-01-01", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}})
        if kind == "bad_start":
            return reply({"capabilities": {}})
        if kind == "wrong_id":
            return [{"jsonrpc": "2.0", "id": 99, "result": {}}]
        if kind == "dies":
            return [("exit",)]
        noise = [("raw", "Starting up...\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{\"level\":\"info\",\"data\":\"x\"}}\n")] if kind == "noisy" else []
        return noise + reply({"protocolVersion": params.get("protocolVersion", "2025-11-25"), "capabilities": {"tools": {}, "resources": {}, "prompts": {}}, "serverInfo": {"name": "s", "version": "1"}})
    if method == "server/discover":
        if kind != "stateless":
            return refuse(-32601, "Method not found")
        return reply({"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}, "ttlMs": 0, "cacheScope": "private"})
    if method == "tools/list":
        if kind == "paged":
            page = int(params.get("cursor") or 0)
            out = {"tools": [{"name": f"t{page}", "inputSchema": {}}]}
            return reply(out | ({"nextCursor": str(page + 1)} if page < 3 else {}))
        if kind == "endless":
            return reply({"tools": [], "nextCursor": "again"})
        if kind == "bad_list":
            return reply({"tools": [{"name": "no schema"}]})
        if kind == "cached":
            state["lists"] = state.get("lists", 0) + 1
            return reply({"tools": [{"name": f"list{state['lists']}", "inputSchema": {}}], "ttlMs": 60_000, "cacheScope": "private"})
        if kind == "list_error":
            return refuse(-32603, "no list", data="why")
        return reply({"tools": TOOLS})
    if method == "tools/call":
        name = params.get("name")
        if name == "rpc_error":
            return refuse(-32000, "boom", data={"a": 1})
        if name == "hang":
            return []
        if name == "slow":
            return [("sleep", 0.25)] + reply(result(kind, name, params))
        if name == "exit":
            return [("exit",)]
        if name == "env":
            keep = {k: v for k, v in os.environ.items() if k not in ("PATH", "__CF_USER_TEXT_ENCODING", "LC_CTYPE", "SHLVL", "PWD", "OLDPWD", "_")}
            return reply({"content": [{"type": "text", "text": json.dumps([keep, os.getcwd(), sys.argv[4:]], sort_keys=True)}]})
        if name == "changed":
            return [{"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}] + reply(result(kind, name, params))
        if name == "progress":
            token = (params.get("_meta") or {}).get("progressToken")
            return [{"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": token, "progress": i, "total": 2}} for i in (1, 2)] + reply(result(kind, name, params))
        if name == "ask":
            return REQUESTS + [("sleep", 0.1)] + reply(result(kind, name, params))
        if name == "garbage":
            return [("raw", "not json\n[1,2]\n{\"jsonrpc\":\"1.0\",\"id\":1}\n5\n{\"jsonrpc\":\"2.0\"}\n")] + reply(result(kind, name, params))
        if name == "twice":
            return reply(result(kind, name, params)) * 2
        return reply(result(kind, name, params))
    if method == "resources/list":
        return reply({"resources": [{"uri": "test://note", "name": "note", "mimeType": "text/plain", "size": 3, "zz": 1}, {"uri": "test://b", "name": "b", "description": "d"}]})
    if method == "resources/read":
        if params.get("uri") == "missing":
            return refuse(-32002, "Resource not found")
        return reply({"contents": [{"uri": params.get("uri"), "text": "body", "mimeType": "text/plain"}, {"uri": "x", "blob": "AA=="}], "extra": 1})
    if method == "prompts/list":
        return reply({"prompts": [{"name": "review", "title": "R", "arguments": [{"name": "code", "required": True}]}, {"name": "b"}]})
    if method == "prompts/get":
        return reply({"description": "Review", "messages": [{"role": "user", "content": {"type": "text", "text": "x", "annotations": {"priority": 0.3}}}, {"role": "assistant", "content": BLOCKS["resource"][0]}]})
    return refuse(-32601, "Method not found")


def stdio(kind: str, log: str) -> None:
    lock, state = threading.Lock(), {}

    def play(message: dict) -> None:
        for step in answers(kind, message, state):
            if isinstance(step, dict):
                step = ("raw", json.dumps(step, ensure_ascii=False) + "\n")
            if step[0] == "sleep":
                time.sleep(step[1])
            elif step[0] == "exit":
                os._exit(3)
            else:
                with lock:
                    os.write(1, step[1].encode())

    with open(log, "a") as out:
        out.write("start\n")
        out.flush()
        for line in sys.stdin.buffer:
            text = line.decode()
            out.write(text)
            out.flush()
            message = json.loads(text)
            if kind == "deaf_after_start" and message.get("method") == "tools/call":
                os.close(0)
                time.sleep(30)
            # A slow call must not hold up the next one.
            waits = message.get("method") == "tools/call" and (message.get("params") or {}).get("name") == "slow"
            if waits:
                threading.Thread(target=play, args=(message,), daemon=True).start()
            else:
                play(message)
        out.write("end\n")


# Loopback.

SKIPPED = {"user-agent", "accept-encoding", "content-length", "connection", "host"}


class Request:
    def __init__(self, method: str, path: str, headers: dict, body: bytes) -> None:
        self.method, self.path, self.headers, self.body = method, path, headers, body
        try:
            self.json = json.loads(body) if body else None
        except ValueError:
            self.json = None


class Http:
    """A server whose `handle(request, server)` answers `(status, headers, body)`. A body that is a
    list becomes a stream: bytes go out as they are, a number waits so many seconds, and `None` breaks
    the connection."""

    def __init__(self, handle) -> None:
        self.handle, self.log, self.state, self.lock = handle, [], {}, threading.Lock()
        self.halted = threading.Event()
        outer = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self) -> None:
                try:
                    while outer.serve(self.rfile, self.wfile):
                        pass
                except OSError:
                    pass

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads, allow_reuse_address, request_queue_size = True, True, 64

        self.server = Server(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True).start()

    def close(self) -> None:
        self.halted.set()
        self.server.shutdown()
        self.server.server_close()

    def serve(self, rfile, wfile) -> bool:
        first = rfile.readline().decode().split()
        if len(first) < 3:
            return False
        headers = {}
        while (line := rfile.readline().decode().rstrip("\r\n")):
            name, value = line.split(":", 1)
            headers[name.lower()] = value.strip()
        body = rfile.read(int(headers.get("content-length", 0)))
        request = Request(first[0], first[1], headers, body)
        shown = {k: v for k, v in sorted(headers.items()) if k not in SKIPPED}
        with self.lock:
            self.log.append([request.method, request.path, shown, request.json if request.json is not None else body.decode()])
        status, more, answer = self.handle(request, self)
        head = f"HTTP/1.1 {status}\r\n" + "".join(f"{k}: {v}\r\n" for k, v in more.items())
        if not isinstance(answer, list):
            data = answer if isinstance(answer, bytes) else answer.encode()
            wfile.write(f"{head}Content-Length: {len(data)}\r\n\r\n".encode() + data)
            wfile.flush()
            return True
        wfile.write(f"{head}Transfer-Encoding: chunked\r\n\r\n".encode())
        wfile.flush()
        for part in answer:
            if part is None:
                return False
            if isinstance(part, (int, float)):
                self.halted.wait(part)
                continue
            wfile.write(f"{len(part):x}\r\n".encode() + part + b"\r\n")
            wfile.flush()
        wfile.write(b"0\r\n\r\n")
        wfile.flush()
        return True


def event(message, **fields) -> bytes:
    lines = "".join(f"{k}: {v}\n" for k, v in fields.items())
    return f"{lines}data: {json.dumps(message, ensure_ascii=False) if message != '' else ''}\n\n".encode()


def tool_server(kind: str = "main", sse: bool = False, sessions: bool = False, stream: list | None = None):
    """The HTTP form of `answers`. `stream` is what a GET gets."""

    def handle(r: Request, s: Http):
        state = s.state
        if r.method == "GET":
            return ("200 OK", {"Content-Type": "text/event-stream"}, stream) if stream is not None else ("405 Method Not Allowed", {}, "")
        if r.method == "DELETE":
            return "200 OK", {}, ""
        m = r.json
        more = {}
        if sessions:
            if m.get("method") == "initialize":
                state["session"] = state.get("session", 0) + 1
                more["Mcp-Session-Id"] = f"session-{state['session']}"
            elif r.headers.get("mcp-session-id") != f"session-{state['session']}":
                return "404 Not Found", {}, "gone"
            if m.get("method") == "tools/call" and m["params"]["name"] == "expire" and not state.get("expired"):
                # No client has the next session, so every later message is refused, too.
                state["expired"] = True
                state["session"] += 1
                return "404 Not Found", {}, "gone"
        if "id" not in m or "method" not in m:
            return "202 Accepted", more, ""
        steps = answers(kind, m, state)
        if sse or len(steps) != 1 or not isinstance(steps[0], dict):
            parts = []
            for step in steps:
                if isinstance(step, dict):
                    parts.append(event(step))
                elif step[0] == "sleep":
                    parts.append(step[1])
                elif step[0] == "exit":
                    parts.append(None)
            if not steps:
                parts.append(30)
            return "200 OK", more | {"Content-Type": "text/event-stream"}, parts
        failed = kind == "stateless" and "error" in steps[0]
        return ("400 Bad Request" if failed else "200 OK"), more | {"Content-Type": "application/json"}, json.dumps(steps[0], ensure_ascii=False)

    return handle


class Browser:
    """Chrome's DevTools protocol as far as the bridge uses it. `script(message, browser)` answers the
    messages that go back."""

    def __init__(self, script) -> None:
        self.log, self.script, self.state = [], script, {}
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def close(self) -> None:
        self.listener.close()

    def accept(self) -> None:
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError:
                return
            threading.Thread(target=self.serve, args=(conn,), daemon=True).start()

    def serve(self, conn) -> None:
        try:
            file = conn.makefile("rb")
            path, key = file.readline().decode().split()[1], ""
            while (line := file.readline().decode().strip()):
                if line.lower().startswith("sec-websocket-key:"):
                    key = line.split(":", 1)[1].strip()
            if path == "/json/version":
                body = json.dumps(self.script({"method": "version"}, self)).encode()
                conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
                return
            self.log.append(["connect", path])
            accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            conn.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())
            while True:
                head = file.read(2)
                if len(head) < 2:
                    break
                size = head[1] & 127
                if size == 126:
                    size = struct.unpack(">H", file.read(2))[0]
                elif size == 127:
                    size = struct.unpack(">Q", file.read(8))[0]
                mask = file.read(4)
                data = bytes(b ^ mask[i & 3] for i, b in enumerate(file.read(size)))
                if head[0] & 15 == 8:
                    break
                message = json.loads(data)
                self.log.append(message)
                for out in self.script(message, self):
                    if isinstance(out, (int, float)):
                        time.sleep(out)
                    elif out is None:
                        conn.close()
                        return
                    else:
                        text = json.dumps(out, ensure_ascii=False).encode()
                        size = bytes([len(text)]) if len(text) < 126 else b"\x7e" + struct.pack(">H", len(text))
                        conn.sendall(b"\x81" + size + text)
        except OSError:
            pass


if __name__ == "__main__":
    stdio(sys.argv[2], sys.argv[3])
