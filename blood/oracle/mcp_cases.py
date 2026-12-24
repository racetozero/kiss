"""Runs the cases of the MCP oracle with both programs and compares results and traffic.

    mcp_cases.py RUST_PROGRAM BLOOD_PROGRAM WORK_DIR [NAME...]

A case is a function that gets a `World` and answers its steps. The world starts the servers on
loopback and writes the configuration. Every run has a fresh home directory at the same path, a time
limit, and no other server than these. A NAME runs only the cases that start with it.
"""

import json
import os
import random
import re
import shutil
import subprocess
import sys
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from mcp_server import BLOCKS, REQUESTS, Browser, Http, event, tool_server

SERVER = str(Path(__file__).with_name("mcp_server.py"))
LIMIT = 60
CASES = {}


def case(function):
    CASES[function.__name__] = function
    return function


def tool(action: str, **args) -> dict:
    """A call of the agent tool. `cancel_ms` and `drop_ms` belong to the step, the rest to the tool."""
    own = {k: args.pop(k) for k in ("cancel_ms", "drop_ms") if k in args}
    return {"op": "tool", "args": {"action": action, **args}, **own}


def call(name: str, server: str = "s", **more) -> dict:
    return tool("call", server=server, name=name, **more)


def sleep(ms: int) -> dict:
    return {"op": "sleep", "ms": ms}


def both(*steps) -> dict:
    return {"op": "parallel", "steps": list(steps)}


class World:
    def __init__(self, root: Path) -> None:
        self.root, self.servers, self.running, self.names = root, {}, [], {}
        self.home, self.cwd, self.logs = root / "home", root / "work", root / "logs"
        for path in (self.home / ".kiss/agent", self.cwd, self.logs):
            path.mkdir(parents=True)
        self.env, self.trusted = {}, False
        # Messages of different tasks have no fixed order, and in a race they have no fixed ids.
        self.unordered, self.racing = False, False
        # Whether a server still sees the end of its input, when it is killed after the handshake
        # failed, is a race in the Rust build.
        self.killed = False

    def add(self, name: str, entry: dict) -> dict:
        self.servers[name] = entry
        return entry

    def stdio(self, kind: str = "main", name: str = "s", **more) -> dict:
        return self.add(name, {"command": sys.executable, "args": [SERVER, "stdio", kind, str(self.logs / name)], **more})

    def http(self, handle=None, name: str = "s", path: str = "/mcp", **more) -> Http:
        server = Http(handle or tool_server())
        self.running.append(server)
        self.names[server.port] = name.upper()
        self.add(name, {"url": server.url + path, **more})
        return server

    def browser(self, script) -> Browser:
        server = Browser(script)
        self.running.append(server)
        self.names[server.port] = "BROWSER"
        return server

    def file(self, path: str, content) -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content if isinstance(content, str) else json.dumps(content))

    def traffic(self) -> list[str]:
        lines = []
        for path in sorted(self.logs.iterdir()):
            lines += [f"{path.name}: {line}" for line in path.read_text().splitlines()]
        for server in self.running:
            name = self.names[server.port]
            lines += [f"{name}: {json.dumps(entry, ensure_ascii=False)}" for entry in list(server.log)]
        if self.killed:
            lines = [line for line in lines if not line.endswith(": end")]
        if self.racing:
            lines = [re.sub(r'"(id|progressToken|requestId)": ?\d+', r'"\1": N', line) for line in lines]
        return sorted(lines) if self.unordered or self.racing else lines

    def clean(self, text: str) -> str:
        """Ports and random values get names. So does the column of a value with a wrong type in a token
        reply: serde counts it in another way, and nothing depends on it."""
        if self.names:
            # It covers the URL, so it changes with the port.
            text = re.sub(r'(fingerprint\\?": ?\\?")\w{64}', r"\1HASH", text)
        text = re.sub(r'("sec-websocket-key": )"[^"]+"', r"\1RANDOM", text)
        text = re.sub(r"(invalid type: [^\]]* at line 1 column )\d+", r"\1N", text)
        for port, name in self.names.items():
            text = text.replace(f"127.0.0.1:{port}", f"127.0.0.1:{name}").replace(f"127.0.0.1%3A{port}", f"127.0.0.1%3A{name}")
            text = text.replace(f"localhost:{port}", f"localhost:{name}")
        text = re.sub(r"code_verifier=[\w.~-]{43}(?=&|$|\")", "code_verifier=RANDOM", text)
        return re.sub(r'(token_received_at\\?": ?)\d+', r"\1NOW", text)


# Tool servers as child processes.

EVERY_CALL = ["echo", *BLOCKS, "structured", "failing", "bad", "bad_block", "bad_content", "nothing", "custom", "task", "input", "rpc_error", "changed", "progress", "twice"]


def every_action(extra: list) -> list:
    return [
        {"op": "description"}, {"op": "schema"}, tool("status"), tool("list", server="s"), tool("list"), tool("search", query="CAFÉ"), tool("search", query="echo", server="s"),
        tool("search", query="a"), tool("describe", server="s", name="echo"), tool("describe", server="s", name="Alpha"), tool("describe", server="s", name="none"),
        *[call(name, arguments={"value": "ü\n", "n": 1.5}) for name in EVERY_CALL], *extra,
        tool("resources", server="s"), tool("read_resource", server="s", uri="test://note"), tool("read_resource", server="s", uri="missing"), tool("prompts", server="s"),
        tool("get_prompt", server="s", name="review", arguments={"code": "x"}), tool("get_prompt", server="s", name="review"), {"op": "cached"}, tool("status"),
        {"op": "file", "path": ".kiss/agent/mcp-cache.json"}, {"op": "disconnect", "server": "s"}, {"op": "disconnect", "server": "s"}, tool("status"),
        {"op": "reload"}, tool("status"), tool("search", query="echo"), tool("describe", server="s", name="echo"),
    ]


@case
def stdio_actions(w: World) -> list:
    w.stdio(description="\nRules:\nThe main server\nmore")
    return every_action([call("garbage"), call("echo", arguments=None)])


