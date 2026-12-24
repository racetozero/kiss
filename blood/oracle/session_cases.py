#!/usr/bin/env python3
"""Whole-session scenarios for the oracle, and the scripted provider that answers them.

    python3 blood/oracle/session_cases.py cases DIR SEED COUNT     write DIR/cases.jsonl
    python3 blood/oracle/session_cases.py bench DIR HISTORY TURNS  write one long session instead
    python3 blood/oracle/session_cases.py trees DIR/cases.jsonl DIR/files
                                                                   make the working directories
    python3 blood/oracle/session_cases.py serve DIR/cases.jsonl LOG PORT_FILE
                                                                   run the provider until it is killed

A case has a model, settings, tools, files, operations for the session, triggers that act when an
event comes for the nth time, and the replies of the provider. The replies stand under the name of
who asks: `root`, the path of a child agent, or `aside` for a request without a system prompt of the
session (summaries and side questions). When a list is empty, the provider answers with a short text.
"""

from __future__ import annotations

import json
import random
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

Json = dict[str, Any]

WORDS = "alpha beta gamma delta parser token cache lock file graph node edge ünïcode 漢字 🚀 path".split()


def words(r: random.Random, low: int, high: int) -> str:
    return " ".join(r.choice(WORDS) for _ in range(r.randint(low, high)))


def call(r: random.Random, name: str, args: Json) -> Json:
    return {"id": f"call_{r.randrange(16**8):08x}", "name": name, "args": args}


def tool_call(r: random.Random) -> Json:
    path = r.choice(["a.txt", "b.txt", "src/main.rs", "missing.txt", "new/deep.txt"])
    kind = r.randrange(11)
    if kind < 4:
        return call(r, "read", {"path": path, **({"limit": r.randint(1, 5)} if r.random() < 0.3 else {})})
    if kind < 6:
        return call(r, "write", {"path": path, "content": words(r, 1, 40) + "\n"})
    if kind == 6:
        return call(r, "edit", {"path": "a.txt", "edits": [{"oldText": "line 1", "newText": words(r, 1, 4)}]})
    if kind == 7:
        return call(r, "ls", {})
    if kind == 8:
        return call(r, "grep", {"pattern": r.choice(["line", "fn ", "zzz"])})
    if kind == 9:
        return call(r, r.choice(["teleport", "read"]), {"wrong": True})
    return call(r, "bash", {"command": r.choice(["echo hello", "exit 3", "cat a.txt", "printf 'x\\ny'"])})


def batch(r: random.Random) -> list[Json]:
    """The calls of one message. `bash` makes them run one after the other. Without it they run at
    the same time, so none may see what another one does."""
    calls = [tool_call(r) for _ in range(r.choice([1, 1, 1, 2, 3]))]
    names = {c["name"] for c in calls}
    if len(calls) == 1 or "bash" in names or not names & {"write", "edit"}:
        return calls
    return [call(r, "write", {"path": f"w{i}.txt", "content": words(r, 1, 9)}) for i in range(len(calls))]


def usage(r: random.Random, window: int) -> Json:
    prompt = r.randint(1, max(2, int(window * r.choice([0.01, 0.1, 0.5, 0.95]))))
    return {"prompt": prompt, "cached": r.randrange(prompt) if r.random() < 0.5 else 0, "completion": r.randint(1, 200)}


OVERFLOWS = [
    '{"error":{"message":"prompt is too long: 213462 tokens > 200000 maximum"}}',
    '{"error":{"message":"Your input exceeds the context window of this model."}}',
]
FAULTS = [
    {"status": 503, "body": '{"error":{"message":"overloaded"}}'},
    {"status": 500, "body": "server error"},
    {"status": 429, "body": '{"error":{"message":"rate limit"}}'},
    {"status": 400, "body": '{"error":{"message":"invalid tool schema"}}'},
]


