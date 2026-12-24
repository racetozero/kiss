"""Compares `blood/parts` with the real sources of `crates/kiss` on random data and key presses.

Usage: python3 oracle/parts/run.py RUST_ORACLE BLOOD_ORACLE [--seed N] [--count N]

It covers the progress views of workflows and jobs, the session browser with the sessions of KISS,
Pi, Claude Code and Codex in a temporary home, and the notices. Nothing of the user is read, and the
commands of notices are printed, never run.
"""

import argparse
import json
import os
import random
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

WORDS = ["audit", "Fix", "the", "flicker", "日本語", "naïve", "🙂🙂", "a\tb", "https://example.com/very/long/path", "x" * 60, "İstanbul", "**bold**", "line\nbreak", "é", "👩‍👩‍👧", "", " ", "\u001b[31mred"]
NAV = ["up", "down", "enter", "escape", "left", "right"]


def words(r: random.Random, most: int) -> str:
    return " ".join(r.choice(WORDS) for _ in range(r.randrange(most + 1)))


def maybe(r: random.Random, value: object) -> object:
    return value if r.random() < 0.5 else None


def frame(r: random.Random) -> dict:
    return {"width": r.choice([10, 24, 40, 80, 100, 143]), "theme": r.choice(["dark", "light"])}


def elapsed(r: random.Random) -> int:
    return r.choice([0, 999_999_999, r.randrange(10**11), r.randrange(10**14)])


def tokens(r: random.Random) -> int:
    return r.choice([0, 999, 1000, 99_949, 99_950, 999_999, 1_500_001, r.randrange(10**7), r.randrange(10**11)])


def workflow(r: random.Random) -> dict:
    agents = lambda: [{"id": r.randrange(1000), "label": words(r, 3), "status": r.choice(["queued", "running", "completed", "failed", "stopped", "restarting"]), "tokens": tokens(r), "elapsed": elapsed(r), "prompt": words(r, 40), "result": maybe(r, words(r, 60)), "error": maybe(r, words(r, 6))} for _ in range(r.choice([0, 1, 3, 30]))]
    phases = [{"title": words(r, 3), "agents": agents(), "tokens": tokens(r)} for _ in range(r.randrange(6))]
    keys = [r.choice(NAV + ["down", "enter", "j", "k", "f", "p", "x", "r", "s", "z", "tab"]) for _ in range(30)]
    return frame(r) | {"kind": "workflow", "name": words(r, 3), "description": words(r, 9), "status": r.choice(["running", "paused", "completed", "failed", "stopped"]), "elapsed": elapsed(r), "log": [words(r, 9) for _ in range(r.randrange(9))], "phases": phases, "tokens": tokens(r), "error": maybe(r, words(r, 9)), "warn": maybe(r, r.randrange(40)), "keys": keys}


def jobs(r: random.Random) -> dict:
    job = lambda i: {"id": i * 7 + 1, "kind": r.choice(["loop", "autoresearch"]), "goal": words(r, 30), "status": r.choice(["queued", "running", "paused", "completed", "failed", "stopped"]), "iteration": r.randrange(200), "limit": maybe(r, r.randrange(1, 300)), "interval": maybe(r, r.choice([0, 1_500_000_000, 90 * 60 * 10**9, r.randrange(10**15)])), "tokens": tokens(r), "elapsed": elapsed(r), "session": f"{i:08}-id", "result": maybe(r, words(r, 80)), "error": maybe(r, words(r, 9))}
    return frame(r) | {"kind": "jobs", "jobs": [job(i) for i in range(r.choice([0, 1, 3, 12]))], "keys": [r.choice(NAV + ["down", "up", "p", "x", "z"]) for _ in range(30)]}


def write(path: Path, lines: list, age: float) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"".join(line if isinstance(line, bytes) else json.dumps(line, ensure_ascii=False).encode() + b"\n" for line in lines))
    os.utime(path, (path.stat().st_atime, time.time() - age))