@case
def stdio_arguments(w: World) -> list:
    # A name that no server has is left out for the other actions: the Rust build panics.
    w.stdio()
    w.add("off", {"command": "true", "disabled": True, "description": "Hidden"})
    return [
        {"op": "tool", "args": args} for args in (
            {}, {"action": ""}, {"action": 5}, {"action": "fly"}, {"action": "search"}, {"action": "search", "query": ""}, {"action": "describe"}, {"action": "describe", "server": "s"},
            {"action": "call"}, {"action": "call", "server": "s"}, {"action": "call", "server": "s", "name": "echo", "arguments": [1]}, {"action": "call", "server": "s", "name": "echo", "arguments": "x"},
            {"action": "get_prompt", "server": "s", "name": "a", "arguments": 5}, {"action": "list", "server": "nope"},
            {"action": "list", "server": "off"}, {"action": "call", "server": "off", "name": "x"}, {"action": "search", "query": "x", "server": "off"}, {"action": "read_resource", "server": "s"}, {"action": "status"},
        )
    ] + [{"op": "disconnect", "server": "nope"}]


@case
def stdio_paged(w: World) -> list:
    w.stdio("paged")
    return [tool("list", server="s"), tool("list")]


@case
def stdio_endless(w: World) -> list:
    w.stdio("endless")
    return [tool("list", server="s")]


@case
def stdio_bad_lists(w: World) -> list:
    w.stdio("bad_list", "a")
    w.stdio("list_error", "b")
    w.stdio("main", "c", includeTools=["beta"])
    w.unordered = True
    return [tool("list"), tool("list", server="a"), tool("list", server="b"), {"op": "cached"}, tool("status")]


@case
def stdio_filters(w: World) -> list:
    w.stdio(includeTools=["echo", "beta"], excludeTools=["beta"])
    return [tool("list", server="s"), call("beta"), call("Alpha"), call("echo"), tool("describe", server="s", name="beta")]


@case
def stdio_child(w: World) -> list:
    """The environment, the directory and the arguments of a child."""
    w.env = {"SECRET_VALUE": "hush-hush", "OTHER": "o"}
    entry = w.stdio(env={"A": "${SECRET_VALUE}", "B": "x${MISSING}y${OTHER}", "C": "$OTHER ${open"}, cwd="~/")
    entry["args"] += ["${SECRET_VALUE}", "~/x"]
    w.add("t", {"command": sys.executable, "args": [SERVER, "stdio", "main", str(w.logs / "t")]})
    return [call("env"), call("env", server="t")]


@case
def stdio_no_program(w: World) -> list:
    w.file("work/plain", "text")
    w.env = {"TOKEN": "s3cr3t-value"}
    w.add("a", {"command": "/nowhere/program"})
    w.add("b", {"command": "no-such-program-here", "args": ["${TOKEN}"]})
    w.add("c", {"command": str(w.cwd / "plain")})
    w.add("d", {"command": "true", "cwd": "/nowhere/dir"})
    # It reads the first message, so that the write cannot fail in one run and work in another.
    w.add("e", {"command": "sh", "args": ["-c", "read line"]})
    w.add("f", {"command": "/nowhere/${TOKEN}"})
    return [tool("list", server=name) for name in "abcdef"] + [tool("list"), tool("status")]


@case
def stdio_handshakes(w: World) -> list:
    for kind in ("old_version", "odd_version", "bad_start", "wrong_id", "dies", "noisy", "refuses", "stateless"):
        w.stdio(kind, kind)
    w.killed = True
    kinds = list(w.servers)
    return [call("echo", server=kind) for kind in kinds] + [tool("status")]


@case
def stdio_protocol(w: World) -> list:
    w.stdio("stateless", "a", protocol="2026-07-28")
    w.stdio("main", "b", protocol="2026-07-28")
    w.stdio("stateless", "c", protocol="auto")
    w.killed = w.unordered = True
    return [tool("list", server="a"), call("echo", server="a"), call("ask", server="a"), tool("list", server="b"), call("echo", server="c"), tool("status")]


@case
def stdio_timeout(w: World) -> list:
    w.stdio(requestTimeoutMs=300)
    w.unordered = True
    return [call("echo"), call("hang"), call("echo"), call("slow"), {"op": "disconnect", "server": "s"}]


@case
def stdio_cancel(w: World) -> list:
    w.stdio()
    w.unordered = True
    return [call("echo"), call("hang", cancel_ms=80), call("echo"), call("hang", drop_ms=80), call("echo")]


# There is no case for a server that never answers the handshake: the Rust build waits for it without
# end, also after a cancel. The tests of `blood/mcp` cover what the Blood build does.


@case
def stdio_slow_start(w: World) -> list:
    w.stdio("slow_start")
    w.racing = True
    return [both(call("echo"), call("echo"), tool("list", server="s")), tool("status")]


@case
def stdio_exit(w: World) -> list:
    w.stdio()
    return [call("echo"), call("exit"), sleep(200), tool("status"), call("echo")]


@case
def stdio_requests(w: World) -> list:
    """Requests of the server to the client."""
    w.stdio()
    w.unordered = True
    return [call("ask"), call("echo")]


@case
def stdio_cache(w: World) -> list:
    w.stdio("cached")
    return [tool("list", server="s"), tool("list", server="s"), call("changed"), tool("list", server="s")]


@case
def stdio_parallel(w: World) -> list:
    w.stdio()
    w.racing = True
    return [call("echo"), both(call("slow", arguments={"n": 1}), call("echo", arguments={"n": 2}), call("slow", arguments={"n": 3}), call("hang", cancel_ms=100)), call("echo")]


# Tool servers over HTTP.


@case
def http_actions(w: World) -> list:
    w.http(description="Over HTTP")
    return every_action([])


@case
def http_sse_actions(w: World) -> list:
    w.http(tool_server(sse=True))
    w.unordered = True
    return every_action([call("ask")])


