"""More cases for two builds of the MCP oracle program `rust-mcp`, beside those of `mcp_cases.py`.

    mcp_more_cases.py REFERENCE CANDIDATE WORK_DIR [NAME...]

The candidate is built from this tree, and the reference from the last one with `rmcp`. Random results
and random messages show that both read the same out of what a server says, right or wrong. The other
cases are servers that answer in odd ways. In `expired_at_once` it is a race how many messages the old
session still gets, also between two runs of one program, so its traffic is not compared.
"""

import json
import random
import re
import sys
from pathlib import Path

import mcp_cases as base
from mcp_cases import JSON, LOGIN, SECRETS, STREAM, call, http_failure, sign_in_server, sleep, tool
from mcp_server import event, tool_server

base.CASES.clear()
case = base.case
HERE = str(Path(__file__).parent)


def values(r: random.Random, depth: int = 0):
    """A random JSON value that is often of a type that the protocol knows."""
    simple = [None, True, False, 0, 1, -5, 7, 2.5, -0.5, 0.1, 1e30, 2**63, "", "x", "text", "user", "assistant", "public", "private", "light", "é", "complete", "input_required", "task", "working", "completed"]
    pick = r.random()
    if depth > 3 or pick < 0.6:
        return r.choice(simple)
    if pick < 0.75:
        return [values(r, depth + 1) for _ in range(r.randint(0, 2))]
    return {r.choice(["a", "uri", "name", "text", "type", "x"]): values(r, depth + 1) for _ in range(r.randint(0, 3))}


def annotations(r):
    return some(r, {"audience": lambda: r.choice([["user"], ["user", "assistant"], ["other"], [], "user", None]), "priority": lambda: r.choice([0.1, 0.8, 1, 0, -3, 1e40, 123456.789, None, "x"]), "lastModified": lambda: r.choice(["2026", None, 5]), "zz": lambda: 1})


def some(r, members, need=(), wrong=0.04):
    """An object with some of the members, in a random order. Few of them have a wrong type."""
    names = [name for name in members if name in need and r.random() > 0.02 or r.random() < 0.4]
    r.shuffle(names)
    return {name: values(r) if r.random() < wrong else members[name]() for name in names}


def icons(r):
    return [some(r, {"src": lambda: "s", "mimeType": lambda: "m", "sizes": lambda: ["1x1"], "theme": lambda: r.choice(["light", "dark", "red"])}, ["src"]) for _ in range(r.randint(0, 2))]


def meta(r):
    return r.choice([{}, {"k": 1}, {"io.modelcontextprotocol/subscriptionId": r.choice(["s", 5, 1.5, None])}])


def contents(r):
    return some(r, {"uri": lambda: "a:b", "mimeType": lambda: "text/plain", "text": lambda: "t", "blob": lambda: "AA==", "_meta": lambda: meta(r), "zz": lambda: 1}, ["uri", r.choice(["text", "blob"])])


def block(r):
    members = {"annotations": lambda: annotations(r), "_meta": lambda: meta(r), "zz": lambda: 1}
    kind = r.choice(["text", "image", "audio", "resource", "resource_link", "text", "text", "odd"])
    more, need = {
        "text": ({"text": lambda: "body"}, ["text"]), "image": ({"data": lambda: "AAAA", "mimeType": lambda: "image/png"}, ["data", "mimeType"]), "audio": ({"data": lambda: "AAAA", "mimeType": lambda: "audio/x"}, ["data", "mimeType"]),
        "resource": ({"resource": lambda: contents(r)}, ["resource"]), "resource_link": (resource_members(r), ["uri", "name"]), "odd": ({}, []),
    }[kind]
    return {"type": kind, **some(r, members | more, need)}


def resource_members(r):
    return {"uri": lambda: "u:v", "name": lambda: "n", "title": lambda: "T", "description": lambda: "d", "mimeType": lambda: "m", "size": lambda: r.choice([5, 0, -1, 2.5, 2**40]), "icons": lambda: icons(r), "_meta": lambda: meta(r), "annotations": lambda: annotations(r), "zz": lambda: 1}