def sessions(r: random.Random, home: Path) -> None:
    """Session files of the four programs. The ages are far from the places where their text changes."""
    # A half of the unit is far enough from the next text of the age.
    ages = [minutes * 60 + 30 for minutes in r.sample(range(2, 58), 20)] + [hours * 3600 + 1800 for hours in r.sample(range(1, 23), 12)] + [days * 86400 + 43200 for days in r.sample(range(1, 400), 24)]
    r.shuffle(ages)
    cwd = lambda: r.choice(["/work/kiss", "/work/docs", str(home), f"{home}/code/kiss", "/very/long/" + "path/" * 20])
    for i, age in enumerate(ages):
        name, place = f"{r.randrange(16**8):08x}-{i}", cwd()
        kind = i % 4
        if kind < 2:
            root = home / (".kiss/agent/sessions" if kind == 0 else ".pi/agent/sessions")
            lines: list = [{"type": "session", "version": 3, "id": name, "timestamp": "2026-01-02T03:04:05.000Z", "cwd": place}]
            parent = None
            for j in range(r.randrange(5)):
                entry = {"type": "message", "id": f"{i:04x}{j:04x}", "parentId": parent, "timestamp": "2026-01-02T03:04:05.000Z", "message": {"role": "user", "content": words(r, 9), "timestamp": 1760000000000 + j}}
                if r.random() < 0.2:
                    entry = {"type": "session_info", "id": entry["id"], "parentId": parent, "timestamp": entry["timestamp"], "name": words(r, 4)}
                parent = entry["id"]
                lines.append(entry)
            write(root / ("--" + place.strip("/").replace("/", "-") + "--") / f"{i}.jsonl", lines, age)
            continue
        noise = [b"not json\n", b"\n", b"\xff\xfe\n", {"type": "queue-operation"}, {"type": "user"}, b"[1]\n"]
        lines = [r.choice(noise)] if r.random() < 0.4 else []
        for j in range(r.randrange(6)):
            role = r.choice(["user", "assistant", "system"])
            say = r.choice([words(r, 40), "<environment_context> x", "# AGENTS.md instructions for x", " "])
            if kind == 2:
                content = r.choice([say, [{"type": "text", "text": say}, {"type": "thinking", "thinking": "hm"}, {"type": "tool_use", "name": "x"}], 5])
                lines.append({"type": role, "sessionId": name, "cwd": place, "message": {"role": role, "content": content}})
            else:
                if j == 0:
                    lines.append({"type": "session_meta", "payload": {"id": name, "cwd": place}})
                part = "input_text" if role == "user" else "output_text"
                lines.append({"type": "response_item", "payload": {"type": "message", "role": role, "content": [{"type": part, "text": say}, {"type": "other"}]}})
        folder = home / (f".claude/projects/p{i}" if kind == 2 else f".codex/sessions/2026/0{i % 9}")
        write(folder / f"{i}.jsonl", lines, age)
    write(home / ".codex/sessions/not-a-session.txt", [], 90)


def picker(r: random.Random, home: Path) -> dict:
    typed = [c for c in r.choice(["kiss", "fix", "claude code", "日", "zzz", "codex x", ""]) if c != " "]
    keys = [r.choice(NAV[:2] * 6 + ["pageup", "pagedown", "home", "end", "tab", "ctrl+r", "enter", "backspace", "ctrl+u", "ctrl+w", "a", "escape", "delete", "alt+x", "left", "ctrl+a"]) for _ in range(30)]
    at = r.randrange(len(keys))
    current = r.choice([str(p) for p in sorted((home / ".kiss").rglob("*.jsonl"))])
    return frame(r) | {"kind": "picker", "cwd": r.choice(["/work/kiss", str(home), "/none"]), "kiss_dir": str(home / ".kiss/agent/sessions"), "global": r.random() < 0.7, "current": maybe(r, current), "query": r.choice(["", "", "kiss", "é"]), "keys": keys[:at] + typed + keys[at:]}