@case
def http_sessions(w: World) -> list:
    w.http(tool_server(sessions=True))
    w.unordered = True
    return [tool("list", server="s"), call("echo"), call("expire"), call("echo"), {"op": "disconnect", "server": "s"}, call("echo")]


@case
def http_listens(w: World) -> list:
    """The stream of a session carries requests of the server and a change of the tools."""
    w.http(tool_server(kind="cached", sessions=True, stream=[0.15, event(REQUESTS[0]), event({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}), 30]))
    w.unordered = True
    return [tool("list", server="s"), tool("list", server="s"), sleep(400), tool("list", server="s")]


@case
def http_auth(w: World) -> list:
    w.env = {"MY_TOKEN": "from-env", "OTHER": "o"}
    w.http(name="a", bearerToken="plain", headers={"X-One": "1", "x-two": "${OTHER}"})
    w.http(name="b", bearerTokenEnv="MY_TOKEN")
    w.http(name="c", bearerTokenEnv="NOT_SET")
    w.http(name="d", headers={"Mcp-Session-Id": "x"})
    w.http(name="e", headers={"bad name": "x"})
    w.http(name="f", headers={"X-A": "a\nb"})
    w.http(name="g", headers={"Authorization": "Basic abc", "Accept": "x/y", "Content-Type": "a/b"})
    w.http(name="h", auth=False, headers={"X-E": "${NOT_SET}"})
    w.http(name="i", auth={"provider": "radius"})
    w.http(name="j", auth="oauth")
    w.http(name="k", bearerToken="${OTHER}")
    return [call("echo", server=name) for name in "abcdefghijk"]


@case
def http_provider(w: World) -> list:
    """The token of a KISS login. The credentials here are made up."""
    w.file("home/.kiss/agent/auth.json", {"xai": {"type": "api_key", "key": "file-key"}, "openai": {"type": "api_key", "key": "$MADE_UP"}})
    w.env = {"GROQ_API_KEY": "env-key", "MADE_UP": "from-variable"}
    w.http(tool_server(sessions=True), "a", auth={"provider": "xai"})
    w.http(name="b", auth={"provider": "groq"})
    w.http(name="c", auth={"provider": "openai"})
    w.http(name="d", auth={"provider": "no-such"})
    w.http(http_failure("401 Unauthorized", {"WWW-Authenticate": "Bearer"}, ""), "e", auth={"provider": "groq"})
    w.unordered = True
    return [call("echo", server=name) for name in "abcde"] + [{"op": "disconnect", "server": "a"}]


def http_failure(status: str, headers: dict, body, only: str = ""):
    """Every message, or only the call, gets this answer."""
    usual = tool_server()

    def handle(r, s):
        if only and not (r.json and r.json.get("method") == only):
            return usual(r, s)
        return status, headers, body

    return handle


JSON = {"Content-Type": "application/json"}
STREAM = {"Content-Type": "text/event-stream"}
FAILURES = {
    "a500": ("500 Internal Server Error", {}, "oh no"),
    "b404": ("404 Not Found", {}, ""),
    "c401": ("401 Unauthorized", {}, "who"),
    "d401": ("401 Unauthorized", {"WWW-Authenticate": 'Bearer realm="x"'}, ""),
    "e403": ("403 Forbidden", {"WWW-Authenticate": 'Bearer error="insufficient_scope", scope="a b"'}, ""),
    "f403": ("403 Forbidden", {}, "no"),
    "g202": ("202 Accepted", {}, ""),
    "h204": ("204 No Content", {}, ""),
    "i200": ("200 OK", {"Content-Type": "text/html"}, "<p>hi"),
    "j200": ("200 OK", {}, "plain"),
    "k200": ("200 OK", JSON, "{broken"),
    "l200": ("200 OK", STREAM, [b": note\n\n", b"data: broken\n\n"]),
    "m200": ("200 OK", STREAM, []),
    "n400": ("400 Bad Request", JSON, '{"jsonrpc":"2.0","id":0,"error":{"code":-32600,"message":"bad"}}'),
    "o400": ("400 Bad Request", JSON, '{"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"bad"}}'),
    "p307": ("307 Temporary Redirect", {"Location": "/other"}, ""),
    "q200": ("200 OK", JSON, "[]"),
    "r200": ("200 OK", JSON, '{"jsonrpc":"2.0","id":50,"result":{}}'),
    "s429": ("429 Too Many Requests", {"Retry-After": "1"}, "slow down"),
}


@case
def http_start_failures(w: World) -> list:
    for name, answer in FAILURES.items():
        if name != "p307":
            w.http(http_failure(*answer), name)
    w.add("z", {"url": "http://127.0.0.1:9/mcp"})
    return [tool("list", server=name) for name in w.servers] + [tool("status")]


@case
def http_call_failures(w: World) -> list:
    # The notice about a request that timed out goes out beside the next request.
    w.unordered = True
    steps = []
    for name, answer in FAILURES.items():
        # Without a reply these wait for the time limit of the request.
        limit = {"requestTimeoutMs": 700}
        w.http(http_failure(*answer, only="tools/call"), name, **limit)
        if name != "p307":
            steps += [call("echo", server=name), tool("describe", server=name, name="echo")]
    return steps


@case
def http_timeout(w: World) -> list:
    w.http(requestTimeoutMs=300)
    w.unordered = True
    return [call("echo"), call("hang"), call("echo"), sleep(100)]


@case
def http_cancel(w: World) -> list:
    w.http()
    w.unordered = True
    return [call("echo"), call("hang", cancel_ms=100), call("echo"), call("hang", drop_ms=100), call("echo"), sleep(100)]


@case
def http_stateless(w: World) -> list:
    w.http(tool_server("stateless"), "a")
    w.http(tool_server("stateless"), "b", protocol="2026-07-28")
    w.http(tool_server("main"), "c", protocol="2026-07-28")
    steps = [call("echo", server="a"), tool("list", server="b")]
    steps += [call("headed", server="b", arguments=args) for args in ({"region": "eu", "n": 5}, {"region": "zürich"}, {"region": " a "}, {"n": True}, {})]
    return steps + [tool("read_resource", server="b", uri="test://ü"), tool("get_prompt", server="b", name="review"), tool("list", server="c")]