def result(r):
    """A random result, near to one of those of the protocol."""
    paging = {"nextCursor": lambda: r.choice([None, None, None, 5]), "ttlMs": lambda: r.choice([0, None, -5, 0.9, "x", 2**70]), "cacheScope": lambda: r.choice(["", "public", "private", "odd", None]), "resultType": lambda: r.choice(["complete", "", "odd", None]), "_meta": lambda: meta(r), "zz": lambda: 1}
    kinds = [
        ({"content": lambda: [block(r) for _ in range(r.randint(0, 3))], "structuredContent": lambda: values(r), "isError": lambda: r.choice([True, False, None]), "resultType": lambda: r.choice(["complete", "", "odd", "task", None]), "_meta": lambda: meta(r), "zz": lambda: 1}, ["content"]),
        ({"tools": lambda: [some(r, {"name": lambda: r.choice(["t", "u"]), "title": lambda: "T", "description": lambda: "d", "inputSchema": lambda: r.choice([{}, {"type": "object"}]), "outputSchema": lambda: {}, "annotations": lambda: some(r, {"title": lambda: "x", "readOnlyHint": lambda: True, "zz": lambda: 1}), "icons": lambda: icons(r), "_meta": lambda: meta(r)}, ["name", "inputSchema"]) for _ in range(r.randint(0, 2))]} | paging, ["tools"]),
        ({"resources": lambda: [some(r, resource_members(r), ["uri", "name"]) for _ in range(r.randint(0, 2))]} | paging, ["resources"]),
        ({"prompts": lambda: [some(r, {"name": lambda: "p", "title": lambda: "T", "description": lambda: "d", "arguments": lambda: [some(r, {"name": lambda: "a", "title": lambda: "t", "description": lambda: "d", "required": lambda: True, "zz": lambda: 1}, ["name"])], "icons": lambda: icons(r), "_meta": lambda: meta(r)}, ["name"]) for _ in range(r.randint(0, 2))]} | paging, ["prompts"]),
        ({"contents": lambda: [contents(r) for _ in range(r.randint(0, 3))], **{k: v for k, v in paging.items() if k != "nextCursor"}}, ["contents"]),
        ({"description": lambda: "d", "messages": lambda: [some(r, {"role": lambda: r.choice(["user", "assistant", "user", "odd"]), "content": lambda: block(r), "zz": lambda: 1}, ["role", "content"]) for _ in range(r.randint(0, 2))], "resultType": lambda: "complete", "_meta": lambda: meta(r)}, ["messages"]),
        ({"resultType": lambda: "input_required", "inputRequests": lambda: r.choice([{}, {"a": {}}, {"a": 1}]), "requestState": lambda: r.choice(["s", None])}, ["resultType"]),
        ({"resultType": lambda: r.choice(["task", "complete"]), "taskId": lambda: "t", "status": lambda: r.choice(["working", "completed", "failed", "cancelled", "input_required", "odd"]), "createdAt": lambda: "a", "lastUpdatedAt": lambda: "b", "ttlMs": lambda: r.choice([5, None]), "result": lambda: {}, "error": lambda: {}}, ["resultType", "taskId", "status", "createdAt", "lastUpdatedAt"]),
        ({"completion": lambda: some(r, {"values": lambda: ["a"], "total": lambda: 1, "hasMore": lambda: True}, ["values"])}, ["completion"]),
        ({"_meta": lambda: meta(r), "action": lambda: "accept", "resultType": lambda: "complete", "skill": lambda: {"uri": "u", "frontmatter": {}, "resources": []}}, []),
    ]
    weights = [6, 3, 3, 3, 3, 3, 1, 1, 1, 1]
    members, need = r.choices(kinds, weights)[0]
    out = some(r, members, need)
    if r.random() < 0.05:
        out |= some(r, r.choice(kinds)[0])
    return out if r.random() > 0.02 else values(r)


FUZZ = """
import json, sys
sys.path.insert(0, %r)
import random, mcp_more_cases as more_cases
seed = int(sys.argv[1])
r = random.Random(seed)
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m or "method" not in m: continue
    if m["method"] == "initialize":
        out = {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}
    else:
        out = more_cases.result(r)
    print(m["method"], json.dumps(out), file=open(sys.argv[2], "a"), flush=True)
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": out}), flush=True)
"""


