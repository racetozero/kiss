#!/usr/bin/env python3
"""Write the input files of the `ai` oracles into a directory.

    python3 blood/oracle/ai_cases.py OUT_DIR [SEED] [STREAM_CASES] [TEXT_CASES]

`ai_check.sh` runs it. The same seed gives the same files.
"""

import base64
import json
import random
import struct
import sys
import zlib
from pathlib import Path

import ai_cursor_cases
import ai_signin_cases

ROOT = Path(__file__).resolve().parents[2]
WORDS = ["a", "read", "Hello", " ", "é", "😀", "\n", "\t", '"', "\\", "/", "<b>", " ", "\x01", "漢字", "0", "{", "}", "…"]


def text(r: random.Random, most: int = 6) -> str:
    return "".join(r.choice(WORDS) for _ in range(r.randint(0, most)))


def number(r: random.Random):
    return r.choice([0, 1, -1, 7, 2**53, 1.5, 0.1, 1e-7, 1e21, 123456.789, -0.0])


def value(r: random.Random, depth: int = 2):
    kinds = ["text", "number", "bool", "null"] + (["list", "map"] if depth else [])
    match r.choice(kinds):
        case "text":
            return text(r)
        case "number":
            return number(r)
        case "bool":
            return r.random() < 0.5
        case "null":
            return None
        case "list":
            return [value(r, depth - 1) for _ in range(r.randint(0, 3))]
        case _:
            return {text(r, 2): value(r, depth - 1) for _ in range(r.randint(0, 3))}


def maybe(r: random.Random, target: dict, key: str, make, chance: float = 0.4) -> None:
    if r.random() < chance:
        target[key] = make()


def usage(r: random.Random) -> dict:
    out = {k: r.choice([0, 0, 5, 1200, 90000]) for k in ["input", "output", "cacheRead", "cacheWrite"]}
    maybe(r, out, "cacheWrite1h", lambda: r.randint(0, 9))
    maybe(r, out, "cacheReadAvailable", lambda: r.random() < 0.5)
    maybe(r, out, "reasoning", lambda: r.randint(0, 9))
    out["totalTokens"] = r.choice([0, 0, 5000])
    out["cost"] = {k: r.choice([0, 0.25, 1e-6, 3]) for k in ["input", "output", "cacheRead", "cacheWrite", "total"]}
    maybe(r, out["cost"], "totalFromProvider", lambda: r.random() < 0.5)
    return out


SIGNATURES = [
    "sig", "", "reasoning", "reasoning_content", "reasoning_text",
    '[{"type":"reasoning.text","text":"t","index":0}]', '[{"type":"reasoning.text"}]', "[]", " [1]",
    '{"field":"reasoning_text","reasoning_opaque":"o"}', '{"field":null,"reasoning_opaque":"o"}', '{"reasoning_opaque":""}', "{",
]


def image(r: random.Random) -> dict:
    # Header of a 1x1 PNG, or text that is no image.
    png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
    return {"type": "image", "data": r.choice([png, "aW1n", ""]), "mimeType": r.choice(["image/png", "image/jpeg"])}


def block(r: random.Random, kinds: list[str]) -> dict:
    kind = r.choice(kinds)
    if kind == "text":
        out = {"type": "text", "text": text(r)}
        maybe(r, out, "textSignature", lambda: text(r), 0.2)
    elif kind == "thinking":
        out = {"type": "thinking", "thinking": text(r)}
        maybe(r, out, "thinkingSignature", lambda: r.choice(SIGNATURES), 0.7)
        maybe(r, out, "redacted", lambda: r.random() < 0.5, 0.3)
    elif kind == "image":
        out = image(r)
    else:
        out = {"type": "toolCall", "id": r.choice(["call_1", "call_a|fc_9", "é" * 70, ""]), "name": r.choice(["read", "bash"])}
        out["arguments"] = {text(r, 2): value(r) for _ in range(r.randint(0, 3))}
        maybe(r, out, "argumentsError", lambda: "bad", 0.1)
    return out


def message(r: random.Random, model: dict) -> dict:
    kind = r.choice(["user", "assistant", "assistant", "toolResult"])
    out = {"role": kind}
    if kind == "user":
        out["content"] = text(r) if r.random() < 0.5 else [block(r, ["text", "image"]) for _ in range(r.randint(0, 3))]
    elif kind == "assistant":
        same = r.random() < 0.7
        out["content"] = [block(r, ["text", "thinking", "toolCall"]) for _ in range(r.randint(0, 4))]
        out["api"] = model["api"] if same else "other"
        out["provider"] = model["provider"] if same else "elsewhere"
        out["model"] = model["id"] if same else "old"
        maybe(r, out, "responseId", lambda: "r1", 0.2)
        maybe(r, out, "providerThinkingLevel", lambda: r.choice(["low", "high", "odd"]))
        out["usage"] = usage(r)
        out["stopReason"] = r.choice(["stop", "toolUse", "length", "error", "aborted", "pending"])
        maybe(r, out, "errorMessage", lambda: text(r), 0.2)
    else:
        out["toolCallId"] = r.choice(["call_1", "call_a|fc_9"])
        out["toolName"] = "read"
        out["content"] = [block(r, ["text", "image"]) for _ in range(r.randint(0, 3))]
        maybe(r, out, "details", lambda: value(r), 0.3)
        out["isError"] = r.random() < 0.4
    out["timestamp"] = r.randint(0, 50)
    return out


FLAGS = [
    "supportsDeveloperRole", "supportsReasoningEffort", "supportsUsageInStreaming", "supportsFinishReason",
    "requiresReasoningContentOnAssistantMessages", "forceAdaptiveThinking", "supportsTemperature", "supportsMidConvoEffort",
    "allowEmptySignature", "sendSessionAffinityHeaders", "requiresNonNullAssistantContent", "requiresToolsWithToolHistory",
    "supportsMessageThreads",
]


def model(r: random.Random, api: str) -> dict:
    claude = api == "anthropic-messages"
    providers = ["anthropic", "anthropic", "relay", "openrouter", "github-copilot"] if claude else [
        "openai", "custom", "openrouter", "opencode", "azure", "github-copilot", "groq"]
    out = {
        "id": r.choice(["claude-opus-4-6", "claude-x"] if claude else ["gpt-5.5", "gpt-x"]), "name": "M", "api": api,
        "provider": r.choice(providers), "baseUrl": r.choice(["", "/", "/v1", "/openrouter.ai/v1//", "/api.openai.com/v1"]),
        "reasoning": r.random() < 0.7, "input": ["text", "image"],
        "contextWindow": r.choice([0, 9000, 200000, 1000000]), "maxTokens": r.choice([1, 1500, 8192, 64000]),
        "cost": {"input": 3, "output": 15.5, "cacheRead": 0.3, "cacheWrite": 3.75,
                 "tiers": [{"inputTokensAbove": 1000, "input": 6, "output": 22.5}]},
    }
    compat = {}
    for flag in FLAGS:
        maybe(r, compat, flag, lambda: r.random() < 0.6, 0.25)
    maybe(r, compat, "thinkingFormat", lambda: r.choice(["openrouter", "qwen", "deepseek", "ant-ling", "other"]))
    maybe(r, compat, "thinkingTokenBudgetField", lambda: "thinking_budget", 0.2)
    maybe(r, compat, "maxTokensField", lambda: r.choice(["max_tokens", "max_completion_tokens", "odd"]), 0.3)
    maybe(r, compat, "vllmPriority", lambda: r.randint(-3, 3), 0.1)
    maybe(r, compat, "sessionAffinityFormat", lambda: r.choice(["openrouter", "openai", "openai-nosession", "odd"]), 0.3)
    maybe(r, compat, "promptCacheKeyMode", lambda: r.choice(["auto", "enabled", "disabled"]), 0.3)
    maybe(r, out, "compat", lambda: compat, 0.85)
    levels = ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
    maybe(r, out, "thinkingLevelMap", lambda: {k: r.choice([None, "none", "high", "MAX", "odd", "low"]) for k in r.sample(levels, r.randint(1, 5))})
    maybe(r, out, "headers", lambda: {"x-model": "one", "a-first": "two"}, 0.3)
    maybe(r, out, "samplingParams", lambda: {"top_p": 0.9, "temperature": 0.4}, 0.2)
    maybe(r, out, "samplingParamsByThinkingLevel", lambda: {"high": {"top_k": 5}, "off": {"top_p": 1}}, 0.2)
    return out