def reply(r: random.Random, window: int) -> Json:
    roll = r.random()
    if roll < 0.10:
        return dict(r.choice(FAULTS))
    if roll < 0.14:
        return {"status": 400, "body": r.choice(OVERFLOWS)}
    if roll < 0.18:
        return {"text": words(r, 1, 20), "cut": True}
    out: Json = {"text": words(r, 0, 30), "usage": usage(r, window)}
    if roll < 0.23:
        return {**out, "stop": "length"}
    if roll < 0.70:
        out["calls"] = batch(r)
    return out


def model(name: str, window: int) -> Json:
    return {
        "id": name, "name": name.title(), "api": "openai-completions", "provider": "scripted", "baseUrl": "",
        "reasoning": False, "input": ["text"], "cost": {"input": 1.0, "output": 2.0, "cacheRead": 0.1, "cacheWrite": 0.0},
        "contextWindow": window, "maxTokens": 1000,
    }


def user(text: str) -> Json:
    return {"role": "user", "content": text, "timestamp": 1}


def answer(text: str) -> Json:
    return {
        "role": "assistant", "content": [{"type": "text", "text": text}], "api": "openai-completions", "provider": "scripted",
        "model": "old", "usage": {"input": 5, "output": 5, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 10,
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}, "stopReason": "stop", "timestamp": 1,
    }


def base(name: str, window: int = 100_000) -> Json:
    return {
        "name": name, "model": model("small", window), "other": model("large", window * 2),
        "settings": {"retry": {"baseDelayMs": 1, "maxRetries": 2}}, "tools": ["read", "write", "edit", "bash", "ls", "grep"],
        "files": {"a.txt": "".join(f"line {i}\n" for i in range(12)), "src/main.rs": "fn main() {}\n"},
        "history": [], "ops": [], "triggers": [], "replies": {},
    }


def random_case(r: random.Random, index: int) -> Json:
    window = r.choice([2_000, 6_000, 100_000])
    c = base(f"random {index}", window)
    c["settings"]["compaction"] = {"keepRecentTokens": r.choice([10, 200, 1000]), "reserveTokens": r.choice([100, 500])}
    if r.random() < 0.2:
        c["settings"]["compaction"]["enabled"] = False
    if r.random() < 0.5:
        c["settings"]["steeringMode"] = r.choice(["all", "one-at-a-time"])
        c["settings"]["followUpMode"] = r.choice(["all", "one-at-a-time"])
    if r.random() < 0.2:
        c["settings"]["experimentalContextFile"] = False
    for _ in range(r.choice([0, 0, 2, 6])):
        c["history"] += [user(words(r, 1, 120)), answer(words(r, 1, 120))]
    for _ in range(r.randint(1, 5)):
        roll = r.random()
        if roll < 0.6:
            c["ops"].append({"op": "prompt", "text": words(r, 1, 30)})
        elif roll < 0.7:
            c["ops"].append({"op": "compact", **({"instructions": words(r, 1, 4)} if r.random() < 0.5 else {})})
        elif roll < 0.75:
            c["ops"].append({"op": "model", "which": r.choice(["model", "other"])})
        elif roll < 0.78:
            c["ops"].append({"op": "level", "level": r.choice(["off", "low", "high"])})
        elif roll < 0.84:
            c["ops"].append({"op": "navigate", "pick": r.randrange(50), "summarize": r.random() < 0.5})
        elif roll < 0.88:
            c["ops"].append({"op": "shell", "command": "ls", "output": words(r, 1, 9)})
        elif roll < 0.92:
            c["ops"].append({"op": "next_turn", "text": words(r, 1, 9)})
        elif roll < 0.96:
            c["ops"].append({"op": r.choice(["btw", "title", "recap"]), "text": words(r, 1, 9)})
        else:
            c["ops"].append({"op": r.choice(["new", "fork"])})
    for _ in range(r.choice([0, 1, 1, 2, 3])):
        c["triggers"].append({
            "event": r.choice(["message_end", "tool_execution_start", "tool_execution_end", "turn_end", "message_update", "compaction_start", "retry"]),
            "nth": r.randint(1, 8), "do": r.choice(["steer", "follow_up", "steer", "abort", "shell", "next_turn"]), "text": words(r, 1, 6),
        })
        # The other calls of the batch may or may not have ended by then.
        if c["triggers"][-1]["event"] == "tool_execution_end" and c["triggers"][-1]["do"] == "abort":
            c["triggers"][-1]["event"] = "turn_end"
    c["replies"] = {
        "root": [reply(r, window) for _ in range(r.randint(3, 14))],
        "aside": [r.choice([{"text": "## Goal\n" + words(r, 3, 30), "usage": usage(r, window)}] * 5 + [dict(r.choice(FAULTS))]) for _ in range(6)],
    }
    return c