@case
def http_resume(w: World) -> list:
    """A stream that breaks goes on where it was."""
    usual = tool_server(sessions=True)

    def handle(r, s):
        if r.method == "GET":
            if r.headers.get("last-event-id") == "e2":
                return "200 OK", STREAM, [event({"jsonrpc": "2.0", "id": s.state["id"], "result": {"content": [{"type": "text", "text": "late"}]}}, id="e3")]
            return "405 Method Not Allowed", {}, ""
        if r.json and r.json.get("method") == "tools/call" and r.json["params"]["name"] == "resume":
            s.state["id"] = r.json["id"]
            return "200 OK", STREAM, [b"id: e1\nretry: 50\ndata:\n\n", event({"jsonrpc": "2.0", "method": "notifications/message", "params": {"level": "info", "data": 1}}, id="e2"), None]
        return usual(r, s)

    w.http(handle)
    return [call("echo"), call("resume"), call("echo")]


@case
def http_parallel(w: World) -> list:
    w.http()
    w.racing = True
    return [call("echo"), both(*[call("slow", arguments={"n": i}) for i in range(6)], call("echo"), call("hang", cancel_ms=80))]


@case
def http_two_servers(w: World) -> list:
    w.http(name="b")
    w.stdio(name="a")
    w.http(name="c", handle=http_failure("500 Internal Server Error", {}, "x"))
    return [tool("list"), tool("search", query="echo"), {"op": "file", "path": ".kiss/agent/mcp-cache.json"}, tool("status")]


# Sign-in.


def sign_in_server(changes: dict | None = None, resource: dict | None = None, guarded: bool = True, token: dict | None = None, challenge: str | None = None, register=None, well: str = "/.well-known/oauth-authorization-server"):
    """A tool server at `/mcp` with its authorization server at the same origin."""
    usual = tool_server()
    state = {"tokens": 0}

    def handle(r, s):
        base = s.url
        path = r.path.split("?")[0]
        if path == "/.well-known/oauth-protected-resource/mcp" or path == "/own-resource":
            if resource is None:
                return "404 Not Found", {}, ""
            return "200 OK", JSON, json.dumps(resource).replace("{base}", base)
        if path == well or path == "/configured":
            meta = {
                "issuer": base, "authorization_endpoint": f"{base}/authorize?x=1", "token_endpoint": f"{base}/token", "registration_endpoint": f"{base}/register",
                "response_types_supported": ["code"], "code_challenge_methods_supported": ["S256"], "scopes_supported": ["all", "offline_access"],
            } | (changes or {})
            return "200 OK", JSON, json.dumps({k: v for k, v in meta.items() if v is not None}).replace("{base}", base)
        if path == "/register":
            if register:
                return register
            return "201 Created", JSON, json.dumps({"client_id": "made-id", "redirect_uris": r.json["redirect_uris"], "client_name": "x"})
        if path == "/token":
            state["tokens"] += 1
            form = dict(urllib.parse.parse_qsl(r.body.decode()))
            answer = token(state["tokens"], form) if callable(token) else token
            if isinstance(answer, tuple):
                return answer
            return "200 OK", JSON, json.dumps(answer or {"access_token": f"token-{state['tokens']}", "token_type": "Bearer", "expires_in": 3600, "refresh_token": f"refresh-{state['tokens']}", "scope": "a b"})
        if path != "/mcp":
            return "404 Not Found", {}, "not here"
        if guarded and not r.headers.get("authorization", "").startswith("Bearer token-"):
            return "401 Unauthorized", {"WWW-Authenticate": (challenge or 'Bearer resource_metadata="{base}/own-resource", scope="one two"').replace("{base}", base)}, ""
        return usual(r, s)

    return handle


LOGIN = {"op": "login", "server": "s", "callback": "{redirect}?code=c-1&state={state}"}
SECRETS = {"op": "file", "path": ".kiss/agent/mcp-oauth.json"}


@case
def oauth_login(w: World) -> list:
    s = w.http(sign_in_server(), auth="oauth")
    url = f"{s.url}/mcp"
    has = {"op": "has_credentials", "server": "s", "url": url}
    return [
        call("echo"), {"op": "probe", "server": "s"}, has, LOGIN, SECRETS, has, {"op": "has_credentials", "server": "s", "url": "http://127.0.0.1:1/else"}, has, LOGIN, tool("list", server="s"), call("echo"),
        {"op": "logout", "server": "s", "url": url}, {"op": "logout", "server": "s", "url": url}, {"op": "reload"}, call("echo"),
    ]


@case
def oauth_resource(w: World) -> list:
    """The challenge names a document that names the authorization server."""
    w.http(sign_in_server(resource={"resource": "{base}/mcp", "authorization_servers": ["{base}"], "scopes_supported": ["r1"]}), auth="oauth")
    return [{**LOGIN, "probe": True}, LOGIN, {**LOGIN, "challenge": "Bearer scope=\"from challenge\""}, {**LOGIN, "challenge": "Bearer resource_metadata=\"http://10.0.0.1/x\""}, call("echo")]


@case
def oauth_registered(w: World) -> list:
    entry = {"clientId": "my id", "clientSecret": "my:secret", "scope": "read  write", "authorizationParams": {"prompt": "consent now", "a": "ü"}, "redirectUri": "http://localhost:9/cb?x=1", "clientName": "N"}
    w.http(sign_in_server(), oauth=entry)
    w.http(sign_in_server({"token_endpoint_auth_methods_supported": ["client_secret_post"]}), "post", oauth=entry)
    w.http(sign_in_server({"token_endpoint_auth_methods_supported": ["client_secret_post", "client_secret_basic"]}), "basic", oauth=entry)
    w.http(sign_in_server(), "named", oauth={"clientName": "My App", "redirectUri": "http://localhost:9/cb"})
    w.http(sign_in_server(), "reserved", oauth={"clientId": "a", "authorizationParams": {"state": "x"}})
    w.http(sign_in_server(), "secret", oauth={"clientSecret": "only"})
    return [LOGIN | {"callback": "http://localhost:9/cb?code=c&state={state}", "server": name} for name in w.servers] + [SECRETS]