def options(r: random.Random, number: int) -> dict:
    out: dict = {}
    maybe(r, out, "credential", lambda: r.choice(["key", "key", "bearer token", "bearer anthropic-wif:tok", "oauth-token", "tid=1;proxy-ep=;x"]), 0.97)
    maybe(r, out, "temperature", lambda: r.choice([0, 0.5, 0.7, 1]))
    maybe(r, out, "samplingParams", lambda: {"min_p": 0.05, "stop": ["x"], "seed": 3}, 0.2)
    maybe(r, out, "maxTokens", lambda: r.choice([1, 2000, 32000]))
    maybe(r, out, "reasoning", lambda: r.choice(["off", "minimal", "low", "medium", "high", "xhigh", "max"]), 0.7)
    maybe(r, out, "toolChoice", lambda: r.choice(["auto", "none", "required", "read"]), 0.3)
    maybe(r, out, "fastMode", lambda: True, 0.2)
    maybe(r, out, "sessionId", lambda: f"s-{number}", 0.6)
    maybe(r, out, "disableContinuation", lambda: True, 0.1)
    return out


def anthropic_events(r: random.Random) -> list[tuple[str | None, object]]:
    counts = lambda: {k: r.randint(0, 5000) for k in ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"] if r.random() < 0.7}
    start = {"type": "message_start", "message": {"id": "msg_1", "model": r.choice(["claude-x", "claude-opus-4-6"]), "usage": counts()}}
    maybe(r, start["message"]["usage"], "cache_creation", lambda: {"ephemeral_1h_input_tokens": 9})
    out = [("message_start", start)]
    for index in range(r.randint(0, 4)):
        kind = r.choice(["text", "thinking", "redacted_thinking", "tool_use", "odd"])
        begin = {"type": kind}
        if kind == "redacted_thinking":
            begin["data"] = "hidden"
        if kind == "tool_use":
            begin |= {"id": "toolu_1", "name": "read", "input": {}}
        out.append(("content_block_start", {"type": "content_block_start", "index": index, "content_block": begin}))
        pieces = {"tool_use": r.choice([['{"path"', ':"a', 'é"}'], ["{}"], ['{"a": [1,'], ["nonsense"], []])}.get(kind, [text(r) for _ in range(r.randint(0, 4))])
        name, field = {"text": ("text_delta", "text"), "thinking": ("thinking_delta", "thinking"), "tool_use": ("input_json_delta", "partial_json")}.get(kind, ("odd_delta", "text"))
        for piece in pieces:
            out.append(("content_block_delta", {"type": "content_block_delta", "index": index, "delta": {"type": name, field: piece}}))
        if kind == "thinking" and r.random() < 0.7:
            out.append(("content_block_delta", {"type": "content_block_delta", "index": index, "delta": {"type": "signature_delta", "signature": "sig"}}))
        if r.random() < 0.9:
            out.append(("content_block_stop", {"type": "content_block_stop", "index": index}))
    final = {"type": "message_delta", "delta": {"stop_reason": r.choice(["end_turn", "tool_use", "max_tokens", "stop_sequence", "refusal", "pause_turn", None])}, "usage": counts()}
    maybe(r, final["usage"], "cost", lambda: 0.125)
    maybe(r, final["usage"], "is_byok", lambda: r.random() < 0.3)
    out += [("message_delta", final), ("message_stop", {"type": "message_stop"})]
    if r.random() < 0.1:
        out.insert(r.randint(1, len(out)), ("error", {"type": "error", "error": r.choice([{"type": "overloaded_error", "message": "Overloaded"}, {"message": "m"}, {}])}))
    return out


def chat_chunks(r: random.Random) -> list[object]:
    base = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "model": r.choice(["gpt-x", "gpt-5.5-2026"])}
    out = []
    def chunk(delta, **more):
        item = dict(base)
        maybe(r, item, "service_tier", lambda: r.choice(["default", "flex", "priority", None]), 0.2)
        choice = {"index": 0, "delta": delta} | more
        if r.random() < 0.5:
            choice.setdefault("finish_reason", None)
        item["choices"] = [choice]
        maybe(r, item, "usage", lambda: None, 0.3)
        out.append(item)
    chunk({"role": "assistant", "content": ""})
    for _ in range(r.randint(0, 6)):
        match r.choice(["content", "content", "content", "reasoning", "opaque", "details", "tool", "tool", "null"]):
            case "content":
                for _ in range(r.randint(1, 4)):
                    chunk({"content": text(r)})
            case "reasoning":
                field = r.choice(["reasoning_content", "reasoning", "reasoning_text"])
                for _ in range(r.randint(1, 3)):
                    chunk({field: text(r), "content": None})
            case "opaque":
                chunk({"reasoning_text": text(r), "reasoning_opaque": r.choice(["o1", "", "o2"])})
            case "details":
                for _ in range(r.randint(1, 4)):
                    entry = r.choice([
                        {"type": "reasoning.text", "text": text(r), "index": r.randint(0, 1)},
                        {"type": "reasoning.text", "signature": "s", "format": "f", "index": 0},
                        {"type": "reasoning.text", "text": None, "signature": "alone"},
                        {"type": "reasoning.summary", "summary": text(r), "id": "i"},
                        {"type": "reasoning.encrypted", "data": "d", "format": ""}, {"type": "odd"}, 5,
                    ])
                    chunk({"reasoning_details": [entry]})
            case "tool":
                index = r.randint(0, 2)
                chunk({"tool_calls": [{"index": index, "id": f"call_{index}", "function": {"name": "read", "arguments": r.choice(["", "{}", '{"a":'])}}]})
                chunk({"tool_calls": [{"index": index, "function": {"arguments": r.choice(["1}", "", "é"])}}]})
            case _:
                chunk({"content": None, "tool_calls": None})
    reason = r.choice(["stop", "stop", "tool_calls", "length", "content_filter", "error", "network_error", None, ""])
    if reason is not None:
        more = {"finish_reason": reason}
        maybe(r, more, "native_finish_reason", lambda: r.choice(["STOP", "MALFORMED_RESPONSE", "stop", ""]))
        chunk({}, **more)
    if r.random() < 0.6:
        counts = {"prompt_tokens": r.randint(0, 9000), "completion_tokens": r.randint(0, 900)}
        maybe(r, counts, "prompt_tokens_details", lambda: {k: r.randint(0, 5000) for k in ["cached_tokens", "cache_write_tokens"] if r.random() < 0.6})
        maybe(r, counts, "completion_tokens_details", lambda: {"reasoning_tokens": r.choice([0, 7])})
        maybe(r, counts, "reasoning_tokens", lambda: 5, 0.2)
        maybe(r, counts, "cost", lambda: r.choice([0.25, -1, None]))
        maybe(r, counts, "is_byok", lambda: r.random() < 0.6)
        maybe(r, counts, "cost_details", lambda: r.choice([None, {"upstream_inference_cost": 0.5}, {"upstream_inference_cost": None, "upstream_inference_prompt_cost": 0.1, "upstream_inference_completions_cost": 0.2}]))
        out.append(dict(base) | {"choices": [], "usage": counts})
    if r.random() < 0.05:
        out.insert(r.randint(0, len(out)), {"error": r.choice([{"message": "provider said no"}, None, "text"])})
    if r.random() < 0.8:
        out.append("[DONE]")
    return out


