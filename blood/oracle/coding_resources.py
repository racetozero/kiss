"""The cases of `coding_cases.py` that are not session files: trees of settings, skills, prompts and
project files, conversations, edits of the context file, and what a user types."""

from __future__ import annotations

import json
import random
from collections.abc import Callable
from pathlib import Path

Text = Callable[..., str]

SETTING_VALUES: dict[str, list] = {
    "defaultProvider": ["openai", "anthropic", None, 5],
    "defaultModel": ["gpt-5.4", "claude-opus-4-5", None],
    "defaultThinkingLevel": ["high", "bad", None],
    "transport": ["auto", "sse", "web-socket", "web-socket-cached", "websocket", 1],
    "hideThinkingBlock": [True, False, None, "yes"],
    "theme": ["dark", "é\n", None, []],
    "quietStartup": [True, False],
    "desktopNotifications": [True, False, "x"],
    "selfUpdateCommand": [["brew", "upgrade"], [], ["a", 1], None, "x"],
    "defaultProjectTrust": ["ask", "always", "never", "maybe"],
    "compaction": [
        {"enabled": False}, {"mode": "d1", "reserveTokens": 5}, {"mode": "clef-flash", "x": 1}, {"reserveTokens": -1}, {"keepRecentTokens": 1.5},
        [], [True, "jev"], [True, "jev", 1, 2, {}, 6], None, {"modelOverrides": {"b/c": {"reserveTokens": 1}, "a/b": {"keepRecentTokens": None}, "z": []}}, {"modelOverrides": {"a": 5}},
    ],
    "experimentalContextFile": [True, False, 1],
    "reasoningEffort": [{"mode": "fixed"}, {"mode": "jev"}, {"mode": "summary"}, {}, [], ["clef"], 5],
    "retry": [{"enabled": False, "maxRetries": 9}, {"maxRetries": 4294967296}, {"baseDelayMs": 18446744073709551615}, {"baseDelayMs": 1.0}, {}],
    "cacheWarming": ["off", "streaming", "idle", "on"],
    "subagents": [{"enabled": True}, {"enabled": False}, {"enabled": 1}, {}, True],
    "advisorModel": ["openai/x", None, 1],
    "advisorMaxUses": [5, 0, 4294967296, -1, "3"],
    "workflows": [{"enabled": False}, {"size": "large", "confirm": False}, {"size": "huge"}, {"keywordTrigger": None}, 1],
    "steeringMode": ["all", "one-at-a-time", "none"],
    "followUpMode": ["all", 5],
    "shellPath": ["/bin/zsh", None],
    "shellCommandPrefix": ["source x", 1],
    "sessionDir": ["~/s", None],
    "sessionShareDestination": ["auto", "gist", "radius", "Gist"],
    "enabledModels": [["a", "b*"], [], None, "a"],
    "defaultTools": [["read", "+grep"], ["+ls", "-read"], ["bash"], [], None, ["+a", 5]],
    "externalEditor": ["vim", None],
    "skills": [["a"], [], None],
    "prompts": [["p", "q"], "p"],
    "themes": [[], [1]],
    "enableSkillCommands": [True, False, None, 0],
    "autoRecap": [False, None, "no"],
    "voiceLanguage": ["en", None],
    "voiceBackend": ["deepgram", None, 5],
    "markdown": [{"mermaid": "off"}, {"codeBlockIndent": ""}, {"mermaid": "x"}, [None, "final"], {}],
    "webmcp": [{"allowedOrigins": ["a"], "cdp": 9222}, {"disallowedOrigins": None}, {"cdp": {"b": 1, "a": None}}, {}],
    "statusLine": [{"type": "command", "command": "x", "padding": 1}, {"padding": -1}, None, {}, "x"],
    "deviceId": ["3f2504e0-4f89-41d3-9a0c-0305e82c3301", "x"],
    "custom": [{"b": [1, {"z": 0.1}], "a": None}],
    "future": [1, "x", [], {}],
}