@case
def oauth_callbacks(w: World) -> list:
    s = w.http(sign_in_server(), auth="oauth")
    issuer = urllib.parse.quote(s.url, safe="")
    return [
        LOGIN | {"callback": text} for text in (
            "{redirect}?code=c&state=wrong", "{redirect}?state={state}", "{redirect}?code=c", "{redirect}?error=access_denied&state={state}", "not a url", "", f"{{redirect}}?code=c&state={{state}}&iss={issuer}",
            "{redirect}?code=c&state={state}&iss=http%3A%2F%2Fother.example", "  {redirect}?code=c%20d&state={state}  ",
        )
    ]


@case
def oauth_metadata(w: World) -> list:
    """Metadata that is wrong, short or strange."""
    variants = {
        "issuer": {"issuer": "http://other.example"}, "slash": {"issuer": "{base}/"}, "none": {"issuer": None}, "file": {"authorization_endpoint": "file:///x"}, "bad": {"token_endpoint": "nothing"}, "missing": {"token_endpoint": None},
        "plain": {"code_challenge_methods_supported": ["plain"]}, "silent": {"code_challenge_methods_supported": None, "response_types_supported": None}, "implicit": {"response_types_supported": ["token"]},
        "noreg": {"registration_endpoint": None}, "badreg": {"registration_endpoint": "javascript:1"}, "sends": {"authorization_response_iss_parameter_supported": True}, "typed": {"scopes_supported": "all"},
    }
    for name, changes in variants.items():
        w.http(sign_in_server(changes), name, auth="oauth")
    w.http(sign_in_server({"issuer": None}), "lenient", oauth={"skipIssuerMetadataValidation": True})
    w.http(sign_in_server(well="/none"), "legacy", auth="oauth")
    w.http(sign_in_server(well="/.well-known/openid-configuration"), "openid", auth="oauth")
    return [LOGIN | {"server": name} for name in w.servers]


@case
def oauth_registration(w: World) -> list:
    answers = {
        "refused": ("400 Bad Request", JSON, '{"error":"invalid_redirect_uri"}'), "broken": ("201 Created", JSON, "{oops"), "short": ("201 Created", JSON, '{"client_id":"x"}'), "noid": ("201 Created", JSON, '{"redirect_uris":[]}'),
        "secret": ("201 Created", JSON, '{"client_id":"x","client_secret":"y","redirect_uris":["a"]}'), "blank": ("200 OK", JSON, '{"client_id":"x","client_secret":"","redirect_uris":["a"],"more":1}'),
    }
    for name, answer in answers.items():
        w.http(sign_in_server(register=answer), name, auth="oauth")
    return [LOGIN | {"server": name} for name in w.servers] + [SECRETS]


@case
def oauth_documents(w: World) -> list:
    """Client ID Metadata Documents and configured metadata."""
    url = "https://app.example/client.json"
    takes = {"client_id_metadata_document_supported": True}
    w.http(sign_in_server(takes), "auto", oauth={"clientMetadataUrl": url})
    w.http(sign_in_server(takes), "dcr", oauth={"clientRegistration": "dcr"})
    w.http(sign_in_server(), "refused", oauth={"clientMetadataUrl": url, "clientRegistration": "cimd"})
    w.http(sign_in_server(), "without", oauth={"clientMetadataUrl": url})
    w.http(sign_in_server(takes), "named", oauth={"clientMetadataUrl": url, "clientName": "n"})
    for name, path in (("configured", "/configured"), ("absent", "/absent"), ("wrong", "/mcp")):
        s = w.http(sign_in_server(guarded=False), name, auth="oauth")
        w.servers[name]["oauth"] = {"authServerMetadataUrl": s.url + path}
    return [LOGIN | {"server": name} for name in w.servers] + [SECRETS]


@case
def oauth_tokens(w: World) -> list:
    """Token replies that are errors or have an odd form."""
    replies = {
        "grant": ("400 Bad Request", JSON, '{"error":"invalid_grant","error_description":"used"}'), "uri": ("400 Bad Request", JSON, '{"error":"custom","error_uri":"http://x"}'), "html": ("500 Internal Server Error", {}, "<p>"),
        "blank": ("400 Bad Request", {}, ""), "text": ("200 OK", {"Content-Type": "text/plain"}, "{}"), "broken": ("200 OK", JSON, "{x"), "short": ("200 OK", JSON, '{"token_type":"bearer"}'), "nothing": ("200 OK", JSON, ""),
        "typeless": ("200 OK", {}, '{"access_token":"token-x","token_type":"bearer"}'), "string": ("200 OK", JSON, '{"access_token":"token-x","token_type":"bearer","expires_in":"60"}'), "dpop": ("200 OK", JSON, '{"access_token":"token-x","token_type":"DPoP"}'),
        "extra": ("200 OK", JSON, '{"access_token":"token-x","token_type":"Bearer","id_token":"i","expires_in":60}'),
    }
    for name, answer in replies.items():
        w.http(sign_in_server(token=answer), name, auth="oauth")
    return [LOGIN | {"server": name} for name in w.servers] + [SECRETS] + [call("echo", server=name) for name in ("typeless", "extra")]


def short_lived(count: int, form: dict):
    """Every token ends at once, and the third refresh is refused."""
    if count >= 4:
        return "400 Bad Request", JSON, '{"error":"invalid_grant"}'
    return {"access_token": f"token-{count}", "token_type": "Bearer", "expires_in": 1, **({"refresh_token": "first"} if count == 1 else {})}