def reply(r: random.Random, api: str) -> list:
    """The HTTP reply as pieces of text, with a wait in milliseconds between some of them."""
    if r.random() < 0.12:
        status = r.choice(["400 Bad Request", "401 Unauthorized", "404 Not Found", "429 Too Many Requests", "500 Internal Server Error", "529 Site Overloaded"])
        body = r.choice(['{"error":{"message":"no"}}', "", " plain é ", "x" * 599 + "éé", '{"error":{"message":"thread: Extra inputs are not permitted"}}',
                         '{"error":{"details":{"error_code":"thread_not_found"}}}'])
        more = r.choice(["", "retry-after: 12\r\n", "retry-after: 1.2\r\n", "retry-after: soon\r\n"])
        return [f"HTTP/1.1 {status}\r\n{more}connection: close\r\ncontent-length: {len(body.encode())}\r\n\r\n{body}"]
    end = r.choice(["\n", "\n", "\r\n"])
    lines = []
    if api == "anthropic-messages":
        named = r.random() < 0.8
        for name, data in anthropic_events(r):
            if named:
                lines.append(f"event: {name}{end}")
            lines.append(f"data: {json.dumps(data, ensure_ascii=r.random() < 0.5)}{end}{end}")
    else:
        for data in chat_chunks(r):
            lines.append(f"data: {data if isinstance(data, str) else json.dumps(data, ensure_ascii=r.random() < 0.5, separators=r.choice([(',', ':'), (', ', ': ')]))}{end}{end}")
    if r.random() < 0.15:
        lines.insert(r.randint(0, len(lines)), r.choice([": ping", "data: broken {", "data: 5", "data: [1]", "event: ping", "data: {}"]) + end + end)
    body = "".join(lines)
    if r.random() < 0.2:
        body = body[: r.randint(0, len(body))]
    pieces = []
    while body and r.random() < 0.8 and len(pieces) < 6:
        cut = r.randint(1, len(body))
        pieces.append(body[:cut])
        body = body[cut:]
        if r.random() < 0.3:
            pieces.append(2)
    pieces.append(body)
    head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
    return [head] + pieces


JWT = "e30." + base64.urlsafe_b64encode(b'{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-1"}}').decode().rstrip("=") + ".sig"
REST = ["openai-responses", "openai-responses", "openai-codex-responses", "azure-openai-responses", "google-generative-ai", "google-vertex", "google-interactions", "pi-messages"]
REST_SIGNATURES = ['{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"e"}', "enc:abc", "msg_1", '{"v":1,"id":"msg_2","phase":"final_answer"}', '{"v":1,"id":"msg_2"}', '{"v":2,"id":"x"}', "", "redacted:AAEC"]


def rest_model(r: random.Random, api: str) -> dict:
    out = model(r, api)
    providers = {
        "openai-responses": ["openai", "openai", "custom", "openrouter", "opencode", "github-copilot"], "openai-codex-responses": ["openai-codex", "openai-codex", "proxy"],
        "azure-openai-responses": ["azure"], "google-generative-ai": ["google"], "google-vertex": ["google-vertex"], "google-interactions": ["google-ai-ultra"], "pi-messages": ["radius"],
    }
    out["provider"] = r.choice(providers[api])
    google = api.startswith("google")
    out["id"] = r.choice(["gemini-3-pro", "gemini-2.5-pro", "gemini-4-argon", "gemini-flash-latest", "gemma-4-x"] if google else ["gpt-5.5", "gpt-x"])
    out["baseUrl"] = r.choice(["", "/v1", "/v1/"] + (["/codex", "/backend/codex/responses"] if "codex" in api else []))
    if google:
        out.setdefault("compat", {})
        maybe(r, out["compat"], "thinkingConfig", lambda: r.choice(["level", "budget"]), 0.3)
    elif "compat" in out:
        maybe(r, out["compat"], "supportsMaxOutputTokens", lambda: r.random() < 0.5, 0.3)
    if api == "google-vertex":
        maybe(r, out, "baseUrl", lambda: "/{location}", 0.3)
    return out


def rest_options(r: random.Random, number: int, m: dict) -> dict:
    out = options(r, number)
    out["transport"] = "sse"
    if "credential" in out:
        out["credential"] = r.choice(["key", "bearer token"] + (["vertex-oauth:tok"] if m["api"] == "google-vertex" else []))
        if "codex" in m["api"]:
            out["credential"] = r.choice(["bearer " + JWT, "bearer " + JWT, JWT, "bearer e30.e30.x"])
    return out


def rest_message(r: random.Random, m: dict) -> dict:
    out = message(r, m)
    if out["role"] == "assistant":
        for part in out["content"]:
            for key in ["thinkingSignature", "textSignature", "thoughtSignature"]:
                if key in part or (key == "thoughtSignature" and part["type"] == "toolCall" and r.random() < 0.3):
                    part[key] = r.choice(REST_SIGNATURES)
    return out