def settings_file(r: random.Random) -> str:
    if r.random() < 0.06:
        return r.choice(["{ not json", "", "[]", "null", "5", '{"theme":"a",}', '{"theme":"dark"}\n\n x'])
    keys = r.sample(list(SETTING_VALUES), r.randint(0, 14))
    return json.dumps({k: r.choice(SETTING_VALUES[k]) for k in keys}, indent=r.choice([None, 2]), ensure_ascii=r.random() < 0.5)


# What people write behind a key. The first ones are the most common.
SCALARS = [
    "Review code", "it's fine", '"quoted: text"', "'single ''quoted'' text'", r'"tab\there é \x41"', "5", "5.5", "1e3", "0x1F", "0o17", "0b11", "007", "1_000", "+5", "-3", ".5", "1.", "-.inf", ".nan", "1e999",
    "true", "True", "yes", "no", "on", "~", "null", "Null", "", "2024-01-01", "12:30", "a # comment", "a#b", "text with: colon", "http://x.example/a?b=c", "[a, b]", "[a, b", "{a: 1}", "{{ARGS}}", "{a: 1", '"open', "'open", r'"bad \q escape"',
    "- dash", "-dash", "? what", "?what", ": colon", ":colon", "@mention", "`code`", "%percent", "&anchor text", "*alias", "!tag text", "!!str 5", "!!int 5", "!!int x", "!!bool true", "| x", "> x", "a, b, c", "<b>", "x | y", "$1 and $2", r"\d+",
    "\ttab", "trailing   ", "é中", "ends with:", "[file] [mode]", "<file> [mode]", '"a" b', "'a' b", "a\tb", "=", "<<",
]
BLOCKS = [
    "|\n  line one\n  line two", ">\n  folded\n  text\n\n  para", "|-\n  kept\n", ">+\n  a\n\n", "|2\n    deep\n   less", ">-\n    a\n  b", "|\n line\n   more\n", ">\n", "|\nno indent", "\n  next line\n  and more", "first\n  second", "first\nsecond",
    "\n  - a\n  - b", "\n- a\n- b", "\n  k: v\n  l: [1, 2]", '"two\n  lines"', "'x\n\n  y'", "|\n\ttab",
]
ODD_KEYS = ["~", "null", '"null"', "", "5", "0x5", "05", ".inf", ".nan", "true", "[a, b]", "{a: 1}", "[]", "{}", "!!int 5", "!!int x", "!!str 5", "!!str ~", "!!null x", "!!bool true", "!!float 1.5", "!own key", "! ~", "&k name2", "!<tag:yaml.org,2002:int> 7", "? - a\n  - b\n", "<<", "a b", "'name'", "=", '"<<"', "{a: 1, a: 2}"]
VALUES = ["x", "5", "", "{<<: x}", "{a: 1, a: 2}", "{a: 1, \"a\": 2}", "[{name: a}, {name: b}]", "[x]", "{name: merged, name2: 5}", "{~: 1, \"~\": 2}"]
KEYS = ["name", "description", "argument-hint", "disable-model-invocation", "allowed-tools", "model", "metadata", "license", "version"]


def front_matter(r: random.Random) -> str:
    lines = []
    for key in r.sample(KEYS, r.randint(0, 5)):
        value = r.choice(SCALARS if r.random() < 0.8 else BLOCKS)
        if key == "disable-model-invocation" and r.random() < 0.6:
            value = "true"
        elif r.random() < 0.4:
            value = r.choice(SCALARS[:3])
        lines.append(f"{key}:{r.choice([' '] * 9 + ['', '  ', chr(9)])}{value}")
    match r.randint(0, 40):
        case 0:
            lines.append(r.choice(lines or ["name: x"]))
        case 1:
            lines.insert(0, "  indented: x")
        case 2:
            lines.append("no colon here")
        case 3:
            lines.append("# comment")
        case 4:
            lines.append('"quoted key": x')
        case 5:
            lines.append("- item")
        case 6:
            lines.append("base: &b {x: 1}\ncopy: *b")
        case 7:
            lines.append("base: &b text\nname2: *b\n<<: {license: x}")
        case 8:
            lines.insert(0, r.choice(["%YAML 1.2", "...", "---", "--- x"]))
        case 9:
            lines.append("\tkey: x")
        case 10:
            lines.append("? complex\n: value")
        case 11:
            lines.append("1: one\ntrue: two\n~: three")
        case 12:
            lines.append("anchor: *missing")
    if r.random() < 0.08:
        lines.insert(r.randint(0, len(lines)), f"{r.choice(ODD_KEYS)}: {r.choice(VALUES)}")
    if r.random() < 0.04:
        lines.append(r.choice(["no colon here", "*missing", "a: b: c", "x: [a", "\"open"]))
    return "\n".join(lines)