@case
def oauth_refresh(w: World) -> list:
    w.http(sign_in_server(token=short_lived), auth="oauth")
    return [LOGIN, sleep(1200), call("echo"), SECRETS, sleep(1200), call("echo"), sleep(1200), call("echo"), tool("status")]


@case
def oauth_stale(w: World) -> list:
    """The server refuses a token before its time is over."""
    usual = sign_in_server()

    def handle(r, s):
        if r.headers.get("authorization") == "Bearer token-1":
            return "401 Unauthorized", {"WWW-Authenticate": "Bearer error=\"invalid_token\""}, ""
        return usual(r, s)

    w.http(handle, auth="oauth")
    return [LOGIN, call("echo"), SECRETS]


@case
def oauth_program(w: World) -> list:
    """The login of a program with its own secret."""
    entry = {"grantType": "client_credentials", "clientId": "id", "clientSecret": "se&cret", "scope": "x y"}
    w.http(sign_in_server(), oauth=entry)
    w.http(sign_in_server({"token_endpoint_auth_methods_supported": ["client_secret_basic"]}), "basic", oauth=entry)
    w.http(sign_in_server({"token_endpoint_auth_methods_supported": ["private_key_jwt"]}), "jwt", oauth=entry)
    w.http(sign_in_server(token=("401 Unauthorized", JSON, '{"error":"invalid_client"}')), "refused", oauth=entry)
    w.http(sign_in_server(token=("200 OK", JSON, "{x")), "broken", oauth=entry)
    w.http(sign_in_server(), "browser", auth="oauth")
    w.http(sign_in_server(resource={"resource": "{base}/mcp", "authorization_servers": ["{base}"]}), "resource", oauth=entry)
    return [{"op": "client_credentials", "server": name} for name in w.servers] + [SECRETS, LOGIN, call("echo"), call("echo", server="basic")]


@case
def oauth_probe(w: World) -> list:
    w.http(sign_in_server(), "wants")
    # With a session the Rust build also opens its stream, and drops it at once. The Blood build does not.
    w.http(tool_server(), "open")
    w.http(tool_server("stateless"), "stateless", protocol="2026-07-28")
    w.http(tool_server("refuses"), "refuses")
    w.http(http_failure("500 Internal Server Error", {}, "x"), "broken")
    w.add("gone", {"url": "http://127.0.0.1:9/mcp"})
    return [{"op": "probe", "server": name} for name in w.servers]


# Configuration.


@case
def config_files(w: World) -> list:
    w.trusted = True
    w.file("home/.config/mcp/mcp.json", {"mcpServers": {"a": {"command": "one", "args": ["x"], "env": {"K": "1"}}, "b": {"url": "http://b/"}}, "other": 1})
    w.file("home/.agents/mcp.json", '{"servers": {"c": {"url": "https://c/", "type": "http"}}}')
    w.file("home/.agents/mcp/mcp.json", '﻿{// note\n"mcpServers": {"a": {"env": {"L": "2"}} /* x */}}')
    w.file("work/.mcp.json", {"mcpServers": {"b": {"disabled": True}, "d": {"command": "d", "env": {"TOKEN": "secret"}, "strange": [1]}}})
    w.file("work/.kiss/mcp.json", {"mcpServers": {"d": {"cwd": "/x"}}})
    w.add("e", {"url": "https://user:pw@e/?key=v", "headers": {"Authorization": "x", "X": "y"}, "oauth": {"clientId": "i", "clientSecret": "s", "more": 1}, "bearerToken": "t"})
    w.add("f", {"url": "https://f/", "auth": {"provider": "anthropic"}})
    show = {"op": "config"}
    user = {"op": "file", "path": ".kiss/agent/mcp.json"}
    return [
        show, {"op": "add", "server": "n", "entry": {"command": "new", "args": ["1"]}}, user, {"op": "add", "server": "bad name", "entry": {"command": "x"}}, {"op": "add", "server": "p", "scope": "project", "entry": {"url": "https://p/"}},
        {"op": "add", "server": "n", "entry": {"command": "again"}}, {"op": "disable", "server": "a", "value": True}, {"op": "disable", "server": "a", "value": False, "scope": "project"}, {"op": "disable", "server": "zz", "value": True},
        {"op": "remove", "server": "n"}, {"op": "remove", "server": "n"}, {"op": "remove", "server": "a", "scope": "project"}, user, show, tool("status"),
    ]


@case
def config_broken(w: World) -> list:
    w.file("home/.agents/mcp.json", "{oops")
    return [{"op": "config"}, tool("status"), {"op": "add", "server": "n", "entry": {"command": "new"}}]


@case
def config_entries(w: World) -> list:
    r = random.Random(7)
    values = [None, True, False, 0, 5, -1, 2.5, "", "x", " ", "auto", "2026-07-28", "oauth", "bearer", "https://h/", "http://h/", "ftp://h/", "nothing", [], ["a"], [1], {}, {"provider": "x"}, {"provider": ""}, {"a": "b"}, {"a": 1}]
    keys = ["description", "command", "args", "env", "cwd", "url", "headers", "auth", "bearerToken", "bearerTokenEnv", "oauth", "lifecycle", "protocol", "idleTimeout", "requestTimeoutMs", "includeTools", "excludeTools", "disabled", "extraKey"]
    inner = ["grantType", "clientId", "clientSecret", "scope", "authorizationParams", "redirectUri", "clientName", "skipIssuerMetadataValidation", "clientRegistration", "clientMetadataUrl", "authServerMetadataUrl", "zz"]
    own = values + ["authorization_code", "client_credentials", "dcr", "cimd", "https://h/c.json", "http://127.0.0.1:1/cb"]
    steps = []
    for i in range(700):
        entry = {"command": "x"} if r.random() < 0.4 else {"url": r.choice(["https://h/", "http://127.0.0.1/", "http://h/"])}
        for key in r.sample(keys, r.randint(0, 3)):
            entry[key] = r.choice(values)
        if r.random() < 0.4:
            entry["oauth"] = {key: r.choice(own) for key in r.sample(inner, r.randint(0, 4))}
        steps.append({"op": "validate", "server": r.choice(["s", "s", "s", "a.b-c_d", "", "ü"]), "entry": entry})
    return steps