def responses_events(r: random.Random) -> list[object]:
    out = [{"type": "response.created", "response": {"id": "resp_1"}}]
    for index in range(r.randint(0, 4)):
        kind = r.choice(["message", "message", "reasoning", "function_call", "web_search_call"])
        item = {"type": kind, "id": r.choice([f"it_{index}", ""])}
        done = dict(item)
        if kind == "message":
            maybe(r, item, "phase", lambda: "commentary")
            deltas, name = [text(r) for _ in range(r.randint(0, 4))], "response.output_text.delta"
            done |= {"role": "assistant", "status": "completed", "content": [{"type": "output_text", "text": "".join(deltas), "annotations": []}]}
        elif kind == "reasoning":
            deltas, name = [text(r) for _ in range(r.randint(0, 3))], r.choice(["response.reasoning_summary_text.delta", "response.reasoning_text.delta"])
            done |= {"summary": [], "encrypted_content": "enc", "n": 1.5}
        else:
            item |= {"call_id": "call_1", "name": "read"}
            deltas, name = ['{"path"', ':"é"}'], "response.function_call_arguments.delta"
            done = item | {"arguments": r.choice(['{"path":"é"}', '{"path"', "5", ""])}
        out.append({"type": "response.output_item.added", "output_index": index, "item": item})
        out += [{"type": name, "output_index": index, "delta": delta} for delta in deltas]
        if r.random() < 0.95:
            out.append({"type": "response.output_item.done", "output_index": index, "item": done})
    response = {"id": r.choice(["resp_1", None]), "status": r.choice(["completed", "incomplete", None])}
    maybe(r, response, "service_tier", lambda: r.choice(["default", "flex", "priority"]))
    maybe(r, response, "incomplete_details", lambda: {"reason": r.choice(["max_output_tokens", "content_filter"])})
    counts = {"input_tokens": r.randint(0, 9000), "output_tokens": r.randint(0, 900)}
    maybe(r, counts, "input_tokens_details", lambda: {k: r.randint(0, 5000) for k in ["cached_tokens", "cache_write_tokens"] if r.random() < 0.6})
    maybe(r, counts, "output_tokens_details", lambda: {"reasoning_tokens": r.choice([0, 7])})
    maybe(r, response, "usage", lambda: counts, 0.8)
    out.append({"type": r.choice(["response.completed", "response.completed", "response.done", "response.incomplete"]), "response": response})
    if r.random() < 0.08:
        out.insert(r.randint(1, len(out)), {"type": "response.output_text.delta", "output_index": r.choice([-1, None, 1.5, "0"]), "delta": "x"})
    if r.random() < 0.12:
        out.insert(r.randint(0, len(out)), r.choice([
            {"type": "error", "status": 429, "error": {"type": "usage_limit_reached", "message": "limit", "resets_in_seconds": 5}}, {"type": "error", "code": "c", "message": "m", "headers": {"retry-after": " 7 "}},
            {"type": "error", "status_code": 500, "error": {}}, {"type": "response.failed", "response": {"error": {"code": "subscription_sharing_usage_limit_exceeded", "message": "used up"}}},
            {"type": "response.failed"}, {"type": "response.failed", "message": "outer"},
        ]))
    return out


def google_events(r: random.Random) -> list[object]:
    out = []
    for _ in range(r.randint(0, 6)):
        parts = []
        for _ in range(r.randint(0, 3)):
            part = r.choice([{"text": text(r)}, {"text": text(r), "thought": True}, {"functionCall": {"name": "read", "args": {"path": text(r, 2)}}}, {"functionCall": {"name": "ls"}}, {"odd": 1}])
            maybe(r, part, "thoughtSignature", lambda: "sig", 0.3)
            parts.append(part)
        chunk = {"candidates": [{"content": {"parts": parts, "role": "model"}}]}
        maybe(r, chunk, "responseId", lambda: "r1")
        maybe(r, chunk, "usageMetadata", lambda: {k: r.randint(0, 900) for k in ["promptTokenCount", "cachedContentTokenCount", "candidatesTokenCount", "thoughtsTokenCount"] if r.random() < 0.7})
        out.append(chunk)
    if r.random() < 0.85:
        out.append({"candidates": [{"finishReason": r.choice(["STOP", "STOP", "MAX_TOKENS", "SAFETY", "CONTINUATION"])}]})
    elif r.random() < 0.5:
        feedback = {"blockReason": "OTHER"}
        maybe(r, feedback, "blockReasonMessage", lambda: "why")
        maybe(r, feedback, "safetyRatings", lambda: [{"category": "A", "probability": "LOW"}, {"category": "B"}, {"odd": 1}][: r.randint(0, 3)])
        out.append({"promptFeedback": feedback})
    if r.random() < 0.05:
        out.insert(r.randint(0, len(out)), {"error": r.choice([{"message": "no"}, {}])})
    return out


def step_events(r: random.Random) -> list[object]:
    out = [{"event_type": "interaction.start"}]
    for index in range(r.randint(0, 4)):
        kind = r.choice(["thought", "model_output", "function_call", "code_execution"])
        step = {"type": kind}
        if kind == "function_call":
            step |= {"id": "c1", "name": "read"}
        maybe(r, step, "signature", lambda: "s0", 0.3)
        out.append({"event_type": "step.start", "index": index, "step": step})
        for _ in range(r.randint(0, 4)):
            own = {"thought": ["thought_summary", "thought_signature"], "model_output": ["text"], "function_call": ["arguments_delta"]}.get(kind, ["text"])
            delta = {"type": r.choice(own + ["text"])}
            delta |= {"text": text(r), "content": {"type": "text", "text": text(r, 2)}, "signature": "ab", "arguments": r.choice(['{"a":1}', '{"b"'])}
            out.append({"event_type": "step.delta", "index": index, "delta": delta})
        if r.random() < 0.9:
            out.append({"event_type": "step.stop", "index": index})
    if r.random() < 0.05:
        out.insert(r.randint(0, len(out)), {"event_type": "error", "error": r.choice([{"message": "bad"}, {}])})
    if r.random() < 0.9:
        interaction = {"status": r.choice(["completed", "completed", "requires_action", "incomplete", "failed"])}
        maybe(r, interaction, "id", lambda: "i1")
        maybe(r, interaction, "usage", lambda: {k: r.randint(0, 900) for k in ["total_tokens", "total_input_tokens", "total_cached_tokens", "total_output_tokens", "total_thought_tokens"] if r.random() < 0.8}, 0.8)
        out += [{"event_type": "interaction.completed", "interaction": interaction}, "[DONE]"]
    return out


def pi_events(r: random.Random) -> list[object]:
    out = [{"type": "start"}]
    for index in range(r.randint(0, 4)):
        kind = r.choice(["text", "thinking", "toolcall"])
        out.append({"type": f"{kind}_start", "contentIndex": index} | ({"id": "c", "toolName": "read"} if kind == "toolcall" else {}))
        out += [{"type": f"{kind}_delta", "contentIndex": index, "delta": r.choice(['{"a":', "1}", "é"]) if kind == "toolcall" else text(r)} for _ in range(r.randint(0, 3))]
        end = {"type": f"{kind}_end", "contentIndex": index}
        maybe(r, end, "contentSignature", lambda: "sig")
        maybe(r, end, "redacted", lambda: True, 0.2)
        if kind == "toolcall":
            maybe(r, end, "toolCall", lambda: r.choice([{"type": "toolCall", "id": "c", "name": "read", "arguments": {"z": 1}}, {"id": "c"}, 5]))
        if r.random() < 0.9:
            out.append(end)
    last = {"type": r.choice(["done", "done", "done", "error"]), "reason": r.choice(["stop", "toolUse", "length", "aborted", "odd"])}
    maybe(r, last, "usage", lambda: r.choice([usage(r), {"input": 1}]), 0.8)
    for key, value in [("responseId", "x"), ("providerThinkingLevel", "high"), ("responseModel", "real"), ("errorMessage", "gateway said no")]:
        maybe(r, last, key, lambda: value)
    if r.random() < 0.95:
        out.append(last)
    if r.random() < 0.1:
        out.insert(r.randint(1, len(out)), r.choice([{"type": "text_delta", "contentIndex": 9, "delta": "x"}, {"type": "text_start", "contentIndex": -1}, {"type": "thinking_delta", "contentIndex": "0"}, {"type": "text_delta", "delta": "no index"}, {"type": "text_end"}]))
    return out