def fuzz_case(seed: int):
    def run(w):
        code = FUZZ % HERE
        w.add("s", {"command": sys.executable, "args": ["-c", code, str(seed), str(w.logs / "s")]})
        r = random.Random(seed + 1000)
        actions = [lambda: call("x"), lambda: call("x"), lambda: tool("list", server="s"), lambda: tool("resources", server="s"), lambda: tool("prompts", server="s"), lambda: tool("read_resource", server="s", uri="u"), lambda: tool("get_prompt", server="s", name="p")]
        return [r.choice(actions)() for _ in range(400)]

    run.__name__ = f"fuzz_results_{seed}"
    base.CASES[run.__name__] = run


for seed in range(12):
    fuzz_case(seed)


LINES = """
import json, sys
sys.path.insert(0, %r)
import random, mcp_more_cases as more_cases
r = random.Random(int(sys.argv[1]))
log = open(sys.argv[2], "a")
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m or "method" not in m or m.get("method") != "tools/call" and m.get("method") != "initialize":
        log.write(line); log.flush(); continue
    if m["method"] == "initialize":
        out = {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}
    else:
        for _ in range(4): print(more_cases.line(r, m["id"]), flush=True)
        out = {"content": [{"type": "text", "text": "end"}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": out}), flush=True)
"""


def line(r, own):
    methods = ["ping", "roots/list", "sampling/createMessage", "elicitation/create", "tools/list", "made/up", "notifications/message", "notifications/odd", "notifications/progress", "notifications/tools/list_changed", "window/log", "", "initialize", "notifications/cancelled"]
    params = [None, {}, [], 5, {"_meta": {}}, {"_meta": 5}, {"message": "m", "requestedSchema": {"type": "object", "properties": {}}}, {"message": "m", "mode": "url", "url": "http://x", "elicitationId": "e"}, {"messages": [], "maxTokens": 5}, {"level": "info", "data": 1}, {"progressToken": 0, "progress": 1}, {"requestId": 1}]
    members = {"jsonrpc": lambda: r.choice(["2.0"] * 12 + ["1.0", 2, None]), "id": lambda: r.choice([r.randint(1000, 10**9), f"t{r.randint(0, 10**9)}", -r.randint(1, 10**9), 1.5, r.randint(1000, 10**9) + 0.0, None, [], True]), "method": lambda: r.choice(methods + [5]), "params": lambda: r.choice(params), "result": lambda: r.choice([{}, None, 5, {"content": []}]), "error": lambda: r.choice([{"code": -1, "message": "m"}, {"code": "x"}, None, {"code": 2**40, "message": "m"}])}
    chance = {"jsonrpc": 0.97, "id": 0.6, "method": 0.7, "params": 0.6, "result": 0.12, "error": 0.12}
    out = {name: make() for name, make in members.items() if r.random() < chance[name]}
    text = json.dumps(out)
    if r.random() < 0.05:
        text = text[: r.randint(0, len(text))]
    if r.random() < 0.05:
        text = "﻿" + text
    return text


def line_case(seed: int):
    def run(w):
        code = LINES % HERE
        w.add("s", {"command": sys.executable, "args": ["-c", code, str(seed), str(w.logs / "s")]})
        w.unordered = True
        return [call("x") for _ in range(150)] + [sleep(100)]

    run.__name__ = f"fuzz_lines_{seed}"
    base.CASES[run.__name__] = run


for seed in range(8):
    line_case(seed)


@case
def gone_later(w):
    """The server is there for the handshake and one call, and then it is not."""
    usual = tool_server()

    def handle(r, s):
        answer = usual(r, s)
        if r.json and r.json.get("method") == "tools/call" and r.json["params"]["name"] == "last":
            s.server.server_close()
            answer = (answer[0], {**answer[1], "Connection": "close"}, answer[2])
        return answer

    w.http(handle, headers={"Connection": "close"})
    return [call("echo"), call("last"), sleep(50)]


@case
def bad_addresses(w):
    w.env = {"SECRET": "hidden-value"}
    w.add("a", {"url": "${NOT_SET}"})
    w.add("b", {"url": "http://127.0.0.1:9/${SECRET}?k=${SECRET}"})
    w.add("c", {"url": "http://127.0.0.1:9/x", "auth": "oauth"})
    w.add("d", {"url": "${NOT_SET}", "auth": "oauth"})
    w.add("e", {"url": "${NOT_SET}//x"})
    return [call("echo", server=name) for name in w.servers] + [LOGIN | {"server": "c"}, LOGIN | {"server": "d"}, {"op": "probe", "server": "a"}, {"op": "probe", "server": "b"}, tool("status")]