def notices(r: random.Random) -> dict:
    flags = ["focus", "finished", "working", "permission", "auth", "delivered"]
    step = lambda: r.choice([["wait", r.choice([10**9, 6 * 10**9])], ["poll"], ["poll"], ["key"], ["release"], ["paste"], ["cancelled"], ["started"], ["finished", True], ["permission", True], [r.choice(flags), r.random() < 0.7]])
    steps = [step() for _ in range(60)]
    # Random steps seldom let a notice come due.
    for kind in ("finished", "permission", "auth") * 3:
        steps += [["working", True], [kind, True], ["poll"], ["wait", 6 * 10**9], ["poll"], ["delivered", r.random() < 0.9], step()]
    return {"kind": "notices", "steps": steps}


def hosts(r: random.Random) -> dict[str, str]:
    env = {"TERM": r.choice(["xterm-256color", "dumb", "xterm-kitty", "rxvt-unicode", "screen"])}
    for name, values in {"TERM_PROGRAM": ["rex", "kitty", "iTerm.app", "WarpTerminal", "ghostty", "WezTerm", "Apple_Terminal"], "KITTY_WINDOW_ID": ["", "1"], "ITERM_SESSION_ID": ["1"], "TMUX": ["1", ""], "STY": ["1"], "SSH_TTY": ["1"], "WT_SESSION": ["1"]}.items():
        if r.random() < 0.3:
            env[name] = r.choice(values)
    if r.random() < 0.15:
        env |= {"CMUX_WORKSPACE_ID": r.choice(["w", ""]), "CMUX_SURFACE_ID": "s"}
    return env


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rust", type=Path)
    parser.add_argument("blood", type=Path)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--count", type=int, default=100, help="requests of each kind")
    parser.add_argument("-v", action="store_true", help="print the first answer of each kind")
    options = parser.parse_args()
    r = random.Random(options.seed)
    total = differences = 0
    with tempfile.TemporaryDirectory(prefix="parts-oracle-") as top:
        home = Path(top).resolve() / "home"
        home.mkdir()
        sessions(r, home)
        batches = [(kind.__name__, {}, [kind(r) for _ in range(options.count)]) for kind in (workflow, jobs)]
        batches.append(("picker", {}, [picker(r, home) for _ in range(options.count)]))
        batches += [("notices", hosts(r), [notices(r)]) for _ in range(options.count)]
        for name, env, requests in batches:
            text = "".join(json.dumps(q, ensure_ascii=False) + "\n" for q in requests).encode()
            answers = []
            for program in (options.rust, options.blood):
                done = subprocess.run([program.resolve()], input=text, env={"HOME": str(home), "PATH": "/nowhere", "TERM": "xterm"} | env, capture_output=True, timeout=120)
                if done.returncode != 0:
                    sys.exit(f"{program} failed on {name}: {done.stderr.decode(errors='replace')[-2000:]}")
                # Imported messages get the time of the import; the times in the files are older.
                answers.append([re.sub(r'"timestamp":1(?:79|[89]\d)\d{10}\b', '"timestamp":0', line) for line in done.stdout.decode().splitlines()])
            if options.v:
                print(f"{name} {env}\n  {answers[0][0]}")
            total += len(requests)
            for request, rust, blood in zip(requests, *answers, strict=True):
                if json.loads(rust) == json.loads(blood):
                    continue
                differences += 1
                if differences <= 5:
                    a, b = json.loads(rust), json.loads(blood)
                    print(f"DIFF {name} {env}: {first_difference(a, b, '')}\n  keys {request.get('keys')}")
    print(f"{total} requests, {differences} differences")
    sys.exit(1 if differences else 0)


def first_difference(a: object, b: object, at: str) -> str:
    if isinstance(a, list) and isinstance(b, list):
        for i, (x, y) in enumerate(zip(a, b)):
            if x != y:
                return first_difference(x, y, f"{at}[{i}]")
        return f"{at}: {len(a)} and {len(b)} members, next {(a + b)[min(len(a), len(b)):][:1]!r}"
    if isinstance(a, dict) and isinstance(b, dict):
        for k in a.keys() | b.keys():
            if a.get(k) != b.get(k):
                return first_difference(a.get(k), b.get(k), f"{at}.{k}")
    return f"{at}\n  rust  {a!r}\n  blood {b!r}"


if __name__ == "__main__":
    main()