GOOGLE_ERRORS = [
    '{"error":{"message":"You have reached your monthly Google AI Ultra allowance"}}', '{"error":{"message":"Rate limit exceeded for model a/b (limit: 0 requests per day)"}}',
    '{"error":{"message":"rate limit exceeded (limit: 12 tokens per month)"}}', '{"error":{"message":"rate limit exceeded (tokens per hour)"}}', '{"error":{"message":"Please upgrade your tier"}}',
    '[{"error":{"message":"Quota","details":[{"@type":"x/google.rpc.ErrorInfo","reason":"SERVICE_DISABLED"},{"@type":"x/google.rpc.QuotaFailure","violations":[{"quotaId":"Min"},{"quotaId":"PerDay","quotaValue":"0"}]}]}}]',
    'data: {"error":{"message":"insufficient authentication scopes"}}', '{"error":{"message":"The model isn\'t supported for this request"}}', "plain", "",
]


def rest_reply(r: random.Random, m: dict) -> list:
    if r.random() < 0.15:
        status = r.choice(["400 Bad Request", "401 Unauthorized", "402 Payment Required", "403 Forbidden", "429 Too Many Requests", "500 Internal Server Error"])
        body = r.choice(GOOGLE_ERRORS)
        more = r.choice(["", "", "retry-after: 12\r\n", "retry-after: 301.5\r\n", "retry-after: 99999\r\n", "retry-after: -1\r\n"])
        return [f"HTTP/1.1 {status}\r\n{more}connection: close\r\ncontent-length: {len(body.encode())}\r\n\r\n{body}"]
    kind = m["api"]
    events = (responses_events if "responses" in kind else pi_events if kind == "pi-messages" else step_events if kind == "google-interactions" else google_events)(r)
    named = r.random() < 0.4 and "responses" in kind
    lines = []
    for event in events:
        name = f"event: {event['type']}\n" if named and isinstance(event, dict) else ""
        lines.append(f"{name}data: {event if isinstance(event, str) else json.dumps(event, ensure_ascii=r.random() < 0.5)}\n\n")
    if r.random() < 0.1:
        lines.insert(r.randint(0, len(lines)), r.choice(["data: {broken\n\n", ": note\n\n", "data: [1]\n\n", "data: null\n\n"]))
    body = "".join(lines)
    if r.random() < 0.15:
        body = body[: r.randint(0, len(body))]
    elif r.random() < 0.2:
        body = body.rstrip("\n")
    pieces = []
    while body and r.random() < 0.6 and len(pieces) < 4:
        cut = r.randint(1, len(body))
        pieces.append(body[:cut])
        body = body[cut:]
        if r.random() < 0.3:
            pieces.append(2)
    return ["HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"] + pieces + [body]


def rest_cases(r: random.Random, count: int) -> list[dict]:
    """The adapters of the second half, over HTTP."""
    cases = []
    for number in range(count):
        m = rest_model(r, r.choice(REST))
        case = {"model": m, "messages": [rest_message(r, m) for _ in range(r.randint(0, 6))], "tools": [], "options": rest_options(r, number, m)}
        maybe(r, case, "system", lambda: text(r))
        if r.random() < 0.5:
            schema = {"$schema": "s", "type": "object", "additionalProperties": False, "properties": {"path": {"type": "string", "default": "x"}, "default": {"const": r.choice([1, "a", True, None])}, "x": {"anyOf": [{"const": 2.5, "enum": [1]}]}}}
            case["tools"] = [{"name": "read", "description": text(r), "parameters": schema}]
        if "responses" in m["api"]:
            maybe(r, case, "responsesInput", lambda: [{"type": "compaction", "encrypted_content": "c"}], 0.2)
        needs = needs_reply(case) and not (m["provider"] == "openai-codex" and "e30.e30.x" in case["options"].get("credential", ""))
        case["replies"] = [rest_reply(r, m)] if needs else []
        cases.append(case)
    return cases


def frame(headers: dict, payload: bytes) -> bytes:
    """One message of `application/vnd.amazon.eventstream`."""
    head = b"".join(bytes([len(k)]) + k.encode() + b"\x07" + struct.pack(">H", len(v)) + v.encode() for k, v in headers.items())
    prelude = struct.pack(">II", 16 + len(head) + len(payload), len(head))
    start = prelude + struct.pack(">I", zlib.crc32(prelude)) + head + payload
    return start + struct.pack(">I", zlib.crc32(start))


def event(kind: str, data) -> bytes:
    return frame({":event-type": kind, ":content-type": "application/json", ":message-type": "event"}, json.dumps(data).encode())


def bedrock_events(r: random.Random) -> list[bytes]:
    out = [event("messageStart", {"role": "assistant", "p": "abc"})]
    for index in range(r.randint(0, 4)):
        kind = r.choice(["text", "text", "tool", "reasoning"])
        if kind == "tool":
            out.append(event("contentBlockStart", {"contentBlockIndex": index, "start": {"toolUse": {"toolUseId": f"t{index}", "name": "read"}}}))
            out += [event("contentBlockDelta", {"contentBlockIndex": index, "delta": {"toolUse": {"input": piece}}}) for piece in r.choice([['{"a"', ":1}"], [""], ["{"], []])]
        elif kind == "text":
            out += [event("contentBlockDelta", {"contentBlockIndex": index, "delta": {"text": text(r)}}) for _ in range(r.randint(0, 3))]
        else:
            out += [event("contentBlockDelta", {"contentBlockIndex": index, "delta": {"reasoningContent": r.choice([{"text": text(r)}, {"signature": "sig"}, {"redactedContent": "AAEC"}])}}) for _ in range(r.randint(0, 3))]
        if r.random() < 0.9:
            out.append(event("contentBlockStop", {"contentBlockIndex": index}))
    if r.random() < 0.9:
        out.append(event("messageStop", {"stopReason": r.choice(["end_turn", "tool_use", "max_tokens", "stop_sequence", "guardrail_intervened", "content_filtered", "brand_new"])}))
    if r.random() < 0.8:
        counts = {"inputTokens": r.randint(0, 900), "outputTokens": r.randint(0, 900), "totalTokens": 5}
        maybe(r, counts, "cacheReadInputTokens", lambda: r.randint(0, 90))
        maybe(r, counts, "cacheWriteInputTokens", lambda: r.randint(0, 90))
        maybe(r, counts, "cacheDetails", lambda: [{"ttl": "1h", "inputTokens": 5}, {"ttl": "5m", "inputTokens": 3}])
        out.append(event("metadata", {"usage": counts, "metrics": {"latencyMs": 5}}))
    if r.random() < 0.15:
        name = r.choice(["throttlingException", "validationException", "modelStreamErrorException", "internalServerException", "serviceUnavailableException", "oddException"])
        out.insert(r.randint(0, len(out)), frame({":exception-type": name, ":content-type": "application/json", ":message-type": "exception"}, json.dumps({"message": "Slow \"down\""}).encode()))
    if r.random() < 0.05:
        out.insert(r.randint(0, len(out)), event("brandNewEvent", {"x": 1}))
    if r.random() < 0.04:
        out.insert(r.randint(0, len(out)), frame({":error-code": "InternalError", ":error-message": "broke", ":message-type": "error"}, b""))
    return out