@case
def redirects(w):
    def to(status, where):
        usual = tool_server()

        def handle(r, s):
            if r.path == "/mcp":
                return status, {"Location": where}, ""
            return usual(r, s)

        return handle

    for status in ("301 Moved Permanently", "302 Found", "303 See Other", "307 Temporary Redirect", "308 Permanent Redirect"):
        w.http(to(status, "/other"), "s" + status[:3])
    w.http(to("307 Temporary Redirect", "/mcp"), "loop")
    w.http(to("307 Temporary Redirect", "file:///x"), "file")
    w.unordered = True
    return [call("echo", server=name) for name in w.servers]


BAD_STREAMS = {
    "nocolon": [event({"jsonrpc": "2.0", "method": "notifications/message", "params": {"level": "info", "data": 1}}), b"bad\n\n"], "field": [b"what: 5\n\n"], "twice": [b"id: 1\nid: 2\n\n"], "retry": [b"retry: x\n\n"], "utf8": [b"data: \xff\n\n"],
    "other": [b"event: ping\ndata: {}\n\n"], "comment": [b": hello\n\n"], "half": [b"data: {}"], "array": [b"data: []\n\n"], "cr": [b"data: 1\r\rdata: 2\r\n\r\n"], "none": [None],
}


@case
def bad_streams(w):
    for name, parts in BAD_STREAMS.items():
        w.http(http_failure("200 OK", STREAM, parts, only="tools/call"), name, requestTimeoutMs=1500)
        w.http(http_failure("200 OK", STREAM, [*parts, event({"jsonrpc": "2.0", "id": 1, "result": {"content": []}})], only="tools/call"), name + "ok", requestTimeoutMs=1500)
        w.http(http_failure("200 OK", STREAM, [*parts, event({"jsonrpc": "2.0", "id": 0, "result": {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}})], only="initialize"), name + "start", requestTimeoutMs=1500)
    w.unordered = True
    return [call("echo", server=name) for name in w.servers]


@case
def notices_refused(w):
    """What a server may answer to the notice that ends the handshake."""
    for name, answer in {
        "e500": ("500 Internal Server Error", {}, "x"), "e400": ("400 Bad Request", {}, "x"), "json": ("200 OK", JSON, "{}"), "html": ("200 OK", {"Content-Type": "text/html"}, "x"), "stream": ("200 OK", STREAM, []), "blank": ("200 OK", {}, ""), "e401": ("401 Unauthorized", {"WWW-Authenticate": "Bearer"}, ""), "error": ("400 Bad Request", JSON, '{"jsonrpc":"2.0","error":{"code":-1,"message":"m"}}'),
    }.items():
        w.http(http_failure(*answer, only="notifications/initialized"), name)
    return [call("echo", server=name) for name in w.servers]


@case
def refused_discovery(w):
    for name, answer in {
        "html": ("400 Bad Request", {}, "<p>é"), "own": ("400 Bad Request", JSON, '{"jsonrpc":"2.0","id":"server-error","error":{"code":-32600,"message":"m"}}'), "e404": ("404 Not Found", {}, ""), "e401": ("401 Unauthorized", {}, "who"), "e500": ("500 Internal Server Error", JSON, '{"jsonrpc":"2.0","id":0,"error":{"code":-1,"message":"m"}}'), "json": ("500 Internal Server Error", JSON, "{}"),
        "version": ("400 Bad Request", JSON, '{"jsonrpc":"2.0","id":0,"error":{"code":-32022,"message":"m","data":{"supported":["2026-07-28"]}}}'),
    }.items():
        w.http(http_failure(*answer, only="server/discover"), name, protocol="2026-07-28")
    return [call("echo", server=name) for name in w.servers] + [{"op": "probe", "server": name} for name in w.servers]