def fixed_cases() -> list[Json]:
    r = random.Random(7)
    out: list[Json] = []

    c = base("tools, a retry and queued messages")
    c["ops"] = [{"op": "prompt", "text": "look"}, {"op": "prompt", "text": "again"}]
    c["triggers"] = [{"event": "tool_execution_start", "nth": 1, "do": "steer", "text": "steered"}, {"event": "tool_execution_start", "nth": 1, "do": "follow_up", "text": "followed"}]
    c["replies"]["root"] = [
        {"text": "reading", "calls": [call(r, "read", {"path": "a.txt"}), call(r, "ls", {})], "usage": {"prompt": 100, "cached": 20, "completion": 10}},
        dict(FAULTS[0]), {"text": "after the retry"}, {"text": "after the follow-up"},
    ]
    out.append(c)

    c = base("an abort keeps the partial message")
    c["ops"] = [{"op": "prompt", "text": "go"}, {"op": "prompt", "text": "next"}]
    c["triggers"] = [{"event": "message_update", "nth": 2, "do": "abort", "text": ""}]
    c["replies"]["root"] = [{"text": "partial answer", "hold": True}, {"text": "second"}]
    out.append(c)

    c = base("an abort in a tool batch", 100_000)
    c["ops"] = [{"op": "prompt", "text": "go"}, {"op": "prompt", "text": "next"}]
    c["triggers"] = [{"event": "tool_execution_start", "nth": 1, "do": "abort", "text": ""}]
    c["replies"]["root"] = [{"text": "", "calls": [call(r, "read", {"path": "a.txt"}), call(r, "write", {"path": "x", "content": "x"})]}, {"text": "second"}]
    out.append(c)

    c = base("an abort in the wait for a retry")
    c["settings"]["retry"]["baseDelayMs"] = 60_000
    c["ops"] = [{"op": "prompt", "text": "go"}]
    c["triggers"] = [{"event": "retry", "nth": 1, "do": "abort", "text": ""}]
    c["replies"]["root"] = [dict(FAULTS[0])]
    out.append(c)

    c = base("compaction by threshold and by overflow", 2_000)
    c["settings"]["compaction"] = {"keepRecentTokens": 50, "reserveTokens": 200}
    c["history"] = [user("x " * 900), answer("y " * 900)]
    c["ops"] = [{"op": "prompt", "text": "one"}, {"op": "prompt", "text": "two"}, {"op": "compact"}]
    c["replies"]["root"] = [{"text": "short", "usage": {"prompt": 1900, "cached": 0, "completion": 5}}, {"status": 400, "body": OVERFLOWS[0]}, {"text": "fits"}]
    c["replies"]["aside"] = [{"text": f"## Goal\nsummary {i}", "usage": {"prompt": 10, "cached": 0, "completion": 3}} for i in range(5)]
    out.append(c)

    c = base("a subagent")
    c["settings"]["subagents"] = {"enabled": True}
    c["ops"] = [{"op": "prompt", "text": "delegate"}]
    c["replies"] = {
        "root": [
            {"calls": [call(r, "spawn_agent", {"task_name": "look", "prompt": "look around", "fork_turns": "all"})]},
            {"calls": [call(r, "wait_agent", {"targets": ["look"]})]},
            {"calls": [call(r, "followup_task", {"target": "look", "prompt": "more"})]},
            {"calls": [call(r, "wait_agent", {"targets": ["/root/look"], "timeout_ms": 20000})]},
            {"calls": [call(r, "list_agents", {}), call(r, "interrupt_agent", {"target": "look"}), call(r, "spawn_agent", {"task_name": "look", "prompt": "x"})]},
            {"text": "done"},
        ],
        "/root/look": [{"calls": [call(r, "read", {"path": "a.txt", "limit": 2})]}, {"text": "it has lines"}, {"text": "more lines"}],
    }
    out.append(c)

    script = """export const meta = { name: 'pair', description: 'Two agents', phases: [{ title: 'Ask' }] }
phase('Ask')
const first = await agent('one')
log('first is ' + first)
const second = await agent(`two after ${first}`, { schema: { type: 'object', required: ['ok'] }, retries: 1 })
return { first, ok: second.ok }
"""
    c = base("a workflow")
    c["settings"]["subagents"] = {"enabled": True}
    c["ops"] = [{"op": "prompt", "text": "run a workflow", "mode": "workflow"}, {"op": "prompt", "text": "thanks"}]
    c["replies"] = {
        "root": [{"calls": [call(r, "run_workflow", {"script": script})]}, {"text": "reported"}, {"text": "welcome"}],
        "/root/wf_ask_0": [{"text": "1", "usage": {"prompt": 10, "cached": 0, "completion": 2}}],
        "/root/wf_ask_1": [{"text": "no json"}, {"text": '{"ok": "yes"}', "usage": {"prompt": 11, "cached": 1, "completion": 2}}],
    }
    out.append(c)

    c = base("workflows that fail")
    c["settings"]["subagents"] = {"enabled": True}
    c["ops"] = [{"op": "prompt", "text": "use a workflow", "mode": "workflow"}]
    c["replies"]["root"] = [
        {"calls": [call(r, "run_workflow", {"script": "return 1"})]},
        {"calls": [call(r, "run_workflow", {"script": "export const meta = { name: 'bad', description: 'x' }\nreturn missing.field\n", "name": "renamed"})]},
        {"text": "no luck"},
    ]
    out.append(c)

    c = base("the advisor")
    c["settings"]["advisorMaxUses"] = 1
    c["ops"] = [{"op": "advisor"}, {"op": "prompt", "text": "hard"}]
    c["replies"] = {
        "root": [{"calls": [call(r, "advisor", {})]}, {"calls": [call(r, "advisor", {})]}, {"text": "done"}],
        "aside": [{"text": "PLAN\ngo on", "usage": {"prompt": 40, "cached": 0, "completion": 9}}],
    }
    out.append(c)

    c = base("a loop job")
    c["ops"] = [{"op": "prompt", "text": "context"}, {"op": "job", "kind": "loop", "arguments": "tidy up --iterations 3"}]
    c["replies"] = {
        "root": [{"text": "noted"}],
        "/root/loop_1": [{"text": "first [continue]", "usage": {"prompt": 10, "cached": 0, "completion": 2}}, {"text": "second [goal-complete]"}],
    }
    out.append(c)

    c = base("an autoresearch job")
    c["repository"] = True
    c["files"] = {"value.txt": "10\n", ".auto/measure.sh": '#!/bin/sh\nset -eu\necho "METRIC t=$(cat value.txt)"\necho "METRIC extra=1.5"\n'}
    c["ops"] = [{"op": "job", "kind": "autoresearch", "arguments": "make t smaller"}, {"op": "show", "path": ".auto/log.jsonl"}]
    c["replies"]["/root/autoresearch_1"] = [
        {"calls": [call(r, "init_experiment", {"name": "speed", "metric_name": "t", "metric_unit": "ms"})]},
        {"calls": [call(r, "run_experiment", {"description": "baseline"})]},
        {"calls": [call(r, "write", {"path": "value.txt", "content": "8\n"})]},
        {"calls": [call(r, "run_experiment", {"description": "faster", "hypothesis": "less", "asi": {"finding": "small"}})]},
        {"calls": [call(r, "write", {"path": "value.txt", "content": "9.5\n"})]},
        {"calls": [call(r, "run_experiment", {"description": "slower", "prev_learning": "fewer is faster"})]},
        {"calls": [call(r, "run_experiment", {"description": "own command", "command": "echo x"})]},
        {"text": "report [goal-complete]"},
    ]
    out.append(c)

    c = base("the context file")
    c["settings"]["experimentalContextFile"] = True
    c["ops"] = [{"op": "prompt", "text": "remember"}, {"op": "prompt", "text": "again"}]
    c["replies"]["root"] = [{"text": "one"}, {"text": "two"}]
    out.append(c)

    c = base("side requests and the tree")
    c["ops"] = [
        {"op": "prompt", "text": "one"}, {"op": "btw", "text": "what?"}, {"op": "title", "text": "Fix the parser"}, {"op": "recap", "text": ""},
        {"op": "prompt", "text": "two"}, {"op": "navigate", "pick": 0, "summarize": True}, {"op": "prompt", "text": "three"},
        {"op": "navigate", "pick": 1, "summarize": False}, {"op": "shell", "command": "ls", "output": "a"}, {"op": "fork"}, {"op": "prompt", "text": "four"}, {"op": "new"},
        {"op": "prompt", "text": "five"},
    ]
    c["replies"]["aside"] = [{"text": "`Because.`"}, {"text": "\"Fix the parser.\""}, {"text": "Parser fixed; next: tests"}, {"text": "## Goal\nleft"}]
    out.append(c)
    return out