@case
def config_texts(w: World) -> list:
    urls = ["https://u:p@h/x?a=b&token=c#f", "https://h/", "nothing", "http://h:80/?", "https://h/?api_key=1&x", "https://ü.example/ä?q=ö", "file:///x?y=z"]
    pairs = [["A=1", "B=x=y", " C =z"], ["A"], ["=1"], [" =1"], ["A=1", "A=2"], []]
    return [{"op": "redact_url", "url": url} for url in urls] + [{"op": "pairs", "values": list(values)} for values in pairs]


# The browser.

PAGE = {"targetId": "t1", "title": "Travel", "url": "https://example.com/travel", "type": "page", "attached": False}


def tools_added(session: str, *names, **more) -> dict:
    return {"method": "WebMCP.toolsAdded", "sessionId": session, "params": {"tools": [{"name": name, "frameId": "f", "description": f"About {name}", "inputSchema": {"type": "object"}, **more} for name in names]}}


def pages(targets: list, refuse: tuple = (), late: list | None = None):
    """A browser with these targets. A command in `refuse` gets an error."""

    def script(m, b):
        if m["method"] == "version":
            return {"webSocketDebuggerUrl": f"ws://127.0.0.1:{b.port}/devtools"}
        done = lambda value: {"id": m["id"], "result": value, **({"sessionId": m["sessionId"]} if "sessionId" in m else {})}
        method, params, session = m["method"], m["params"], m.get("sessionId", "")
        if method in refuse or (method, session) in refuse:
            return [{"id": m["id"], "error": {"code": -32601, "message": f"no {method}"}}]
        if method == "Target.getTargets":
            return [done({"targetInfos": targets})]
        if method == "Target.attachToTarget":
            return [done({"sessionId": "S" + params["targetId"]})]
        if method == "WebMCP.enable":
            # The pause lets both programs count the tools before the setup is over.
            return [tools_added(session, "search", "fail", "cancelled", "odd", "statusless", "hang", "early", "bad name!", outputSchema={"x": 1}, annotations={"r": True}), 0.1, done({}), *(late or [])]
        if method == "WebMCP.invokeTool":
            name = params["toolName"]
            answer = lambda **more: {"method": "WebMCP.toolResponded", "sessionId": session, "params": {"invocationId": "i-" + name, **more}}
            if name == "nameless":
                return [done({})]
            ends = {"search": {"status": "Completed", "output": {"n": 3, "in": params["input"]}}, "fail": {"status": "Error", "errorText": "it broke"}, "cancelled": {"status": "Canceled"}, "odd": {"status": "Strange"}, "statusless": {}}
            if name == "hang":
                return [done({"invocationId": "i-hang"})]
            if name == "early":
                return [answer(status="Completed", output="first"), done({"invocationId": "i-early"})]
            if name == "leave":
                return [done({"invocationId": "i-leave"}), 0.05, None]
            return [done({"invocationId": "i-" + name}), {"method": "WebMCP.toolResponded", "sessionId": "other", "params": {"invocationId": "i-" + name, "status": "Error"}}, answer(**ends.get(name, {"status": "Error"}))]
        return [done({})]

    return script


def web(action: str, name: str = "", origin: str = "https://example.com", **more) -> dict:
    own = {k: more.pop(k) for k in ("cancel_ms", "drop_ms") if k in more}
    return {"op": "web_tool", "args": {"action": action, **({"origin": origin, "name": name} if name else {}), **more}, **own}


@case
def web_calls(w: World) -> list:
    b = w.browser(pages([PAGE, PAGE | {"targetId": "t2", "url": "chrome://settings"}, PAGE | {"targetId": "t3", "type": "worker"}, PAGE | {"targetId": "t4", "attached": True}, {"targetId": "t5"}]))
    steps = [{"op": "web", "cdp": b.port}, {"op": "web_connected"}, web("list"), web("call", "search"), {"op": "web_connect"}, {"op": "web_connected"}, web("list"), web("describe", "search"), web("describe", "none")]
    steps += [web("call", name, arguments={"a": 1}) for name in ("search", "fail", "cancelled", "odd", "statusless", "early")]
    steps += [web("call", "search"), web("call", "search", arguments=5), web("call"), web("fly"), {"op": "web_tool", "args": {}}, web("call", "hang", cancel_ms=100), sleep(100), web("call", "search")]
    return steps + [{"op": "web_disconnect"}, {"op": "web_connected"}, web("list"), {"op": "web_connect"}, {"op": "web_disconnect"}]


@case
def web_events(w: World) -> list:
    """Pages that come, change and go after the setup."""
    created = {"method": "Target.targetCreated", "params": {"targetInfo": PAGE | {"targetId": "n1", "url": "http://localhost:8080/x"}}}
    late = [0.2, created, 0.5, {"method": "Page.frameNavigated", "sessionId": "St1", "params": {"frame": {"parentId": "p"}}}, {"method": "WebMCP.toolsRemoved", "sessionId": "St1", "params": {"tools": [{"name": "search", "frameId": "f"}, {"name": "odd"}]}}]
    late += [0.4, {"method": "Target.detachedFromTarget", "params": {"sessionId": "St1"}}, tools_added("St1", "ghost")]

    def script(m, b):
        out = pages([PAGE], late=late if m.get("sessionId") == "St1" else None)(m, b)
        return out

    b = w.browser(script)
    return [{"op": "web", "cdp": f"ws://127.0.0.1:{b.port}/x?y=1"}, {"op": "web_connect"}, web("list"), sleep(550), web("list"), sleep(400), web("list"), sleep(500), web("list")]