@case
def resource_documents(w):
    """What a server says about its sign-in, right and wrong."""
    variants = {
        "root": {"resource": "{base}", "authorization_servers": ["{base}"]}, "slash": {"resource": "{base}/", "authorization_servers": ["{base}/"]}, "other": {"resource": "http://127.0.0.1:1/mcp", "authorization_servers": ["{base}"]}, "path": {"resource": "{base}/mcpx", "authorization_servers": ["{base}"]},
        "deep": {"resource": "{base}/mcp/x", "authorization_servers": ["{base}"]}, "fragment": {"resource": "{base}/mcp#x", "authorization_servers": ["{base}"]}, "odd": {"resource": "nothing", "authorization_servers": ["{base}"]}, "missing": {"authorization_servers": ["{base}"]}, "bare": {"scopes_supported": ["x"]}, "alone": {"resource": "{base}/mcp"},
        "single": {"resource": "{base}/mcp", "authorization_server": " {base} "}, "document": {"resource": "{base}/mcp", "authorization_servers": ["{base}/.well-known/oauth-authorization-server"]}, "private": {"resource": "{base}/mcp", "authorization_servers": ["http://10.0.0.1", "http://169.254.169.254/x", "ftp://x", ""]},
        "second": {"resource": "{base}/mcp", "authorization_servers": ["{base}/tenant", "{base}"]}, "typed": {"resource": 5}, "scopes": {"resource": "{base}/mcp", "authorization_servers": ["{base}"], "scopes_supported": []}, "relative": {"resource": "{base}/mcp", "authorization_servers": ["/"]},
    }
    for name, document in variants.items():
        w.http(sign_in_server(resource=document), name, auth="oauth")
        w.http(sign_in_server(resource=document, challenge="Bearer"), name + "guess", auth="oauth")
    return [LOGIN | {"server": name, "callback": "{redirect}?code=c"} for name in w.servers] + [LOGIN | {"server": "root", "probe": True}, SECRETS]


@case
def challenges(w):
    s = w.http(sign_in_server(resource={"resource": "{base}/mcp", "authorization_servers": ["{base}"], "scopes_supported": ["r"]}), auth="oauth")
    texts = ['Bearer resource_metadata="{b}/own-resource", scope="a b a"', "Bearer Resource_Metadata={b}/own-resource;scope=x", 'Bearer scope="a \\"b\\" c"', "Bearer scope=", 'Bearer resource_metadata="{b}/none", scope="q"', 'Bearer resource_metadata="{b}/own-resource', "Bearer resource_metadata=http://169.254.169.254/x, resource_metadata=/own-resource", "", "Basic", 'Bearer resource_metadata=""', "Bearer resource_metadata=ftp://x/y"]
    return [LOGIN | {"challenge": text.replace("{b}", s.url), "callback": "{redirect}"} for text in texts]


@case
def paths_and_servers(w):
    """Authorization servers below a path, and tool servers at the root or with a query."""
    for name, path, well in (("root", "/", "/.well-known/oauth-authorization-server"), ("query", "/mcp?x=1", "/.well-known/oauth-authorization-server"), ("deep", "/a/b/", "/.well-known/oauth-authorization-server/a/b"), ("suffix", "/a/b", "/a/b/.well-known/openid-configuration"), ("openid", "/a/b", "/.well-known/openid-configuration/a/b")):
        for kind, issuer in (("", "{base}"), ("path", "{base}/a/b"), ("both", "{base}/a/b/")):
            w.http(sign_in_server({"issuer": issuer}, well=well), name + kind, path=path, auth="oauth")
    return [LOGIN | {"server": name} for name in w.servers]


@case
def discovery_answers(w):
    """Odd answers to the search for documents."""

    def odd(status, headers, body, only):
        usual = sign_in_server()

        def handle(r, s):
            if r.path == only:
                return status, {k: v.replace("{base}", s.url) for k, v in headers.items()}, body
            return usual(r, s)

        return handle

    well = "/.well-known/oauth-authorization-server"
    moved = "/.well-known/openid-configuration"
    for name, args in {
        "e500": ("500 Internal Server Error", {}, "", well), "e429": ("429 Too Many Requests", {}, "", well), "near": ("302 Found", {"Location": moved}, "", well), "far": ("302 Found", {"Location": "http://localhost:1/x"}, "", well), "loop": ("302 Found", {"Location": well}, "", well), "noplace": ("302 Found", {}, "", well), "badplace": ("302 Found", {"Location": "http://["}, "", well),
        "text": ("200 OK", {}, "<html>", well), "large": ("200 OK", {}, "x" * (1 << 20 | 1), well), "limit": ("200 OK", {}, " " * (1 << 20), well), "e201": ("201 Created", JSON, "{}", well), "resource500": ("503 Service Unavailable", {}, "", "/.well-known/oauth-protected-resource"),
    }.items():
        w.http(odd(*args), name, auth="oauth")
    return [LOGIN | {"server": name, "callback": "{redirect}"} for name in w.servers]


