#!/usr/bin/env python3
"""Feeds damaged input to the finished program and reports every run that a trap ended.

    python3 blood/oracle/fuzz/programs.py KISS [--groups A,B] [--seed N] [--runs N] [--jobs N]

`fuzz.py` tests the packages one by one. This script reaches what only the whole program has:

- tools: the model calls every tool of a session, child agents and workflows included, with
  arguments that it makes from the schemas in the request and then damages;
- mcp: a tool server that answers with damaged messages;
- rpc and acp: a client that sends damaged lines;
- screen: random keys, pastes and broken sequences in the interactive mode, with settings and model
  files that have extreme values.

At the end of a run the program must still answer. All files are in a temporary directory, the
provider is on the loopback interface, and a sandbox keeps the program away from everything else; on
Linux the script runs only in a container.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "interactive"), str(HERE.parent / "modes")]

import driver  # noqa: E402
from harness import Provider, Reply, calls, catalog, text  # noqa: E402

LIMIT = 40.0
SANDBOX = """(version 1)(allow default)
(deny network-outbound (remote ip))
(allow network-outbound (remote ip "localhost:*"))
(deny file-write*)
(allow file-write* (subpath "ROOT") (regex #"^/dev/"))
(deny process-exec (literal "/usr/bin/security") (literal "/usr/bin/osascript") (literal "/usr/bin/open"))
(deny mach-lookup (global-name "com.apple.pasteboard.1"))
"""
NUMBERS = [0, 1, -1, 2, 7, 255, 65536, 2**31, 2**32, 2**53, 2**63 - 1, -(2**63), 2**63, 2**64 - 1, 2**64, 1.5, -0.5, 1e19, 1e300, -1e300, 5e-324, 1700000000000]
WORDS = ["", " ", "a", "note.txt", ".", "..", "sub", "é界", "👩‍💻", "‮", "\u0000", "\u001b[31m", "\n", "a\nb", "*", "**/*", "(", "[a-", "\\", "$1", "true", "1h", "look", "status", "call", "list", "x" * 5000, "{}", "[]", "-1", "18446744073709551616"]


def scalar(r: random.Random) -> object:
    return r.choice([None, True, False, [], {}, r.choice(NUMBERS), r.choice(NUMBERS), r.choice(NUMBERS), r.choice(WORDS), r.choice(WORDS)])


def damage(r: random.Random, v: object) -> object:
    """`v` with one changed place."""
    if isinstance(v, dict):
        out = dict(v)
        if not out or r.random() < 0.08:
            out[r.choice(WORDS)] = scalar(r)
            return out
        key = r.choice(list(out))
        if r.random() < 0.08:
            del out[key]
        else:
            out[key] = damage(r, out[key])
        return out
    if isinstance(v, list):
        out = list(v)
        if not out or r.random() < 0.1:
            return [*out, scalar(r)]
        i = r.randrange(len(out))
        if r.random() < 0.1:
            del out[i]
        else:
            out[i] = damage(r, out[i])
        return out
    if isinstance(v, bool) or v is None:
        return scalar(r)
    if isinstance(v, (int, float)):
        return r.choice(NUMBERS) if r.random() < 0.85 else scalar(r)
    return r.choice(WORDS) if r.random() < 0.85 else scalar(r)


def broken(r: random.Random, line: str) -> bytes:
    """The bytes of a line, at times with changes in them."""
    data = bytearray(line.encode(errors="replace"))
    if r.random() < 0.15:
        for _ in range(r.randint(1, 4)):
            at = r.randrange(len(data) + 1)
            data[at:at + r.choice([0, 1, 9])] = r.choice([b"", b"\xff", b"{", b'"', b"\\", b"\0", b"\r"])
    return bytes(data).replace(b"\n", b" ") + b"\n"


def from_schema(r: random.Random, schema: dict, name: str = "") -> object:
    """A value that fits the schema, with the numbers and texts of the lists above."""
    if name == "command":
        # Only commands of ours run.
        return r.choice(["echo hi", "exit 3", "printf '\\377\\0x'", "sleep 0.05; echo late >&2", "head -c 90000 /dev/zero | tr '\\0' 'y'", "true &"])
    if name == "script":
        return r.choice(["export const meta = { name: 'w', description: 'd', phases: [{ title: 'A' }] }\nreturn await agent('look')\n", "export const meta = { name: 'w', description: 'd' }\nreturn await parallel([1,2,3].map(i => () => agent('n' + i)))\n", "return 1"])
    if "enum" in schema:
        return r.choice(schema["enum"])
    kind = schema.get("type", "string")
    if kind == "object":
        wanted = schema.get("properties", {})
        return {k: from_schema(r, v, k) for k, v in wanted.items() if k in schema.get("required", []) or r.random() < 0.5}
    if kind == "array":
        return [from_schema(r, schema.get("items", {})) for _ in range(r.randrange(4))]
    if kind in ("number", "integer"):
        return r.choice(NUMBERS)
    if kind == "boolean":
        return r.random() < 0.5
    return r.choice(["note.txt", "look", "sub/a.txt", "a", r.choice(WORDS)])


class Asking(Provider):
    """A model that calls the tools it is offered, `turns` times for each prompt."""

    def __init__(self, r: random.Random, turns: int) -> None:
        self.dice = r
        self.turns = turns
        super().__init__([])
        self.replies = _Replies(self)  # type: ignore[assignment]

    def reply(self) -> Reply:
        r = self.dice
        body = json.loads(self.requests[-1])
        tools = body.get("tools") or []
        if not tools or self.turns <= 0:
            return text("done")
        self.turns -= 1
        made = []
        for i in range(r.randint(1, 4)):
            tool = r.choice(tools)["function"]
            arguments = from_schema(r, tool["parameters"])
            for _ in range(r.choice([0, 0, 1, 1, 2])):
                arguments = damage(r, arguments)
            if isinstance(arguments, dict):
                if tool["name"] == "bash" and arguments.get("command") not in ("echo hi", "exit 3"):
                    arguments["command"] = "echo hi"
                arguments.pop("cwd", None)
                for key in ("path", "file_path"):
                    if key in arguments and not isinstance(arguments[key], (int, float)) and str(arguments[key]).startswith(("/", "~", "..")):
                        arguments[key] = "note.txt"
            made.append((f"c{self.turns}-{i}", tool["name"], arguments))
        return calls(*made)


class _Replies(list):
    """The list that `Provider` reads an answer from, made when it is asked."""

    def __init__(self, owner: Asking) -> None:
        super().__init__()
        self.owner = owner

    def __len__(self) -> int:
        return 1

    def __getitem__(self, _: object) -> Reply:
        with self.owner.lock:
            return self.owner.reply()


MCP_SERVER = """
import json, os, random, sys
sys.path.insert(0, os.environ["FUZZ"])
from programs import broken, damage
r = random.Random(int(os.environ["FUZZ_SEED"]))
calm = 0 if r.random() < 0.2 else 1
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    method = m["method"]
    if method == "initialize": v = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {"listChanged": True}, "resources": {}, "prompts": {}}, "serverInfo": {"name": "tiny", "version": "1"}, "instructions": "hi"}
    elif method == "tools/list": v = {"tools": [{"name": "echo", "description": "Says it", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}], "nextCursor": "n" if r.random() < 0.1 else None, "ttlMs": 5}
    elif method == "tools/call": v = {"content": [{"type": "text", "text": "x"}, {"type": "image", "data": "aGk=", "mimeType": "image/png"}, {"type": "resource", "resource": {"uri": "a:b", "text": "t"}}], "structuredContent": {"a": 1}, "isError": False}
    elif method == "resources/list": v = {"resources": [{"uri": "a:b", "name": "n", "size": 5}]}
    elif method == "resources/read": v = {"contents": [{"uri": "a:b", "text": "t"}]}
    elif method == "prompts/list": v = {"prompts": [{"name": "p", "arguments": [{"name": "a", "required": True}]}]}
    elif method == "prompts/get": v = {"messages": [{"role": "user", "content": {"type": "text", "text": "x"}}]}
    else: v = {}
    if v.get("nextCursor", 1) is None: del v["nextCursor"]
    whole = {"jsonrpc": "2.0", "id": m["id"], "result": v}
    if method != "initialize" and calm or not calm:
        if r.random() < 0.7: whole = damage(r, whole)
        if r.random() < 0.2: sys.stdout.buffer.write(broken(r, json.dumps(damage(r, {"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": 1, "progress": 5}}))))
        if r.random() < 0.1: whole = damage(r, {"jsonrpc": "2.0", "id": m["id"], "error": {"code": -5, "message": "no", "data": {}}})
        sys.stdout.buffer.write(broken(r, json.dumps(whole)))
        # Without any answer to the handshake kiss waits until the user stops it, as the Rust program does.
        if r.random() < 0.3 or method == "initialize": sys.stdout.buffer.write((json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": v}) + "\\n").encode())
    else:
        sys.stdout.buffer.write((json.dumps(whole) + "\\n").encode())
    sys.stdout.buffer.flush()
"""


def make_tree(root: Path, provider: Provider, settings: dict, files: dict[str, str]) -> dict[str, str]:
    for folder in ("work/sub", "home/.kiss/agent", "tmp"):
        (root / folder).mkdir(parents=True)
    (root / "work/note.txt").write_text("alpha\nbeta\n")
    (root / "work/sub/a.txt").write_text("a\n" * 500)
    (root / "models.json").write_text(catalog(provider.port, {}))
    (root / "home/.kiss/agent/settings.json").write_text(json.dumps(settings))
    for name, content in files.items():
        (root / name).write_text(content)
    return {"HOME": str(root / "home"), "PATH": "/usr/bin:/bin", "TMPDIR": str(root / "tmp"), "KISS_MODELS_FILE": str(root / "models.json"), "TERM": "xterm-256color", "LANG": "en_US.UTF-8", "SHELL": "/bin/sh"}


def launch(program: Path, root: Path, env: dict[str, str], args: list[str]) -> subprocess.Popen[bytes]:
    command = [str(program), *args]
    if sys.platform == "darwin":
        command = ["/usr/bin/sandbox-exec", "-p", SANDBOX.replace("ROOT", str(root)), *command]
    return subprocess.Popen(command, cwd=root / "work", env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def verdict(process: subprocess.Popen[bytes], errors: bytes) -> str:
    """Empty when the program ended by itself in one of its own ways."""
    shown = errors.decode(errors="replace")
    if process.returncode in (0, 1, 2, 130) and "trap" not in shown:
        return ""
    return f"exit {process.returncode}: {shown.strip()[-1500:]}"


def tools_run(program: Path, root: Path, r: random.Random, mcp: bool) -> str:
    provider = Asking(r, 25)
    settings: dict = {"subagents": {"enabled": True}, "workflows": {"enabled": True}, "advisorModel": "mock/mock-2", "retry": {"enabled": False}}
    files = {}
    if mcp:
        files = {"work/server.py": MCP_SERVER, "home/.kiss/agent/mcp.json": json.dumps({"mcpServers": {"tiny": {"command": "/usr/bin/python3", "args": ["-B", str(root / "work/server.py")], "env": {"FUZZ": str(HERE), "FUZZ_SEED": str(r.randrange(10**9))}, "requestTimeoutMs": 1000}}})}
    env = make_tree(root, provider, settings, files)
    chosen = ["--tools", "mcp"] if mcp else []
    process = launch(program, root, env, ["--model", "mock/mock-1", "--mode", "json", *chosen, "use a workflow and every tool"])
    try:
        _, errors = process.communicate(b"", LIMIT)
        return verdict(process, errors)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        return f"no end after {LIMIT:.0f} s"
    finally:
        provider.close()


RPC = [
    {"type": "prompt", "message": "hi", "images": [{"type": "image", "data": "aGk=", "mimeType": "image/png"}], "streamingBehavior": "steer"}, {"type": "steer", "message": "x"}, {"type": "follow_up", "message": "x"},
    {"type": "abort"}, {"type": "clear_queue"}, {"type": "new_session"}, {"type": "get_state"}, {"type": "get_messages"}, {"type": "get_entries", "since": "x"}, {"type": "get_tree"}, {"type": "get_last_assistant_text"},
    {"type": "get_session_stats"}, {"type": "set_session_name", "name": "n"}, {"type": "set_model", "provider": "mock", "modelId": "mock-2"}, {"type": "get_available_models", "search": "m"}, {"type": "set_thinking_level", "level": "high"},
    {"type": "get_available_thinking_levels"}, {"type": "set_steering_mode", "mode": "all"}, {"type": "set_follow_up_mode", "mode": "all"}, {"type": "compact", "customInstructions": "x"}, {"type": "set_auto_compaction", "enabled": True},
    {"type": "set_auto_retry", "enabled": False}, {"type": "bash", "command": "echo hi"}, {"type": "abort_bash"}, {"type": "get_tools"}, {"type": "export_html", "outputPath": "out.html"}, {"type": "switch_session", "sessionPath": "x"},
    {"type": "fork", "entryId": "x"}, {"type": "get_fork_messages"}, {"type": "ping"},
]
ACP = [
    ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}), ("session/new", {"cwd": "WORK", "mcpServers": []}), ("session/list", {"cwd": "WORK", "cursor": "5"}), ("session/list", {}), ("session/close", {"sessionId": "SESSION"}),
    ("session/prompt", {"sessionId": "SESSION", "prompt": [{"type": "text", "text": "hi"}, {"type": "image", "data": "aGk=", "mimeType": "image/png"}, {"type": "resource_link", "uri": "file:///x", "name": "x"}, {"type": "resource", "resource": {"uri": "file:///x", "text": "t"}}]}),
    ("session/load", {"sessionId": "SESSION", "cwd": "WORK", "mcpServers": []}), ("session/resume", {"sessionId": "SESSION", "cwd": "WORK"}), ("session/cancel", {"sessionId": "SESSION"}), ("session/delete", {"sessionId": "SESSION"}),
    ("session/set_mode", {"sessionId": "SESSION", "modeId": "high"}), ("session/set_model", {"sessionId": "SESSION", "modelId": "mock/mock-2"}), ("session/set_config_option", {"sessionId": "SESSION", "configId": "model", "value": "x"}), ("authenticate", {"methodId": "x"}),
]


def protocol_run(program: Path, root: Path, r: random.Random, acp: bool) -> str:
    provider = Provider([text("hello")])
    env = make_tree(root, provider, {}, {})
    process = launch(program, root, env, ["--model", "mock/mock-1", *(["acp"] if acp else ["--mode", "rpc"])])
    assert process.stdin and process.stdout and process.stderr
    lines: list[bytes] = []
    session = ["none"]
    ended = threading.Event()

    def read() -> None:
        assert process.stdout
        for line in process.stdout:
            lines.append(line)
            if b'"sessionId"' in line and session[0] == "none":
                try:
                    session[0] = json.loads(line)["result"]["sessionId"]
                except (ValueError, KeyError, TypeError):
                    pass
            if b'"the-end"' in line:
                ended.set()
        ended.set()

    errors = bytearray()
    threading.Thread(target=read, daemon=True).start()
    other = threading.Thread(target=lambda: errors.extend(process.stderr.read() if process.stderr else b""), daemon=True)
    other.start()
    try:
        for i in range(150):
            if acp:
                method, params = ACP[i] if i < 2 else r.choice(ACP)
                message: dict = {"jsonrpc": "2.0", "id": i, "method": method, "params": json.loads(json.dumps(params).replace("SESSION", session[0]).replace("WORK", str(root / "work")))}
                if i < 2:
                    process.stdin.write(json.dumps(message).encode() + b"\n")
                    process.stdin.flush()
                    time.sleep(0.3)
                    continue
            else:
                message = {"id": str(i), **r.choice(RPC)}
            for _ in range(r.choice([0, 1, 1, 2, 3])):
                message = damage(r, message)  # type: ignore[assignment]
            if isinstance(message, dict) and message.get("type") == "bash":
                message["command"] = "echo hi"
            # A line that is not UTF-8 ends RPC mode, in Rust too, so the next lines would get no answer.
            process.stdin.write(broken(r, json.dumps(message)).replace(b"\xff", b"" if not acp else b"\xff"))
            if r.random() < 0.3:
                process.stdin.flush()
        last = {"jsonrpc": "2.0", "id": "the-end", "method": "initialize", "params": {"protocolVersion": 1}} if acp else {"id": "the-end", "type": "ping"}
        process.stdin.write(json.dumps(last).encode() + b"\n")
        process.stdin.flush()
    except OSError:
        pass
    answered = ended.wait(LIMIT)
    try:
        process.stdin.close()
    except OSError:
        pass
    try:
        process.wait(LIMIT)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        errors.extend(b"\nthe program did not end after its input")
    other.join(5)
    provider.close()
    if not answered:
        return f"no answer after {LIMIT:.0f} s: {errors.decode(errors='replace')[-1500:]}"
    if not any(b'"the-end"' in line for line in lines) or b"did not end" in errors:
        return f"exit {process.returncode}: {errors.decode(errors='replace')[-1500:]}"
    return verdict(process, bytes(errors))


SETTINGS = {
    "theme": "dark", "statusLine": {"type": "command", "command": "echo line", "padding": 2, "debounceMs": 300, "timeoutMs": 500}, "compaction": {"enabled": True, "reserveTokens": 100, "keepRecentTokens": 100}, "hideThinkingBlock": False,
    "retry": {"enabled": True, "maxRetries": 1, "baseDelayMs": 10}, "markdown": {"codeBlockIndent": "  ", "mermaid": "streaming"}, "advisorMaxUses": 3, "subagents": {"enabled": True}, "workflows": {"enabled": True, "warnOverAgents": 5}, "autoRecap": False, "enabledModels": ["mock/*"],
}
USAGE = {"prompt_tokens": 10, "prompt_tokens_details": {"cached_tokens": 4, "cache_write_tokens": 2}, "completion_tokens": 5, "completion_tokens_details": {"reasoning_tokens": 1}, "total_tokens": 15, "cost": 0.5}
TYPED = [
    "hello\r", "/", "/settings\r", "/model\r", "/tree\r", "/session\r", "/cache-usage\r", "/resume\r", "/help\r", "/compact\r", "/fork\r", "/name x\r", "/new\r", "/loop 1ms go --iterations 1\r", "/jobs\r", "/btw x\r", "/thinking high\r", "/config\r", "/scoped-models\r", "/usage\r", "/mcp\r", "/clone\r", "/copy\r",
    "@", "@no", "!echo hi\r", "!!exit 5\r", "\x1b", "\x1b\x1b", "\t", "\r", "\x7f", "\x03", "\x12", "\x14", "\x0c", "\x10", "\x1b[A", "\x1b[B", "\x1b[C", "\x1b[D", "\x1b[5~", "\x1b[6~", "\x1b[Z", "\x17", "\x15", "\x0b", "\x19", "\x01", "\x05", "\x1b[13;2u", "\x1b[200~", "\x1b[201~", "\x1b[200~a\nb\x1b[201~",
    "\x1b[99999999999;9u", "\x1b[<0;1;1M", "\x1b]11;x\x07", "界", "👩‍💻", "é", "word word ", "x" * 400,
]


def screen_run(program: Path, root: Path, r: random.Random) -> str:
    settings: object = SETTINGS
    for _ in range(r.randint(0, 5)):
        settings = damage(r, settings)
    markdown = "# T\n\n- a\n\n| a | b |\n|--|--|\n| 1 | 2 |\n\n```rust\nfn x() {}\n```\n\n$$\\frac{a}{b}$$\n"
    replies = []
    for _ in range(6):
        usage = damage(r, damage(r, USAGE))
        replies.append(Reply(driver.text(markdown).body.replace(json.dumps(driver.text("").body and {"prompt_tokens": 10, "prompt_tokens_details": {"cached_tokens": 4}, "completion_tokens": 5, "total_tokens": 15}), json.dumps(usage))))
    model = {"contextWindow": r.choice([128000, *[n for n in NUMBERS if isinstance(n, int) and 0 <= n < 2**64]]), "maxTokens": 4096, "cost": {"input": r.choice([1, 1e300]), "output": 2, "cacheRead": 0, "cacheWrite": 0}}
    provider = Provider(replies)
    case = driver.Case("fuzz", lambda s: None, size=(r.choice([1, 5, 20, 80, 200]), r.choice([1, 3, 10, 40])))
    for folder in ("work", "home/.kiss/agent", "tmp"):
        (root / folder).mkdir(parents=True)
    (root / "work/note.txt").write_text("x")
    (root / "home/.kiss/agent/settings.json").write_text(json.dumps(settings))
    (root / "models.json").write_text(catalog(provider.port, model))
    session = driver.Session(program, case, root, provider)  # type: ignore[arg-type]
    session.paints = False
    # A program that writes a large frame takes no input. Input that does not fit is dropped then.
    os.set_blocking(session.master, False)
    try:
        session.settle(0.5, 4)
        for _ in range(120):
            data = "".join(r.choice(TYPED) for _ in range(r.randint(1, 4))).encode(errors="surrogateescape")
            if r.random() < 0.1:
                at = r.randrange(len(data) + 1)
                data = data[:at] + bytes([r.randrange(256)]) + data[at:]
            session.write(data)
            session.read(r.choice([0, 0, 0.02]))
            if r.random() < 0.05:
                session.resize(r.choice([1, 2, 10, 80, 300]), r.choice([1, 2, 24, 100]))
            if session.status is not None:
                break
        until = time.monotonic() + 1.0
        while time.monotonic() < until and session.status is None:
            session.read(0.05)
        shown = session.raw[-3000:].decode(errors="replace")
        if session.status is None:
            # A program that turns in a circle does not draw again for another window.
            size = len(session.raw)
            session.resize(63, 17)
            until = time.monotonic() + 15
            while len(session.raw) == size and time.monotonic() < until and session.status is None:
                session.read(0.05)
            return "" if len(session.raw) > size or session.status in (0, 256) else f"no frame for another window: {shown[-300:]!r}"
        code = os.waitstatus_to_exitcode(session.status)
        return "" if code in (0, 1) and "trap" not in shown else f"exit {code}: {shown[-1500:]}"
    finally:
        session.close()
        provider.close()


GROUPS = {
    "tools": lambda p, root, r: tools_run(p, root, r, False), "mcp": lambda p, root, r: tools_run(p, root, r, True),
    "rpc": lambda p, root, r: protocol_run(p, root, r, False), "acp": lambda p, root, r: protocol_run(p, root, r, True), "screen": screen_run,
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("program", type=Path)
    parser.add_argument("--groups", default=",".join(GROUPS))
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--runs", type=int, default=20, help="runs of each group; the number of a run is its seed")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    # The machine of a CI job is thrown away after it, like a container.
    if sys.platform != "darwin" and not Path("/.dockerenv").exists() and os.environ.get("CI") != "true":
        parser.error("this system has no sandbox-exec. Run the script in a Docker container")
    wrong = set(args.groups.split(",")) - set(GROUPS)
    if wrong:
        parser.error(f"unknown groups {sorted(wrong)}. Use some of {', '.join(GROUPS)}")
    top = Path(tempfile.mkdtemp(prefix="kfz-", dir="/tmp")).resolve()
    program = args.program.resolve()

    def one(job: tuple[str, int]) -> tuple[str, int, str]:
        group, seed = job
        root = top / f"{group}-{seed}"
        root.mkdir()
        try:
            return group, seed, GROUPS[group](program, root, random.Random(f"{group}-{seed}"))
        finally:
            shutil.rmtree(root, ignore_errors=True)

    faults: dict[str, list[str]] = defaultdict(list)
    done: dict[str, int] = defaultdict(int)
    try:
        with ThreadPoolExecutor(args.jobs) as pool:
            for group, seed, fault in pool.map(one, [(g, args.seed + i) for g in args.groups.split(",") for i in range(args.runs)]):
                done[group] += 1
                if fault:
                    print(f"fault: --groups {group} --seed {seed} --runs 1", flush=True)
                    faults[fault].append(f"{group} --seed {seed} --runs 1")
    finally:
        shutil.rmtree(top, ignore_errors=True)
    for fault, runs in faults.items():
        print(f"\n{len(runs)} x --groups {runs[0]}\n{fault}")
    print(", ".join(f"{g} {n}" for g, n in done.items()) + f": {sum(map(len, faults.values()))} faults")
    return 1 if faults else 0


if __name__ == "__main__":
    sys.exit(main())