def document(r: random.Random) -> str:
    body = r.choice(["Body $1", "\n\n  First line \nmore", "", "# Title\n\ntext", "a\n---\nb"])
    header = front_matter(r)
    match r.randint(0, 20):
        case 0:
            return body
        case 1:
            return f"---\n{header}\n{body}"
        case 2:
            return f"---\n{header}\n---"
        case 3:
            return f"---\n{header}\n---\n{body}".replace("\n", "\r\n")
        case 4:
            return f"---{header}\n--- \n{body}"
    return f"---\n{header}\n---\n{body}"


def resource_tree(r: random.Random, case: Path, text: Text) -> None:
    def put(path: str, content: str) -> None:
        target = case / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content.encode())

    agent = "home/.kiss/agent"
    put(f"{agent}/keep", "")
    put("project/sub/keep", "")
    put("extra/one.md", document(r))
    if r.random() < 0.9:
        put(f"{agent}/settings.json", settings_file(r))
    if r.random() < 0.6:
        put("project/sub/.kiss/settings.json", settings_file(r))
    for folder in [f"{agent}/skills", "home/.agents/skills", "project/sub/.kiss/skills", "project/.agents/skills", "extra"]:
        for n in range(r.randint(0, 2)):
            put(f"{folder}/{r.choice(['tool', 'x.y', 'deep/er'])}{n}/SKILL.md", document(r))
        if r.random() < 0.3:
            put(f"{folder}/{r.choice(['root', 'SKILL', 'two.part'])}.md", document(r))
    for folder in [f"{agent}/prompts", "project/sub/.kiss/prompts"]:
        for n in range(r.randint(0, 5)):
            put(f"{folder}/{r.choice(['cmd', 'fix', 'a b'])}{n}.{r.choice(['md', 'md', 'md', 'txt'])}", document(r))
    for path in [f"{agent}/AGENTS.md", "project/AGENTS.md", "project/CLAUDE.md", "project/sub/AGENTS.override.md", "project/sub/CLAUDE.md"]:
        if r.random() < 0.4:
            put(path, text(r, 9))
    for path in [f"{agent}/SYSTEM.md", f"{agent}/APPEND_SYSTEM.md", "project/sub/.kiss/SYSTEM.md", "project/sub/.kiss/APPEND_SYSTEM.md"]:
        if r.random() < 0.2:
            put(path, text(r, 9))
    if r.random() < 0.3:
        put("project/" + ".g" + "it/HEAD", "")
    if r.random() < 0.3:
        put("project/sub/.mcp.json", "{}")
    if r.random() < 0.2:
        put(f"{agent}/trust.json", r.choice(["{}", '{"/x": 5}', "[]", "{", '{"/": true}', '{"/zz": false, "/aa": true}']))
    changes = {
        "quiet": r.random() < 0.5,
        "theme": r.choice(["light", None]),
        "reserve": r.choice([16384, 9]),
        "mode": r.choice(["summary", "jev", "d1.1"]),
        "enabledModels": r.choice([None, ["a"]]),
        "statusLine": r.choice([None, {"type": "command", "command": "c"}]),
    }
    put("changes.json", json.dumps(changes))