@case
def registration_redirects(w):
    # The reference names the page that a redirect comes from, which no server needs here.
    clean = w.clean
    w.clean = lambda text: clean(re.sub(r', "referer": "[^"]*"', "", text))
    for name, status in (("a", "302 Found"), ("b", "307 Temporary Redirect"), ("c", "308 Permanent Redirect")):
        usual = sign_in_server()

        def handle(r, s, usual=usual, status=status):
            if r.path == "/register":
                return status, {"Location": "/again"}, ""
            if r.path == "/again" and r.method == "POST":
                r.path = "/register"
            return usual(r, s)

        w.http(handle, name, auth="oauth")
    w.http(sign_in_server({"registration_endpoint": "http://10.0.0.1/r", "issuer": None}), "private", oauth={"skipIssuerMetadataValidation": True})
    w.http(sign_in_server({"registration_endpoint": "http://127.0.0.1:9/r"}), "gone", auth="oauth")
    w.http(sign_in_server({"token_endpoint": "http://127.0.0.1:9/r"}), "token", auth="oauth")
    w.http(sign_in_server({"token_endpoint": "http://10.0.0.1/r"}), "tokenprivate", auth="oauth")
    return [LOGIN | {"server": name} for name in w.servers]


@case
def broken_credentials(w):
    s = w.http(sign_in_server(), auth="oauth")
    url = f"{s.url}/mcp"
    has = {"op": "has_credentials", "server": "s", "url": url}
    good = {"serverUrl": url, "credentials": {"client_id": "x", "token_response": {"access_token": "token-9", "token_type": "Bearer", "zeta": 1, "scope": "a  b"}, "granted_scopes": [], "token_received_at": None, "issuer": s.url}}
    w.file("home/.kiss/agent/mcp-oauth.json", {"servers": {"z": good, "s": good, "a": good | {"credentials": {"client_id": "old"}}}, "other": 1})
    return [has, call("echo"), SECRETS, {"op": "logout", "server": "z", "url": url}, SECRETS, {"op": "logout", "server": "a", "url": "http://else/"}, SECRETS]


@case
def wrong_credentials(w):
    s = w.http(sign_in_server(), auth="oauth")
    w.file("home/.kiss/agent/mcp-oauth.json", {"servers": {"s": {"serverUrl": f"{s.url}/mcp", "credentials": {"token_response": 5}}}})
    return [{"op": "has_credentials", "server": "s", "url": f"{s.url}/mcp"}, call("echo"), LOGIN]


@case
def other_issuer(w):
    """Saved tokens of another authorization server are not used."""
    for name, client in (("made", "made"), ("document", "https://app.example/c.json")):
        s = w.http(sign_in_server(), name, auth="oauth")
        w.saved = getattr(w, "saved", {}) | {name: {"serverUrl": f"{s.url}/mcp", "credentials": {"client_id": client, "token_response": {"access_token": "token-1", "token_type": "bearer"}, "issuer": "http://old.example"}}}
    w.file("home/.kiss/agent/mcp-oauth.json", {"servers": w.saved})
    return [call("echo", server="made"), call("echo", server="document"), SECRETS]


@case
def pages_with_limits(w):
    """Results that the server lets us keep, and a page that fails."""

    def handle(r, s, usual=tool_server()):
        if r.json and r.json.get("method") == "tools/list":
            s.state["n"] = s.state.get("n", 0) + 1
            if s.state["n"] in (2, 4):
                return "500 Internal Server Error", {}, ""
            out = {"tools": [{"name": f"t{s.state['n']}", "inputSchema": {}}], "ttlMs": 600 if s.state["n"] < 5 else 0}
            return "200 OK", JSON, json.dumps({"jsonrpc": "2.0", "id": r.json["id"], "result": out})
        return usual(r, s)

    w.http(handle)
    listed = tool("list", server="s")
    return [listed, listed, sleep(900), listed, listed, sleep(900), listed, listed, listed]