def bedrock_cases(r: random.Random, count: int) -> list[dict]:
    cases = []
    ids = [("anthropic.claude-x-v1:0", "C"), ("us.openai.gpt-6", "G"), ("openai.gpt-oss-120b-1:0", "O"), ("us.moonshotai.kimi-k3.1", "K"), ("arn:aws:bedrock:eu-west-1:1:inference-profile/x", "Claude")]
    for number in range(count):
        m = model(r, "bedrock-converse-stream")
        m["id"], m["name"] = r.choice(ids)
        m["provider"] = "amazon-bedrock"
        m["baseUrl"] = r.choice(["", "/", "/stage", "/stage/"])
        if "compat" in m:
            maybe(r, m["compat"], "supportsReasoningReplay", lambda: r.random() < 0.5, 0.4)
        chosen = options(r, number)
        chosen["credential"] = r.choice(["key", "bearer token"])
        if r.random() < 0.6:
            del chosen["credential"]
        case = {"model": m, "messages": [rest_message(r, m) for _ in range(r.randint(0, 6))], "tools": [], "options": chosen}
        for one in case["messages"]:
            for part in one["content"] if isinstance(one["content"], list) else []:
                if part["type"] == "image" and part["data"] == "aW1n" and r.random() < 0.9:
                    part["data"] = image(random.Random(1))["data"]
        maybe(r, case, "system", lambda: text(r))
        if r.random() < 0.5:
            case["tools"] = [{"name": "read", "description": "d" + text(r), "parameters": {"type": "object", "n": r.choice([1, -1, 1.5, 2**63]), "x": [None, True]}}]
        kind = r.random()
        if kind < 0.12:
            status = r.choice(["400 Bad Request", "403 Forbidden", "404 Not Found", "424 Failed Dependency"])
            name = r.choice(["ValidationException", "AccessDeniedException", "ResourceNotFoundException", "ModelErrorException", "OddException", "x#ValidationException:http://y"])
            body = r.choice(['{"message":"no \\"such\\" model"}', '{"Message":"upper"}', "{}", "", "plain", '{"message":5}', '{"__type":"y#ValidationException","message":"m"}'])
            head = r.choice([f"x-amzn-errortype: {name}\r\n", ""])
            case["replies"] = [[f"HTTP/1.1 {status}\r\n{head}x-amzn-requestid: r-1\r\nconnection: close\r\ncontent-length: {len(body)}\r\n\r\n{body}"]]
        else:
            body = b"".join(bedrock_events(r))
            if r.random() < 0.12:
                body = body[: r.randint(0, len(body))]
            elif r.random() < 0.06 and body:
                at = r.randint(0, len(body) - 1)
                body = body[:at] + bytes([body[at] ^ 1]) + body[at + 1 :]
            cut = r.randint(0, len(body))
            case["replies"] = [["HTTP/1.1 200 OK\r\ncontent-type: application/vnd.amazon.eventstream\r\nconnection: close\r\n\r\n"] + [{"raw": base64.b64encode(piece).decode()} for piece in [body[:cut], body[cut:]] if piece]]
        cases.append(case)
    return cases


def socket_cases(r: random.Random, count: int) -> list[dict]:
    """Conversations over a WebSocket: continuations, refusals, broken connections and the fallback to HTTP."""
    cases = []
    for number in range(count):
        m = rest_model(r, r.choice(["openai-responses", "openai-codex-responses", "azure-openai-responses"]))
        m["provider"] = {"openai-responses": "openai", "openai-codex-responses": "openai-codex"}.get(m["api"], "azure")
        chosen = rest_options(r, number, m)
        chosen["credential"] = "bearer " + JWT if "codex" in m["api"] else r.choice(["key", "bearer token"])
        turns = r.randint(1, 4)
        case = {"model": m, "messages": [rest_message(r, m) for _ in range(r.randint(0, 3))], "tools": [], "options": chosen, "turns": [r.choice(["auto", "web-socket-cached", "web-socket"]) for _ in range(turns)]}
        maybe(r, case, "system", lambda: text(r))
        replies = []
        steps = None
        over_http = False
        for _ in range(turns):
            if over_http:
                replies.append(rest_reply(r, m))
                continue
            fresh = steps is None
            if fresh:
                if r.random() < 0.1:
                    # The server has no WebSocket, so the session goes over HTTP from here on.
                    replies += [["HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 2\r\n\r\nno"], rest_reply(r, m)]
                    over_http = "sessionId" in chosen
                    continue
                steps = [{"upgrade": ""}]
                replies.append(steps)
            steps.append({"expect": True})
            events = responses_events(r)
            # The client leaves the reply at its first end, and a later event would answer the next request.
            ends = [i for i, e in enumerate(events) if e["type"] in ("error", "response.failed", "response.completed", "response.done", "response.incomplete")]
            events = events[: ends[0] + 1]
            fault = r.random()
            if fault < 0.08:
                # A close before any output falls back to HTTP; after it, the turn fails.
                events = events[:-1][: r.randint(0, 3)]
                steps += [{"frame": json.dumps(e)} for e in events] + r.choice([[], [{"close": [1011, "bye"]}]])
                started = any(e["type"] in ("response.created", "response.output_item.added") for e in events)
                failed = any(e["type"] in ("error", "response.failed") or (e.get("output_index", 0).__class__ is not int) or e.get("output_index", 0) < 0 for e in events)
                if not started and not failed:
                    replies.append(rest_reply(r, m))
                    over_http = "sessionId" in chosen
                steps = None
                continue
            steps += [{"frame": json.dumps(e)} for e in events]
            # What the client does next depends on how the turn ends, so only a clean one goes on.
            clean = all(e["type"] not in ("error", "response.failed") and (e.get("output_index") is None or type(e["output_index"]) is int and e["output_index"] >= 0) for e in events) and not any(
                e["type"].endswith(".delta") and e.get("output_index") is None for e in events)
            calls = sum(e["type"] == "response.output_item.added" and e["item"]["type"] == "function_call" for e in events)
            done = sum(e["type"] == "response.output_item.done" and e["item"]["type"] == "function_call" for e in events)
            if not clean or calls != done or "sessionId" not in chosen:
                steps = None
        case["replies"] = replies
        cases.append(case)
    # The server forgot the response that a request continues.
    good = [{"type": "response.created", "response": {"id": "r1"}}, {"type": "response.completed", "response": {"id": "r1", "status": "completed"}}]
    gone = {"type": "error", "code": "previous_response_not_found", "message": "gone"}
    m = {"id": "gpt-x", "api": "openai-responses", "provider": "openai", "baseUrl": "/v1"}
    for answer in [good, [gone], []]:
        steps = [{"upgrade": ""}, {"expect": True}] + [{"frame": json.dumps(e)} for e in good] + [{"expect": True}, {"frame": json.dumps(gone)}, {"expect": True}] + [{"frame": json.dumps(e)} for e in answer]
        cases.append({"model": m, "messages": [], "tools": [], "options": {"credential": "k", "sessionId": f"gone-{len(cases)}"}, "turns": ["auto", "auto"], "replies": [steps] + ([] if answer else [rest_reply(random.Random(1), m)])})
    return cases