def talk(r: random.Random, text: Text, message: Callable, usage: Callable) -> dict:
    messages = [message(r) for _ in range(r.randint(0, 14))]
    if r.random() < 0.4:
        for n in range(r.randint(1, 40)):
            call = {"type": "toolCall", "id": f"long_{n}", "name": "read", "arguments": {"path": f"{n}"}}
            messages.append({"role": "assistant", "content": [call], "api": "a", "provider": "p", "model": "m", "usage": usage(r), "stopReason": "toolUse", "timestamp": n})
            output = {"type": "text", "text": text(r) * r.choice([1, 90, 900])}
            messages.append({"role": "toolResult", "toolCallId": f"long_{n}", "toolName": "read", "content": [output], "isError": False, "timestamp": n})
    answers = {}
    for n in range(60):
        for kind in ["call", "result"]:
            if r.random() < 0.999:
                answers[f"{kind}_{n}"] = {"type": "noul", "noul": r.choice([0, 0.2, 0.5, 0.9, 1])}
    if r.random() < 0.2:
        answers[f"call_{r.randint(0, 3)}"] = r.choice([{"type": "noul", "noul": 2}, {"type": "choice", "choice": "a", "probabilities": {}, "confidence": 1}])
    efforts = {"off": 0.25, "low": 0.25, "high": 0.5}
    if r.random() < 0.2:
        efforts = r.choice([{"off": 1}, {"off": 0.5, "low": 0.5, "high": 0.5}, {"off": -1, "low": 1, "high": 1}])
    reasoning = {
        "effort": {"type": "choice", "choice": r.choice(["off", "low", "high", "max"]), "probabilities": efforts, "confidence": r.choice([0.5, 1, 1.5])},
        "generations": {"type": "choice", "choice": r.choice(["1", "2", "5", "10", "3"]), "probabilities": {"1": 0.25, "2": 0.25, "5": 0.25, "10": 0.25}, "confidence": 0.5},
    }
    if r.random() < 0.1:
        reasoning.pop(r.choice(list(reasoning)))
    spent = {"input_tokens": r.randint(0, 99), "output_tokens": 1}
    return {
        "messages": messages,
        "since": r.randint(0, 10**9),
        "keep": r.choice([0, 1, 5, 20, 100, 1000, 100000]),
        "previous": r.choice([None, text(r)]),
        "custom": r.choice([None, text(r)]),
        "continuation": r.random() < 0.5,
        "bytes": r.choice([0, 50, 200, 1000, 5000, 10**6]),
        "pinned": r.randint(0, len(messages) + 1),
        "answers": json.dumps({"answers": answers, "usage": spent}),
        "reasoning": json.dumps({"answers": reasoning, "usage": spent}),
    }


def live_case(r: random.Random, text: Text, usage: Callable) -> list[dict]:
    """Messages, and edits of the context file by a model that is sometimes wrong."""
    call = {"role": "assistant", "content": [{"type": "toolCall", "id": "c1", "name": "read", "arguments": {}}], "api": "a", "provider": "p", "model": "m", "usage": usage(r), "stopReason": "toolUse", "timestamp": 1}
    result = {"role": "toolResult", "toolCallId": "c1", "toolName": "read", "content": [], "isError": False, "timestamp": 2}
    note = {"role": "user", "content": "note", "timestamp": 0}
    edits = [[note], [call, result], [call], [result], [call, note, result], [call, result, call, result], [{"role": "x"}], [note | {"timestamp": "now"}]]
    steps: list[dict] = []
    for _ in range(r.randint(1, 8)):
        step = {}
        if r.random() < 0.6:
            step["message"] = r.choice([note, {"role": "user", "content": text(r), "timestamp": 5}])
        if r.random() < 0.6 and steps:
            step["write"] = r.choice(["[]", "{", "{}", ""] + [json.dumps(edit) for edit in edits])
        steps.append(step)
    return steps


TYPED = [
    "$review", "/review", "/skill:review", "$a-b", "/a-b", "$é", "$none", "/none", "$", "/", "$1", "$2", "$@", "$ARGUMENTS", "$ARG", "${1}", "${2:-two words}", "${x:-y}", "${", "${+1:-}", "$$", "$12", "}", "'", '"',
    "'two words'", r'"a \"b\" c"', "\\", "don't", "word", "　", "\t", "\n", "---\n", "\n---\n", "\r\n---", "\r\n---\r\n", "漢字",
]


def typed(r: random.Random) -> str:
    return "".join(r.choice(TYPED) + r.choice([" ", " ", ""]) for _ in range(r.randint(0, 9)))