@case
def header_tools(w):
    """Tools whose annotations are right or wrong, and what goes into the headers."""
    good = [{"name": "good", "inputSchema": {"type": "object", "properties": {"a": {"type": "string", "x-mcp-header": "A"}, "o": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N-1"}}}, "b": {"type": "boolean", "x-mcp-header": "B"}}}}]
    bad = [{"name": f"bad{i}", "inputSchema": schema} for i, schema in enumerate([{"x-mcp-header": "a"}, {"properties": {"a": {"type": "number", "x-mcp-header": "a"}}}, {"properties": {"a": {"type": "string", "x-mcp-header": ""}}}, {"properties": {"a": {"type": "string", "x-mcp-header": 5}}}, {"properties": {"a": {"type": "string", "x-mcp-header": "a b"}}}, {"items": {"properties": {"a": {"type": "string", "x-mcp-header": "a"}}}}, {"properties": {"a": {"type": "string", "x-mcp-header": "a"}, "b": {"type": "string", "x-mcp-header": "A"}}}, {"$defs": {"x": {"x-mcp-header": "a"}}}])]
    fine = [{"name": "fine", "inputSchema": {"default": {"x-mcp-header": "a"}, "enum": [{"x-mcp-header": 1}]}}]
    usual = tool_server("stateless")

    def handle(r, s):
        if r.json and r.json.get("method") == "tools/list":
            return "200 OK", JSON, json.dumps({"jsonrpc": "2.0", "id": r.json["id"], "result": {"tools": good + bad + fine}})
        return usual(r, s)

    w.http(handle, protocol="2026-07-28")
    args = [{"a": "x", "o": {"n": 5}, "b": True}, {"a": "", "b": None}, {"a": " x"}, {"a": "x\t"}, {"a": "a\tb"}, {"a": "=?base64?eA==?="}, {"a": "\x7f"}, {"o": 5}, {"a": ["x"]}, {"a": 1.5, "o": {"n": 10**20}}]
    return [tool("list", server="s")] + [call("good", arguments=a) for a in args] + [call("ünknown"), tool("get_prompt", server="s", name=" p "), tool("read_resource", server="s", uri="test://x y")]


@case
def many_at_once(w):
    w.http(tool_server(sessions=True))
    w.racing = True
    return [call("echo"), base.both(*[call("slow", arguments={"n": i}) for i in range(40)]), call("echo")]


@case
def expired_at_once(w):
    """Many calls are under way when the session ends."""
    w.http(tool_server(sessions=True))
    w.racing = True
    w.traffic = lambda: []
    return [call("echo"), base.both(call("expire"), *[call("echo", arguments={"n": i}) for i in range(6)]), call("echo")]


@case
def large_answers(w):
    big = "x" * (3 << 20)

    def handle(r, s, usual=tool_server()):
        if r.json and r.json.get("method") == "tools/call":
            name = r.json["params"]["name"]
            body = {"jsonrpc": "2.0", "id": r.json["id"], "result": {"content": [{"type": "text", "text": big}]}}
            if name == "stream":
                return "200 OK", STREAM, [event(body)]
            if name == "json":
                return "200 OK", JSON, json.dumps(body)
            if name == "huge":
                return "200 OK", JSON, " " * (16 << 20) + "x"
            if name == "page":
                return "400 Bad Request", {}, "é" * 70_000
            if name == "broken":
                return "200 OK", JSON, "é" * 300
        return usual(r, s)

    w.http(handle)
    return [call(name) for name in ("json", "stream", "huge", "page", "broken", "echo")]


@case
def long_lines(w):
    code = """
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    print(line.strip(), file=open(sys.argv[1], "a"), flush=True)
    if "id" not in m or "method" not in m: continue
    if m["method"] == "initialize":
        out = {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}
    else:
        name = m["params"]["name"]
        long = "x" * (17 << 20)
        if name == "request": print('{"jsonrpc":"2.0","id":77,"method":"ping","params":{"x":"' + long + '"}}')
        if name == "tail": print('{"params":{"x":"' + long + '"},"jsonrpc":"2.0","id":78,"method":"ping"}')
        if name == "notice": print('{"jsonrpc":"2.0","method":"notifications/message","params":{"x":"' + long + '"}}')
        out = {"content": [{"type": "text", "text": "y" * (5 << 20) if name == "big" else name}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": out}), flush=True)
"""
    w.add("s", {"command": sys.executable, "args": ["-c", code, str(w.logs / "s")]})
    w.unordered = True
    return [call(name) for name in ("echo", "request", "tail", "notice", "big", "echo")] + [sleep(100)]


if __name__ == "__main__":
    sys.exit(base.main())