def needs_reply(case: dict) -> bool:
    """Whether the adapter gets as far as the network."""
    return "credential" in case["options"]


def is_refusal(answer: list, words: list[str]) -> bool:
    return answer[0].startswith("HTTP/1.1 400") and any(word in answer[0] for word in words)


def stream_cases(r: random.Random, count: int) -> list[dict]:
    cases = []
    while len(cases) < count:
        api = r.choice(["anthropic-messages", "openai-completions"])
        m = model(r, api)
        case = {"model": m, "messages": [message(r, m) for _ in range(r.randint(0, 6))], "tools": [], "options": options(r, len(cases))}
        maybe(r, case, "system", lambda: text(r))
        if r.random() < 0.5:
            case["tools"] = [{"name": "read", "description": text(r), "parameters": {"type": "object", "properties": {"path": {"type": "string"}}, "x": 1.5}}]
        case["replies"] = [reply(r, api)] if needs_reply(case) else []
        if m["provider"] == "azure":
            continue  # Its address comes from the environment; see the unit tests.
        if m["provider"] == "github-copilot" and "proxy-ep" in case["options"].get("credential", ""):
            case["options"]["credential"] = "key"  # That token moves the request to another host.
        # A thread that is refused is sent a second time.
        threads = (m.get("compat") or {}).get("supportsMessageThreads") and "sessionId" in case["options"] and not case["options"].get("disableContinuation")
        oauth = case["options"].get("credential") == "oauth-token" and m["provider"] == "anthropic"
        if api == "anthropic-messages" and case["replies"] and threads and not oauth and is_refusal(case["replies"][0], ["thread"]):
            case["replies"].append(reply(r, api))
        cases.append(case)
        # The next turn of the same conversation continues the thread.
        if api == "anthropic-messages" and threads and case["replies"] and r.random() < 0.6:
            following = json.loads(json.dumps(case))
            following["appendReply"] = True
            following["messages"] = case["messages"]
            answer = reply(r, api)
            following["replies"] = [answer] + ([reply(r, api)] if not oauth and is_refusal(answer, ["thread"]) else [])
            cases.append(following)
    # A cancelled stream keeps what arrived. The pause is much longer than the two programs need.
    for api, lines in [
        ("anthropic-messages", 'event: message_start\ndata: {"message":{"id":"m","usage":{"input_tokens":3}}}\n\nevent: content_block_start\ndata: {"index":0,"content_block":{"type":"tool_use","id":"t","name":"read"}}\n\nevent: content_block_delta\ndata: {"index":0,"delta":{"type":"input_json_delta","partial_json":"{\\"a\\":\\"b"}}\n\n'),
        ("openai-completions", 'data: {"choices":[{"delta":{"content":"half"}}]}\n\n'),
    ]:
        cases.append({"model": {"id": "m", "api": api, "provider": "p", "baseUrl": ""}, "messages": [], "tools": [], "options": {"credential": "k"}, "cancelAt": 3,
                      "replies": [["HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n" + lines, 400]]})
    return cases


def broken(r: random.Random, source: str) -> str:
    for _ in range(r.randint(0, 3)):
        at = r.randint(0, len(source))
        source = r.choice([source[:at], source[:at] + r.choice(WORDS + ["\\u12", "[", "]", ",", ":", "null"]) + source[at:], source[:at] + source[at + 1 :]])
    return source


def text_cases(r: random.Random, count: int) -> list[bytes]:
    out = []
    for _ in range(count):
        plain = json.dumps({text(r, 2): value(r) for _ in range(r.randint(0, 4))}, ensure_ascii=r.random() < 0.5)
        out.append(b"s" + broken(r, plain).encode())
        out.append(b"a" + broken(r, plain).encode())
        m = message(r, {"api": "a", "provider": "p", "id": "m"})
        if r.random() < 0.4:
            path = m
            while True:
                key = r.choice(list(path) if isinstance(path, dict) else range(len(path))) if path else None
                if key is None:
                    break
                if isinstance(path[key], (dict, list)) and path[key] and r.random() < 0.6 and key not in ("arguments", "details"):
                    path = path[key]
                    continue
                if isinstance(path, dict) and r.random() < 0.5:
                    del path[key]
                else:
                    path[key] = r.choice([None, "odd", 5, -5, 1.5, True, [], {}])
                break
        out.append(b"m" + json.dumps(m).encode())
        lines = "".join(r.choice(["data: ", "data:", "event: ", "event:x", ": c", "id: 1", "", "odd", "data"]) + r.choice(["", "a", "é", " b", "x:y"]) + r.choice(["\n", "\n", "\r\n", "\n\n"]) for _ in range(r.randint(0, 9)))
        raw = lines.encode() + r.choice([b"", b"\r", b"data: \xc3", b"data: \xff\xfez\n\n"])
        cuts = sorted(r.randint(0, len(raw)) for _ in range(r.randint(0, 4)))
        parts = [raw[a:b] for a, b in zip([0] + cuts, cuts + [len(raw)])]
        out.append(b"e" + b"\x01".join(parts))
        limit = r.choice(["HTTP 429 Too Many Requests: ", "status: 429 ", "usage limit ", "HTTP 503: rate limit exceeded", "", '{"code": 429}', "Overloaded", "HTTP 4290 "])
        out.append(b"l" + (limit + r.choice(["(retry-after: 5s)", '{"resets_in_seconds": 7.2}', '"retryDelay": "34s"', "retry in 3.", "retry in ..", "RETRY IN 9s", "retry-after: 0"])).encode())
    return out


def patterns(r: random.Random, count: int) -> list[str]:
    names = json.loads((ROOT / "crates/kiss-ai/data/providers/openrouter.json").read_text())
    ids = [m["id"] for group in names.values() for m in group.values()]
    providers = ["", "", "", "anthropic", "openai", "azure-openai-responses", "openrouter", "together", "nobody", "groq"]
    out = [f"{p}\t{q}" for p in providers for q in ["sonnet", "sonnet:high", "gpt", "openai/gpt", "*", "", "Kimi-K3", "moonshotai/Kimi-K3", "gpt-oss-120b", "azure-openai-responses/gpt-6.1-sol", "x:max", "claude-*:low"]]
    for _ in range(count):
        name = r.choice(ids)
        a, b = sorted([r.randint(0, len(name)), r.randint(0, len(name))])
        piece = r.choice([name, name[a:b], name[:a] + "*" + name[b:], name.upper(), "*" + name[a:], "openrouter/" + name])
        out.append(f"{r.choice(providers)}\t{piece}{r.choice(['', '', ':high', ':odd'])}")
    return out


