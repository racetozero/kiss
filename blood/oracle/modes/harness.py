"""Runs one case of the oracle: the scripted provider, the files, the program and its client."""

from __future__ import annotations

import base64
import json
import os
import re
import socket
import struct
import subprocess
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LIMIT = 20.0


def frame(delta: dict[str, object], finish: str | None = None, usage: dict[str, object] | None = None) -> str:
    choice: dict[str, object] = {"index": 0, "delta": delta}
    if finish:
        choice["finish_reason"] = finish
    body: dict[str, object] = {"id": "mock", "object": "chat.completion.chunk", "choices": [choice]}
    if usage:
        body["usage"] = usage
    return f"data: {json.dumps(body)}\n\n"


USAGE: dict[str, object] = {"prompt_tokens": 10, "prompt_tokens_details": {"cached_tokens": 4}, "completion_tokens": 5, "total_tokens": 15}


@dataclass
class Reply:
    """An answer of the provider."""

    body: str
    status: int = 200
    # Waits this long before the body.
    delay: float = 0.0
    # Holds the connection open after the body until the client leaves.
    hangs: bool = False
    headers: dict[str, str] = field(default_factory=dict)


def text(*pieces: str, finish: str = "stop") -> Reply:
    return Reply("".join(frame({"content": piece}) for piece in pieces) + frame({}, finish, USAGE) + "data: [DONE]\n\n")


def calls(*tools: tuple[str, str, dict[str, object]]) -> Reply:
    frames = [
        frame({"tool_calls": [{"index": i, "id": call_id, "type": "function", "function": {"name": name, "arguments": json.dumps(arguments)}}]})
        for i, (call_id, name, arguments) in enumerate(tools)
    ]
    return Reply("".join(frames) + frame({}, "tool_calls", USAGE) + "data: [DONE]\n\n")


def thinks(thought: str, answer: str) -> Reply:
    return Reply(frame({"reasoning_content": thought}) + frame({"content": answer}) + frame({}, "stop", USAGE) + "data: [DONE]\n\n")


class Provider:
    def __init__(self, replies: list[Reply]) -> None:
        self.replies = replies
        self.requests: list[str] = []
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        provider = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self) -> None:  # noqa: N802
                body = self.rfile.read(int(self.headers.get("content-length", "0"))).decode()
                with provider.lock:
                    index = len(provider.requests)
                    provider.requests.append(body)
                reply = provider.replies[min(index, len(provider.replies) - 1)]
                if reply.delay:
                    provider.stopped.wait(reply.delay)
                try:
                    self.send_response(reply.status)
                    self.send_header("content-type", "text/event-stream" if reply.status == 200 else "application/json")
                    self.send_header("connection", "close")
                    for name, value in reply.headers.items():
                        self.send_header(name, value)
                    self.end_headers()
                    self.wfile.write(reply.body.encode())
                    self.wfile.flush()
                    if reply.hangs:
                        provider.stopped.wait(LIMIT)
                except OSError:
                    pass
                self.close_connection = True

            def do_GET(self) -> None:  # noqa: N802
                self.send_error(404)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port: int = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, args=(0.05,), daemon=True).start()

    def close(self) -> None:
        self.stopped.set()
        self.server.shutdown()
        self.server.server_close()


@dataclass
class Outcome:
    code: int
    streams: list[tuple[str, str]]
    requests: list[str]
    files: dict[str, str]
    port: int


class Client:
    """Lines of JSON to a program and from it. A script calls `ask` and `wait`."""

    def __init__(self, process: subprocess.Popen[bytes], root: Path, provider: Provider) -> None:
        self.process = process
        self.root = root
        self.provider = provider
        self.lines: list[str] = []
        self.changed = threading.Condition()
        self.ended = False
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        assert self.process.stdout
        for line in self.process.stdout:
            with self.changed:
                self.lines.append(line.decode(errors="surrogateescape").rstrip("\n"))
                self.changed.notify_all()
        with self.changed:
            self.ended = True
            self.changed.notify_all()

    def send(self, message: object) -> None:
        line = message if isinstance(message, str) else json.dumps(message, ensure_ascii=False)
        self.send_raw(line.encode() + b"\n")

    def send_raw(self, data: bytes) -> None:
        assert self.process.stdin
        try:
            self.process.stdin.write(data)
            self.process.stdin.flush()
        except OSError:
            pass

    def wait(self, matches: Callable[[dict[str, object]], bool], count: int = 1) -> dict[str, object]:
        """Waits until `count` lines match, and gives the last of them."""
        end = time.monotonic() + LIMIT
        with self.changed:
            while True:
                found = [value for line in self.lines if matches(value := parsed(line))]
                if len(found) >= count:
                    return found[count - 1]
                if self.ended or not self.changed.wait(end - time.monotonic()):
                    return {}

    def ask(self, message: dict[str, object]) -> dict[str, object]:
        """Sends a request and waits for its answer, whose `id` is the same."""
        self.send(message)
        return self.wait(lambda v: v.get("id") == message["id"] and "method" not in v and v.get("type") != "bash_execution_update")

    def settled(self, count: int = 1) -> None:
        self.wait(lambda v: v.get("type") == "agent_settled", count)

    def close_input(self) -> None:
        assert self.process.stdin
        try:
            self.process.stdin.close()
        except OSError:
            pass