@case
def web_leaves(w: World) -> list:
    b = w.browser(lambda m, b: pages([PAGE])(m, b) if m["method"] != "WebMCP.enable" else [tools_added("St1", "leave", "nameless"), 0.1, {"id": m["id"], "result": {}}])
    steps = [{"op": "web", "cdp": b.port}, {"op": "web_connect"}, web("call", "nameless"), web("call", "leave"), sleep(100), {"op": "web_connected"}, web("list"), web("call", "leave")]
    return steps


@case
def web_policy(w: World) -> list:
    # Pages without an origin of their own would share their tools' names, and the Rust build has no
    # fixed order for those, so there is only one.
    targets = [PAGE, PAGE | {"targetId": "t2", "url": "https://shop.example:8443/a"}, PAGE | {"targetId": "t3", "url": "about:blank"}]
    b = w.browser(pages(targets))
    rules = [{}, {"allowed": ["example.com"]}, {"allowed": ["https://example.com/", "shop.example:8443"]}, {"disallowed": ["EXAMPLE.com", "shop.example"]}, {"allowed": []}, {"allowed": ["http://example.com"]}, {"disallowed": ["https://shop.example:8443", "null"]}]
    steps = []
    for rule in rules:
        steps += [{"op": "web", "cdp": b.port, **rule}, {"op": "web_connect"}, web("list"), {"op": "web_disconnect"}]
    return steps


@case
def web_refusals(w: World) -> list:
    steps = []
    for refuse in (("Target.setDiscoverTargets",), ("Target.getTargets",), ("Target.attachToTarget",), ("Page.enable",), ("WebMCP.enable",), (("WebMCP.enable", "St1"),)):
        b = w.browser(pages([PAGE, PAGE | {"targetId": "t2"}], refuse))
        steps += [{"op": "web", "cdp": b.port}, {"op": "web_connect"}, {"op": "web_connected"}, web("list"), {"op": "web_disconnect"}]
    b = w.browser(pages([PAGE, PAGE | {"targetId": "t2"}]))
    return steps + [{"op": "web", "cdp": b.port}, {"op": "web_connect"}, web("call", "search"), {"op": "web_disconnect"}]


@case
def web_addresses(w: World) -> list:
    steps = []
    for name, answer in {"a404": ("404 Not Found", {}, "x"), "b500": ("500 Internal Server Error", {}, ""), "c": ("200 OK", JSON, "{}"), "d": ("200 OK", JSON, '{"webSocketDebuggerUrl":"ws://10.0.0.1/x"}'), "e": ("200 OK", JSON, '{"webSocketDebuggerUrl":"nothing"}')}.items():
        s = w.http(lambda r, s, answer=answer: answer, name)
        steps += [{"op": "web", "cdp": s.port}, {"op": "web_connect"}]
        if name == "a404":
            steps += [{"op": "web", "cdp": f"ws://127.0.0.1:{s.port}/ws"}, {"op": "web_connect"}]
    for cdp in ("ws://10.0.0.1/", "http://127.0.0.1/", "nothing", 70000, -1, 5.5, True, None, [], "ws://[::1]/x", 9, "ws://127.0.0.1:9/x"):
        steps += [{"op": "web", "cdp": cdp}, {"op": "web_connect"}]
    return steps + [{"op": "web_connect"}]


# The comparison.


def run(program: str, name: str, work: Path) -> tuple[str, list[str], list[str]]:
    # Both programs run at the same path, because results show it.
    root = work / "root" / name
    shutil.rmtree(root, ignore_errors=True)
    w = World(root)
    steps = CASES[name](w)
    w.file("home/.kiss/agent/mcp.json", {"mcpServers": w.servers})
    w.file("case.json", {"cwd": str(w.cwd), "trusted": w.trusted, "steps": steps})
    env = {"HOME": str(w.home), "PATH": "/usr/bin:/bin", "TMPDIR": "/tmp", **w.env}
    if "BLOOD_THREADS" in os.environ:
        env["BLOOD_THREADS"] = os.environ["BLOOD_THREADS"]
    with open(root / "err", "wb") as err:
        child = subprocess.Popen([program, str(root / "case.json")], stdout=subprocess.PIPE, stderr=err, env=env, cwd=w.cwd)
        try:
            out, _ = child.communicate(timeout=LIMIT)
            status = f"exit {child.returncode}"
        except subprocess.TimeoutExpired:
            child.kill()
            out, _ = child.communicate()
            status = f"no end after {LIMIT} s"
    left = subprocess.run(["pgrep", "-f", str(w.logs) + "/"], capture_output=True, text=True).stdout.split()
    for pid in left:
        os.kill(int(pid), 9)
    traffic = w.traffic()
    for server in w.running:
        server.close()
    lines = w.clean(out.decode(errors="replace")).splitlines()
    return f"{status}, {len(left)} servers left", lines, [w.clean(line) for line in traffic]


def compare(rust: str, blood: str, name: str, work: Path) -> tuple[bool, str]:
    sides = {}
    for side, program in (("rust", rust), ("blood", blood)):
        status, lines, traffic = run(program, name, work)
        sides[side] = (status, lines, traffic)
        (work / f"{name}.{side}").write_text("\n".join([status, *lines, "--- traffic", *traffic]) + "\n")
    same = sides["rust"] == sides["blood"]
    _, lines, traffic = sides["rust"]
    if same:
        return True, f"ok   {name}: {len(lines)} results, {len(traffic)} messages"
    return False, f"DIFF {name}"


def main() -> int:
    rust, blood, work = sys.argv[1], sys.argv[2], Path(sys.argv[3]).resolve()
    work.mkdir(parents=True, exist_ok=True)
    names = [name for name in CASES if not sys.argv[4:] or any(name.startswith(start) for start in sys.argv[4:])]
    with ThreadPoolExecutor(6) as pool:
        found = list(pool.map(lambda name: compare(rust, blood, name, work), names))
    for _, text in found:
        print(text)
    good = sum(same for same, _ in found)
    print(f"{good} of {len(found)} cases are equal. The two sides of each are {work}/NAME.rust and NAME.blood")
    return 0 if good == len(found) else 1


if __name__ == "__main__":
    sys.exit(main())