def bench_messages(r: random.Random) -> list[str]:
    out = []
    for i in range(2000):
        words = " ".join(r.choice(["the", "quick", "brown", "fox", "\n", '"quoted"', "é"]) for _ in range(r.randint(20, 400)))
        if i % 2:
            out.append({"role": "assistant", "content": [{"type": "thinking", "thinking": words[:300], "thinkingSignature": "s" * 200}, {"type": "text", "text": words}, {"type": "toolCall", "id": f"call_{i}", "name": "read", "arguments": {"path": "/a/b", "limit": i}}],
                        "api": "anthropic-messages", "provider": "anthropic", "model": "claude", "usage": usage(r), "stopReason": "toolUse", "timestamp": i})
        else:
            out.append({"role": "toolResult", "toolCallId": f"call_{i}", "toolName": "read", "content": [{"type": "text", "text": words * 3}], "isError": False, "timestamp": i})
    return [json.dumps(m) for m in out]


def bench_replies() -> dict[str, bytes]:
    """One large reply for each API: 20,000 small pieces of text."""
    piece, count = "01234567890123456789", 20_000
    item = {"type": "message", "id": "m", "role": "assistant", "content": [{"type": "output_text", "text": piece * count}]}
    chat = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "created": 1, "model": "m"}
    events = {
        "openai-completions": [*[chat | {"choices": [{"index": 0, "delta": {"content": piece}, "finish_reason": None}], "usage": None}] * count, chat | {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}, "[DONE]"],
        "openai-responses": [{"type": "response.created", "response": {"id": "r"}}, {"type": "response.output_item.added", "output_index": 0, "item": item | {"content": []}}, *[{"type": "response.output_text.delta", "output_index": 0, "content_index": 0, "item_id": "m", "delta": piece}] * count,
                             {"type": "response.output_item.done", "output_index": 0, "item": item}, {"type": "response.completed", "response": {"id": "r", "status": "completed", "usage": {"input_tokens": 1, "output_tokens": 1}}}],
        "google-generative-ai": [*[{"candidates": [{"content": {"parts": [{"text": piece}], "role": "model"}}]}] * count, {"candidates": [{"finishReason": "STOP"}]}],
        "google-interactions": [{"event_type": "interaction.start"}, {"event_type": "step.start", "index": 0, "step": {"type": "model_output"}}, *[{"event_type": "step.delta", "index": 0, "delta": {"type": "text", "text": piece}}] * count, {"event_type": "step.stop", "index": 0},
                                {"event_type": "interaction.completed", "interaction": {"status": "completed", "id": "i"}}, "[DONE]"],
        "pi-messages": [{"type": "start"}, {"type": "text_start", "contentIndex": 0}, *[{"type": "text_delta", "contentIndex": 0, "delta": piece}] * count, {"type": "text_end", "contentIndex": 0}, {"type": "done", "reason": "stop"}],
    }
    out = {api: "".join(f"data: {e if isinstance(e, str) else json.dumps(e, separators=(',', ':'))}\n\n" for e in rows).encode() for api, rows in events.items()}
    anthropic = [("message_start", {"message": {"id": "m", "model": "m", "usage": {"input_tokens": 1}}}), ("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}), *[("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": piece}})] * count,
                 ("message_delta", {"delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}), ("message_stop", {})]
    out["anthropic-messages"] = "".join(f"event: {kind}\ndata: {json.dumps({'type': kind} | body, separators=(',', ':'))}\n\n" for kind, body in anthropic).encode()
    out["bedrock-converse-stream"] = event("messageStart", {"role": "assistant"}) + event("contentBlockDelta", {"contentBlockIndex": 0, "delta": {"text": piece}}) * count + event("contentBlockStop", {"contentBlockIndex": 0}) + event("messageStop", {"stopReason": "end_turn"})
    return out


def main() -> None:
    folder = Path(sys.argv[1])
    seed, streams, texts = (int(sys.argv[i]) if len(sys.argv) > i else default for i, default in ((2, 1), (3, 1500), (4, 20000)))
    folder.mkdir(parents=True, exist_ok=True)
    r = random.Random(seed)
    (folder / "streams.jsonl").write_text("".join(json.dumps(case) + "\n" for case in stream_cases(r, streams)))
    (folder / "rest.jsonl").write_text("".join(json.dumps(case) + "\n" for case in rest_cases(random.Random(seed + 1), streams)))
    (folder / "bedrock.jsonl").write_text("".join(json.dumps(case) + "\n" for case in bedrock_cases(random.Random(seed + 3), streams)))
    (folder / "sockets.jsonl").write_text("".join(json.dumps(case) + "\n" for case in socket_cases(random.Random(seed + 2), max(streams // 5, 20))))
    ai_cursor_cases.write(folder, random.Random(seed + 5), max(streams // 5, 20))
    ai_signin_cases.write(folder, random.Random(seed + 4))
    (folder / "texts.bin").write_bytes(b"\0".join(text_cases(r, texts)))
    (folder / "patterns.tsv").write_text("\n".join(patterns(r, 1500)))
    for api, body in bench_replies().items():
        (folder / f"bench-{api}.body").write_bytes(body)
    (folder / "messages.jsonl").write_text("\n".join(bench_messages(r)))
    # Homes for the two programs: one with logins and custom providers, and one that is empty.
    for name in ["rust", "blood"]:
        agent = folder / f"home-{name}/.kiss/agent"
        agent.mkdir(parents=True, exist_ok=True)
        (agent / "auth.json").write_text(json.dumps({
            "anthropic": {"type": "oauth", "access": "oauth-token", "refresh": "r", "expires": 4000000000000, "accountId": "a"},
            "groq": {"key": "g"}, "azure-openai-responses": "old", "zai": "z",
            "github-copilot": {"type": "oauth", "access": "c", "refresh": "r", "expires": 4000000000000, "accountId": "", "availableModelIds": ["gpt-6.1-sol", "claude-fable-5"]},
            "snowflake-cortex": {"key": "s", "env": {"SNOWFLAKE_CORTEX_BASE_URL": "https://a.example/api/v2/cortex/"}},
        }))
        (agent / "models.json").write_text(json.dumps({"providers": {
            "zeta": {"baseUrl": "http://z", "api": "openai-completions", "name": "Zeta", "apiKey": "$ZETA_KEY", "compat": {"supportsFinishReason": False},
                     "models": [{"id": "z1"}, {"id": "z/2", "name": "Two", "compat": {"vllmPriority": 3}, "samplingParams": {"top_p": 0.7}, "cost": {"input": 1, "output": 2}}]},
            "anthropic": {"baseUrl": "http://proxy", "api": "anthropic-messages", "headers": {"b": "1"}, "models": [{"id": "claude-opus-5-5", "headers": {"a": "2"}, "promptCache": {"short": 5}}]},
            "codex-lb": {"baseUrl": "http://c", "api": "openai-codex-responses", "authProvider": "zai", "models": [{"id": "gpt-6.1-sol"}]},
        }}))
        (folder / f"home-{name}/.claude.json").write_text(json.dumps({"userID": "ab" * 32, "oauthAccount": {"accountUuid": "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"}}))
        (folder / f"empty-{name}").mkdir(exist_ok=True)


if __name__ == "__main__":
    main()