def parsed(line: str) -> dict[str, object]:
    try:
        value = json.loads(line)
    except ValueError:
        return {}
    return value if isinstance(value, dict) else {}


@dataclass
class Case:
    name: str
    args: list[str]
    replies: list[Reply] = field(default_factory=lambda: [text("hello")])
    # What standard input holds. `.None` stands for a script or for no input.
    stdin: bytes | None = None
    # Files by their path below the root. The working directory is `work`, the home `home`.
    files: dict[str, str | bytes] = field(default_factory=dict)
    env: dict[str, str] = field(default_factory=dict)
    # Talks to the program while it runs.
    script: Callable[[Client], None] | None = None
    # More runs before the one that counts, in the same directory.
    before: list["Case"] = field(default_factory=list)
    # Members of the model in the catalog.
    model: dict[str, object] = field(default_factory=dict)
    # Whether the order of answers against events is fixed, as in ACP.
    is_ordered: bool = False
    # A connection over WebSocket instead of standard input.
    socket_script: Callable[["SocketClient"], None] | None = None


def catalog(port: int, model: dict[str, object]) -> str:
    models = [
        {"id": "mock-1", "name": "Mock 1", "contextWindow": 128000, "maxTokens": 4096, **model},
        {"id": "mock-2", "name": "Mock 2", "reasoning": True, "contextWindow": 64000, "maxTokens": 4096},
    ]
    return json.dumps({"providers": {"mock": {
        "name": "Mock", "baseUrl": f"http://127.0.0.1:{port}/v1", "api": "openai-completions", "apiKey": "mock-key",
        "compat": {"supportsUsageInStreaming": False, "supportsDeveloperRole": False, "supportsReasoningEffort": False},
        "models": models,
    }}})


def run_case(case: Case, program: Path, root: Path) -> Outcome:
    (root / "work").mkdir()
    (root / "home").mkdir()
    (root / "tmp").mkdir()
    for i, (name, content) in enumerate(case.files.items()):
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content if isinstance(content, bytes) else content.replace("$ROOT", str(root)).encode())
        # Linux gives several new files the same time, and lists of sessions go by that time.
        moment = time.time_ns() - (len(case.files) - i) * 10**7
        os.utime(path, ns=(moment, moment))
    for earlier in case.before:
        run_program(earlier, program, root)
    outcome = run_program(case, program, root)
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root).as_posix()
        if path.is_file() and name != "models.json":
            outcome.files[name] = path.read_text(errors="surrogateescape")
    return outcome