def bench_case(history: int, turns: int) -> Json:
    """One long conversation of 2 KiB messages, and one prompt that calls a tool in every turn."""
    r = random.Random(1)
    c = base("a long session", 100_000_000)
    for _ in range(history // 2):
        c["history"] += [user("u" * 2048), answer("a" * 2048)]
    c["ops"] = [{"op": "prompt", "text": "go"}]
    c["replies"]["root"] = [{"text": "t" * 200, "calls": [call(r, "read", {"path": "a.txt"})]} for _ in range(turns)]
    return c


# ----- the provider -----------------------------------------------------------


def chunk(delta: Json, finish: str | None = None, extra: Json | None = None) -> str:
    body: Json = {"id": "r", "object": "chat.completion.chunk", "created": 1, "model": "scripted", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
    return "data: " + json.dumps({**body, **(extra or {})}, ensure_ascii=False) + "\n\n"


def pieces(step: Json) -> list[str]:
    out = [chunk({"role": "assistant", "content": ""})]
    text: str = step.get("text", "")
    third = max(1, len(text) // 3)
    out += [chunk({"content": text[i : i + third]}) for i in range(0, len(text), third)]
    if step.get("hold") or step.get("cut"):
        return out
    for index, c in enumerate(step.get("calls", [])):
        args = json.dumps(c["args"], ensure_ascii=False)
        out.append(chunk({"tool_calls": [{"index": index, "id": c["id"], "type": "function", "function": {"name": c["name"], "arguments": args[:5]}}]}))
        out.append(chunk({"tool_calls": [{"index": index, "function": {"arguments": args[5:]}}]}))
    out.append(chunk({}, step.get("stop") or ("tool_calls" if step.get("calls") else "stop")))
    if u := step.get("usage"):
        tokens = {"prompt_tokens": u["prompt"], "completion_tokens": u["completion"], "total_tokens": u["prompt"] + u["completion"], "prompt_tokens_details": {"cached_tokens": u["cached"]}}
        out.append("data: " + json.dumps({"id": "r", "model": "scripted", "choices": [], "usage": tokens}) + "\n\n")
    return out + ["data: [DONE]\n\n"]


def asker(body: Json) -> str:
    """Who sends the request: the path of a child, the session itself, or something beside it."""
    first = body["messages"][0]
    text = first["content"] if isinstance(first["content"], str) else json.dumps(first["content"])
    if "You are child agent " in text:
        return text.split("You are child agent ", 1)[1].split(". Complete only", 1)[0]
    return "root" if text.startswith("SESSION PROMPT") else "aside"


class Provider(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    cases: list[Json] = []
    used: dict[tuple[int, str], int] = {}
    lock = threading.Lock()
    log: Any = None

    def log_message(self, format: str, *args: object) -> None:
        pass

    def do_POST(self) -> None:
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        index = int(self.path.split("/")[2])
        body: Json = json.loads(raw)
        who = asker(body)
        with self.lock:
            nth = self.used.get((index, who), 0)
            self.used[(index, who)] = nth + 1
            self.log.write(json.dumps({"case": index, "who": who, "nth": nth, "path": self.path, "key": self.headers.get("Authorization"), "body": raw.decode()}, ensure_ascii=False) + "\n")
            self.log.flush()
        steps = self.cases[index]["replies"].get(who, [])
        step = steps[nth] if nth < len(steps) else {"text": "ok"}
        if "status" in step:
            self.send(step["status"], "application/json", step["body"])
            return
        slow = any(t["event"] == "message_update" and t["do"] == "abort" for t in self.cases[index]["triggers"])
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        try:
            for piece in pieces(step):
                data = piece.encode()
                self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
                self.wfile.flush()
                # After an abort the Rust build may still take an event that is there already, at
                # random. So a reply that may be aborted comes slowly.
                if slow:
                    time.sleep(0.02)
            if step.get("hold"):
                time.sleep(8)
            self.wfile.write(b"0\r\n\r\n")
        except OSError:
            self.close_connection = True

    def send(self, status: int, kind: str, text: str) -> None:
        data = text.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, request: Any, client_address: Any) -> None:
        # A client that aborts closes its connection.
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)


def serve(cases: Path, log: Path, port_file: Path) -> None:
    Provider.cases = [json.loads(line) for line in cases.read_text().splitlines()]
    Provider.log = log.open("w")
    server = Server(("127.0.0.1", 0), Provider)
    port_file.write_text(str(server.server_address[1]))
    server.serve_forever()


# ----- the working directories ------------------------------------------------


def trees(cases: Path, target: Path) -> None:
    for index, line in enumerate(cases.read_text().splitlines()):
        case: Json = json.loads(line)
        work = target / str(index) / "work"
        work.mkdir(parents=True)
        for name, content in case["files"].items():
            path = work / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
            if name.endswith(".sh"):
                path.chmod(0o755)
        if case.get("repository"):
            for args in (["init", "-q"], ["config", "user.email", "test@example.com"], ["config", "user.name", "test"], ["config", "commit.gpgsign", "false"], ["config", "core.hooksPath", "/dev/null"], ["add", "-A"], ["commit", "-q", "-m", "start"]):
                subprocess.run(["git", *args], cwd=work, check=True)


def main() -> None:
    match sys.argv[1:]:
        case ["cases", directory, seed, count]:
            r = random.Random(int(seed))
            made = fixed_cases() + [random_case(r, i) for i in range(int(count))]
            path = Path(directory) / "cases.jsonl"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("".join(json.dumps(c, ensure_ascii=False) + "\n" for c in made))
        case ["bench", directory, history, turns]:
            Path(directory).mkdir(parents=True, exist_ok=True)
            (Path(directory) / "cases.jsonl").write_text(json.dumps(bench_case(int(history), int(turns))) + "\n")
        case ["trees", cases, target]:
            trees(Path(cases), Path(target))
        case ["serve", cases, log, port_file]:
            serve(Path(cases), Path(log), Path(port_file))
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main()