def run_program(case: Case, program: Path, root: Path) -> Outcome:
    provider = Provider(case.replies)
    (root / "models.json").write_text(catalog(provider.port, case.model))
    env = {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "TMPDIR": str(root / "tmp"), "KISS_MODELS_FILE": str(root / "models.json"), **case.env}
    args = [arg.replace("$ROOT", str(root)) for arg in case.args]
    for i, arg in enumerate(args):
        # The id of a session of an earlier run, by its place in time.
        if match := re.fullmatch(r"\$SESSION(\d*)", arg):
            files = sorted((root / "home").rglob("*.jsonl"), key=lambda p: p.stat().st_mtime_ns)
            args[i] = files[int(match[1] or 0)].name.split("_")[1].removesuffix(".jsonl")
    process = subprocess.Popen([program, *args], cwd=root / "work", env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    streams: list[tuple[str, str]]
    try:
        if case.socket_script:
            streams = run_socket(case.socket_script, process)
        elif case.script:
            errors = bytearray()
            reader = threading.Thread(target=lambda: errors.extend(process.stderr.read() if process.stderr else b""), daemon=True)
            reader.start()
            client = Client(process, root, provider)
            case.script(client)
            client.close_input()
            process.wait(LIMIT)
            reader.join(LIMIT)
            client.wait(lambda _: False)
            streams = split_lines(client.lines, case.is_ordered) + [("stderr", errors.decode(errors="surrogateescape"))]
        else:
            out, err = process.communicate(case.stdin or b"", LIMIT)
            streams = [("stdout", out.decode(errors="surrogateescape")), ("stderr", err.decode(errors="surrogateescape"))]
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        streams = [("timeout", "the program did not end")]
    provider.close()
    return Outcome(process.returncode, streams, provider.requests, {}, provider.port)


def split_lines(lines: list[str], is_ordered: bool) -> list[tuple[str, str]]:
    """Answers and events of RPC mode come from different tasks, so only the order in each counts."""
    if is_ordered:
        return [("stdout", "\n".join(lines))]
    answers = [line for line in lines if parsed(line).get("type") == "response"]
    events = [line for line in lines if parsed(line).get("type") != "response"]
    return [("answers", "\n".join(answers)), ("events", "\n".join(events))]


class SocketClient:
    """A small WebSocket client that can also break the rules."""

    def __init__(self, port: int) -> None:
        self.port = port
        self.log: list[str] = []
        self.connection: socket.socket | None = None
        self.buffer = b""

    def connect(self, request: str | None = None) -> None:
        self.buffer = b""
        self.connection = socket.create_connection(("127.0.0.1", self.port), LIMIT)
        self.connection.settimeout(LIMIT)
        key = base64.b64encode(b"0123456789abcdef").decode()
        request = request or f"GET / HTTP/1.1\r\nHost: x\r\nConnection: keep-alive, Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n"
        self.connection.sendall(request.encode())
        while b"\r\n\r\n" not in self.buffer and self._more():
            pass
        head, _, self.buffer = self.buffer.partition(b"\r\n\r\n")
        self.log.append(f"handshake {head.decode()!r}")

    def _more(self) -> bool:
        assert self.connection
        try:
            data = self.connection.recv(65536)
        except OSError:
            return False
        self.buffer += data
        return bool(data)

    def send(self, payload: bytes | str, opcode: int = 1, is_last: bool = True, is_masked: bool = True) -> None:
        assert self.connection
        data = payload.encode() if isinstance(payload, str) else payload
        head = bytes([(0x80 if is_last else 0) | opcode])
        bit = 0x80 if is_masked else 0
        if len(data) < 126:
            head += bytes([bit | len(data)])
        elif len(data) < 65536:
            head += bytes([bit | 126]) + struct.pack(">H", len(data))
        else:
            head += bytes([bit | 127]) + struct.pack(">Q", len(data))
        mask = b"\x01\x02\x03\x04"
        if is_masked:
            head += mask
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        try:
            self.connection.sendall(head + data)
        except OSError:
            self.log.append("the server is gone")

    def frame(self) -> tuple[int, bytes] | None:
        while True:
            b = self.buffer
            if len(b) >= 2:
                size, at = b[1] & 127, 2
                if size == 126 and len(b) >= 4:
                    size, at = struct.unpack(">H", b[2:4])[0], 4
                elif size == 127 and len(b) >= 10:
                    size, at = struct.unpack(">Q", b[2:10])[0], 10
                elif size >= 126:
                    size = 1 << 62
                if len(b) >= at + size:
                    self.buffer = b[at + size:]
                    return b[0], b[at:at + size]
            if not self._more():
                return None

    def until(self, needle: str, keep: Callable[[str], bool] = lambda _: True) -> None:
        """Logs frames up to the first one that contains `needle`, or the end."""
        while True:
            frame = self.frame()
            if frame is None:
                self.log.append("end")
                return
            content = frame[1].decode(errors="surrogateescape")
            if keep(content):
                self.log.append(f"{frame[0]:#x} {content}")
            if needle in content:
                return

    def take(self, count: int) -> None:
        """Logs `count` frames in the order of their text: Rust answers the commands of one message
        in tasks of their own."""
        frames = [self.frame() for _ in range(count)]
        self.log += sorted("end" if f is None else f"{f[0]:#x} {f[1].decode(errors='surrogateescape')}" for f in frames)

    def close(self) -> None:
        if self.connection:
            self.connection.close()


def run_socket(script: Callable[[SocketClient], None], process: subprocess.Popen[bytes]) -> list[tuple[str, str]]:
    assert process.stderr
    first = process.stderr.readline().decode()
    port = int(first.rsplit(":", 1)[1]) if ":" in first else 0
    client = SocketClient(port)
    script(client)
    client.close()
    time.sleep(0.3)
    process.kill()
    errors = process.stderr.read().decode()
    process.wait()
    os.sched_yield() if hasattr(os, "sched_yield") else None
    return [("frames", "\n".join(client.log)), ("stderr", first.replace(str(port), "PORT") + errors)]
