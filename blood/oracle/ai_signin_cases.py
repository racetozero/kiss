"""The cases for the sign-in flows and for the import of other agents' logins.

A case has a flow, the replies of the server, and what the user or the browser does. No case names a
real server: every flow that a case can reach takes its addresses from the program under test.
"""

import base64
import json
import random
from pathlib import Path


def http(status: str, body, head: str = "") -> list[str]:
    text = body if isinstance(body, str) else json.dumps(body)
    return [f"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n{head}Content-Length: {len(text.encode())}\r\n\r\n{text}"]


def jwt(claims) -> str:
    return "e30." + base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=") + ".sig"


CHATGPT = jwt({"exp": 2000000000, "https://api.openai.com/auth": {"chatgpt_account_id": "acct"}})
OK = "200 OK"
# The key that the logins of the cases have; the normalizer knows it too.
KEY = {"kty": "EC", "crv": "P-256", "x": "2KO3YbUFmhbAyU6SFGKLXg04M9qrFkIUaFpQjTVuYsc", "y": "pP0RfZHPGbCFSAIuMg1KkCFGRe-iVm4dDCcHoTG1Z-c", "d": "WY0nEdwb0G7a84rTBSzr17aXZRwkL_5JZP9KmDfHCGM"}
BAD = ["{", "", "[]", "null", '"text"', "{}", '{"access_token":""}', '{"access_token":5,"refresh_token":"r","expires_in":1}', '{"access_token":"a","refresh_token":"r","expires_in":"9"}']


def refusals(r: random.Random) -> list[str]:
    body = r.choice([{"error": "invalid_grant"}, {"error": "access_denied", "error_description": "No \"entry\""}, {"error": {"code": "odd"}}, {"message": "m"}, {"detail": "d"}, {"error_description": " "}, "oops", "", {"error": "authorization_pending"}])
    return http(r.choice(["400 Bad Request", "401 Unauthorized", "403 Forbidden", "404 Not Found", "418 I'm a teapot", "500 Internal Server Error", "302 Found", "204 No Content"]), body)


def tokens(r: random.Random, access: str = "new-access") -> list[str]:
    """What the token endpoints of most providers answer."""
    if r.random() < 0.25:
        return http(OK, r.choice(BAD))
    if r.random() < 0.2:
        return refusals(r)
    body = {"access_token": access, "refresh_token": "new-refresh", "expires_in": r.choice([3600, 3600, 60, 0, -5, 86400])}
    for key in list(body):
        if r.random() < 0.06:
            body[key] = r.choice([None, "", " ", 3, 1.5])
        elif r.random() < 0.05:
            del body[key]
    if r.random() < 0.5:
        body["scope"] = r.choice(["openid chatgpt.tokens.use.direct", "openid", "chatgpt.tokens.use.direct  x"])
    if r.random() < 0.5:
        body["id_token"] = r.choice(["id", " ", ""])
    return http(OK, body)


def device_start(r: random.Random, quick: bool = False) -> list[str]:
    if not quick and r.random() < 0.3:
        return r.choice([refusals(r), http(OK, r.choice(BAD)), http(OK, {"device_code": "d", "user_code": ""}), http(OK, {"device_code": "d", "user_code": "u", "verification_uri": r.choice(["file:///etc/passwd", "http://a.b/c d", "nope"])})])
    body = {"device_code": "dev", "user_code": "ABCD-EFGH", "verification_uri": "https://example.com/activate", "interval": r.choice([0, 1, 1]), "expires_in": 60}
    if r.random() < 0.4:
        body["verification_uri_complete"] = "https://example.com/activate?user_code=ABCD EFGH"
    return http(OK, body)


def device_polls(r: random.Random, done: list[str]) -> list[list[str]]:
    steps = [http("400 Bad Request", {"error": "authorization_pending"})] * r.choice([0, 0, 1])
    if r.random() < 0.15:
        steps.append(http("400 Bad Request", {"error": "slow_down", "interval": 1}))
    last = r.choice([done, done, done, http("400 Bad Request", {"error": r.choice(["expired_token", "access_denied", "authorization_denied", "odd"])}), refusals(r), http(OK, r.choice(BAD))])
    # A refusal can ask for one more poll.
    return steps + [last, http("400 Bad Request", {"error": "access_denied"})]


def signin_cases(r: random.Random) -> list[dict]:
    cases = []

    def add(flow: str, replies: list, **more) -> None:
        login = {"type": "oauth", "access": "old", "refresh": "old refresh/+", "expires": 0, "accountId": r.choice(["", "acct"])}
        if r.random() < 0.7:
            login["clientId"] = r.choice(["issued", " "])
        if flow.startswith("google") and r.random() < 0.9:
            login["dpopKey"] = KEY if r.random() < 0.85 else r.choice([{**KEY, "d": KEY["x"]}, {**KEY, "x": "!"}, {**KEY, "y": KEY["x"]}])
            if r.random() < 0.5:
                login["dpopNonce"] = "old-nonce"
        if r.random() < 0.3:
            login["availableModelIds"] = ["m"]
        cases.append({"flow": flow, "login": login, "replies": replies} | more)

    for _ in range(14):
        add("anthropic.refresh", [tokens(r)])
        add("codex.refresh", [tokens(r, r.choice([CHATGPT, CHATGPT, "plain"]))])
        add("chatgpt.refresh", [tokens(r)])
        add("meta.refresh", [r.choice([http(OK, {"api_key": "sk"}), http(OK, {"api_key": ""}), http(OK, {"action_url": r.choice(["https://m/x", "file:/x"])}), refusals(r), refusals(r)])])
        add("xai.refresh", [tokens(r)])
        add("radius.refresh", [tokens(r)])
        add("cursor.refresh", [r.choice([http(OK, {"accessToken": jwt({"exp": 2000000000}), "refreshToken": r.choice(["n", "", None])}), http(OK, {"accessToken": "x"}), http(OK, {}), http(OK, ""), refusals(r)])])
        value = r.choice(["https://localhost/callback?code=one&state=$STATE", "one#$STATE", "one", "code=a%20b+c&state=$STATE", " one ", "", "one#wrong", "https://x/?state=$STATE", "code=x&state=no", "?code=%zz&code=2", "a:b", "code=&x", "https://x/?code=1&state="])
        add("anthropic.finish", [tokens(r)], input=value)
        add("openrouter.finish", [r.choice([http(OK, {"key": "sk-or"}), http(OK, {"key": ""}), http(OK, "{"), refusals(r)])], input=value)
    for status, body in [("500 Internal Server Error", {}), ("429 Too Many Requests", {}), ("503 Service Unavailable", "x")]:
        add("kimi.refresh", [http(status, body), http(OK, {"access_token": "k", "refresh_token": "r2", "expires_in": 900})])
    for _ in range(12):
        add("kimi.refresh", [r.choice([tokens(r), http("401 Unauthorized", {}), http("400 Bad Request", {"error": "invalid_grant"}), http("400 Bad Request", {"error": "x"})])])
        add("kimi.device", [device_start(r), *device_polls(r, tokens(r))])
        add("xai.device", [device_start(r), *device_polls(r, tokens(r))])
        add("radius.device", [device_start(r), *device_polls(r, tokens(r))])
        add("meta.device", [device_start(r), *device_polls(r, http(OK, {"access_token": "identity"}))[:-1], r.choice([http(OK, {"api_key": "sk"}), refusals(r)])])
    late = {"device_code": "dev", "user_code": "U", "verification_uri": "https://e/", "expires_in": 1}
    for flow in ["kimi.device", "xai.device", "radius.device", "meta.device"]:
        add(flow, [http(OK, late), http("400 Bad Request", {"error": "authorization_pending"}), http("400 Bad Request", {"error": "authorization_pending"})])

    for _ in range(14):
        start = r.choice([http(OK, {"device_auth_id": "da", "user_code": "UC", "interval": r.choice([0, "0", 0.02, "0.03"])})] * 5 + [http(OK, {"device_auth_id": "da", "user_code": "UC", "interval": r.choice(["x", None, -1])}), http(OK, "{"), http(OK, {}), refusals(r)])
        polls = [http(*r.choice([("403 Forbidden", ""), ("404 Not Found", "{}"), ("400 Bad Request", {"error": {"code": "deviceauth_authorization_pending"}}), ("400 Bad Request", {"error": "deviceauth_authorization_pending"})])) for _ in range(r.randint(0, 3))]
        done = r.choice([http(OK, {"authorization_code": "co de", "code_verifier": "ver"})] * 4 + [http(OK, {}), http(OK, {"authorization_code": "c"}), http("400 Bad Request", {"error": "odd " + "x" * 700}), http("500 Internal Server Error", "down")])
        add("codex.device", [start, *polls, done, tokens(r, r.choice([CHATGPT, CHATGPT, "plain"]))])
    add("codex.device", [http(OK, {"device_auth_id": "da", "user_code": "UC", "interval": 0.3})] + [http("403 Forbidden", "")] * 9, timeout=500)

    good = "$PATH?code=co%20de&state=$STATE&client_id=issued"
    wrong = ["/other?code=1&state=$STATE", "$PATH?code=1&state=bad", "$PATH", "/favicon.ico", "*"]
    for _ in range(9):
        before = [r.choice(wrong) for _ in range(r.randint(0, 2))]
        refused = "$PATH?state=$STATE&error=access_denied&error_description=No+way"
        add("anthropic.browser", [tokens(r)], visits=before + [r.choice([good, good, refused, "$PATH?state=$STATE"])])
        add("codex.browser", [tokens(r, CHATGPT)], visits=before + ["$PATH?code=&state=$STATE"] * r.choice([0, 1]) + [r.choice([good, good, refused])])
        add("chatgpt.browser", [tokens(r)], visits=before + ["$PATH?code=x&state=$STATE&client_id=+"] * r.choice([0, 1]) + [r.choice([good, good, refused])], device=r.choice(["6EAAD9BC-3130-40e6-8d63-e42ec4f121de"] * 4 + ["nope"]))
        discovery = r.choice([http(OK, {"authorizationEndpoint": "https://g.example/auth?x=1"})] * 5 + [http(OK, {}), http(OK, {"authorizationEndpoint": "javascript:1"}), refusals(r)])
        add("radius.browser", [discovery, tokens(r)], visits=before + ["$PATH?state=$STATE"] * r.choice([0, 1]) + [good])
        add("openrouter.browser", [refusals(r)] * (n := r.choice([0, 1])) + [http(OK, {"key": "sk-or"})], visits=before + [good] * (n + 1))
        add("google.browser", [], visits=before + [r.choice([refused, "$PATH?state=$STATE&error=odd", "$PATH?state=$STATE", "$PATH?state=$STATE&error=server_error&error_description=x"])])
        polls = [http("404 Not Found", "")] * r.randint(0, 3) + [http("500 Internal Server Error", "")] * r.randint(0, 3)
        add("cursor.browser", polls + [r.choice([http(OK, {"accessToken": jwt({"exp": 2000000000}), "refreshToken": "r"}), http(OK, {"accessToken": ""}), http(OK, {"accessToken": "a"}), http(OK, "x")])])
    for flow in ["anthropic.browser", "codex.browser", "radius.browser", "openrouter.browser", "google.browser"]:
        add(flow, [http(OK, {"authorizationEndpoint": "https://g.example/auth"})] if flow == "radius.browser" else [], visits=["/other"], timeout=400)
    add("cursor.browser", [http("404 Not Found", ""), [600, *http("404 Not Found", "")]], timeout=300)

    nonce = lambda value: f"DPoP-Nonce: {value}\r\n"
    date = "Date: Mon, 01 Jan 2024 00:00:00 GMT\r\n"
    for _ in range(26):
        steps = []
        for _ in range(r.randint(0, 3)):
            steps.append(r.choice([
                http("400 Bad Request", {"error": "use_dpop_nonce"}, nonce(r.choice(["n1", "n2", "old-nonce"]))), http("401 Unauthorized", {"error": "use_dpop_nonce"}),
                http("400 Bad Request", {"error": "invalid_dpop_proof"}, date), http("400 Bad Request", {"error": "invalid_dpop_proof"}),
            ]))
        last = r.choice([http(OK, {"access_token": "ya29", "expires_in": 3599}), http(OK, {"access_token": "ya29"}, nonce("fresh")), http("400 Bad Request", {"error": "invalid_grant"}), http("401 Unauthorized", {"error": "unauthorized_client"}), http("500 Internal Server Error", "<html>"), http("201 Created", {"access_token": "x"}), http(OK, {})])
        add("google.refresh", steps + [last] * 4)
    quota = "openid https://www.googleapis.com/auth/generative-language.peruserquota"
    client = "1023131902207-qip7ip8p3hl0hi4cptjkv2dkigkt03om.apps.googleusercontent.com"
    for number in range(22):
        claims = {"iss": "https://accounts.google.com", "aud": client, "nonce": "$NONCE", "exp": "$SOON"}
        body = {"access_token": "ya29", "refresh_token": "1//r", "expires_in": 3599, "scope": quota, "id_token": "$IDTOKEN"}
        if number > 4:
            claims |= r.choice([{}, {"iss": "accounts.google.com"}, {"iss": "https://evil"}, {"aud": "x"}, {"nonce": "x"}, {"exp": 5}, {"exp": None}])
            body |= r.choice([{}, {"scope": "openid"}, {"id_token": "x"}, {"id_token": None}, {"refresh_token": None}, {"access_token": 5}])
        url = r.choice(["http://127.0.0.1:1/oauth2callback?state=$STATE&code=the%20code"] * 4 + ["?state=$STATE&code=c", "state=$STATE&code=c", "", "nope", "http://x/?state=$STATE", "http://x/?state=bad&code=1", "http://x/?state=$STATE&error=access_denied", "http://x/?state=$STATE&error=e&error_description=d"])
        text = json.dumps(claims).replace('"$SOON"', "$SOON")
        status = r.choice([OK, OK, OK, OK, "400 Bad Request"])
        add("google.finish", [[f"HTTP/1.1 {status}\r\nConnection: close\r\n\r\n{json.dumps(body)}"]], input=url, claims=text)
    return cases


def external_homes(r: random.Random, folder: Path) -> None:
    """Homes with the credential files of other agents, some of them broken."""
    far = 4000000000000
    entries = lambda kind: {
        "api": r.choice([{"type": "api", "key": "k1"}, {"type": "api_key", "key": " k2 "}, {"type": "api_key", "key": "!cmd"}, {"type": "api", "key": ""}, {"auth_type": "api_key", "access_token": "k3"}, "plain", {"type": "wellknown"}, 5, None]),
        "oauth": r.choice([{"type": "oauth", "access": "a", "refresh": "r", "expires": far}, {"access": "a", "refresh": "r", "expires": far}, {"type": "oauth", "access": CHATGPT, "refresh": "r", "expires": 5}, {"type": "oauth", "access": " ", "refresh": "r", "expires": 5}, {"type": "oauth", "access": "a", "refresh": "r", "expires": "x"},
                           {"type": "oauth", "access": "a", "refresh": "r", "expires": far, "enterpriseUrl": "ghe", "availableModelIds": ["m", 5], "dpopKey": r.choice([KEY, {"kty": "EC"}, 5]), "dpopNonce": "n", "gateway": "https://g"},
                           {"auth_type": "oauth_pkce", "access_token": "a", "refresh_token": "r", "expires_at": r.choice(["2030-01-01T00:00:00Z", "1893456000000", 7, None, "x"])}, {"auth_type": "oauth", "access_token": "a", "refresh_token": "r", "expires_at_ms": 9}]),
    }[kind]
    names = ["anthropic", "claude", "openai", "openai-codex", "openai_codex", "copilot", "gemini", "google", "azure-openai", "togetherai", "together-ai", "moonshot", "kimi", "zhipu", "zhipuai", "hf", "ai-gateway", "openrouter", "groq", "made-up"]
    store = lambda: {r.choice(names): entries(r.choice(["api", "oauth"])) for _ in range(r.randint(0, 6))}
    for number in range(60):
        home = folder / f"{number:03}"
        files = {}
        if r.random() < 0.6:
            tokens_ = {"access_token": r.choice([CHATGPT, "plain", "", jwt({"exp": 5})]), "refresh_token": r.choice(["r", "r", " "]), "account_id": r.choice(["own", None])}
            files[".codex/auth.json"] = r.choice([{"tokens": tokens_}] * 4 + [{}, [], {"tokens": 5}])
        if r.random() < 0.6:
            login = {"accessToken": r.choice(["ca", "ca", ""]), "refreshToken": "cr", "expiresAt": r.choice([far, str(far), "2030-01-01T00:00:00Z", None, "x"])}
            files[".claude/.credentials.json"] = r.choice([{"claudeAiOauth": login}, login, {"claudeAiOauth": {}}])
        for path in [".local/share/opencode/auth.json", ".pi/agent/auth.json", ".openclaw/agent/auth.json", ".openclaw/agents/main/agent/auth.json", ".openclaw/agents/b/agent/auth.json", ".openclaw/credentials/oauth.json"]:
            if r.random() < 0.35:
                files[path] = store()
        for path in [".openclaw/agents/main/agent/auth-profiles.json", ".openclaw/agents/a/agent/auth-profiles.json"]:
            if r.random() < 0.4:
                profiles = {}
                for _ in range(r.randint(0, 5)):
                    name = r.choice(names)
                    entry = entries(r.choice(["api", "oauth"]))
                    if isinstance(entry, dict) and r.random() < 0.7:
                        entry = {"provider": name} | entry
                    profiles[r.choice([name, f"{name}:default", f"{name}:two", f"x:{name}"])] = entry
                files[path] = {"profiles": profiles}
        if r.random() < 0.4:
            files[".hermes/auth.json"] = {"providers": store(), "credential_pool": {name: [value] if r.random() < 0.8 else [] for name, value in store().items()}}
        home.mkdir(parents=True)
        for path, value in files.items():
            target = home / path
            target.parent.mkdir(parents=True, exist_ok=True)
            text = json.dumps(value)
            target.write_text(text if r.random() < 0.93 else text[: len(text) // 2])
            if r.random() < 0.05:
                target.rename(target.with_suffix(".real"))
                target.symlink_to(target.with_suffix(".real"))


def host_cases(r: random.Random) -> list[dict]:
    """Flows whose hosts are fixed. The oracle's own proxy answers for every host."""
    known = ["chat:gpt-6.1-sol", "claude-haiku-4.5", "claude-opus-4.8", "gpt-6.1-sol", "claude-fable-5.1"]
    cases = []

    def models() -> dict:
        rows = []
        for _ in range(r.randint(0, 6)):
            row = {"id": r.choice([*known, "unknown/model x", 5]), "model_picker_enabled": r.choice([True, True, False, None])}
            if r.random() < 0.7:
                row["policy"] = {"state": r.choice(["enabled", "disabled", "unconfigured", "unconfigured"])}
            if r.random() < 0.3:
                row["capabilities"] = {"supports": {"tool_calls": r.choice([True, False, None])}}
            rows.append(row)
        return r.choice([{"data": rows}] * 7 + [{"data": 5}])

    def session() -> list:
        token = {"token": r.choice(["tid=1;proxy-ep=proxy.test;x=1", "tid=2", "tid=2", ""]), "expires_at": r.choice([4000000000, 4000000000, None])}
        first = r.choice([["200 OK", token]] * 6 + [["401 Unauthorized", {}], ["200 OK", "{"]])
        second = r.choice([["200 OK", models()]] * 7 + [["500 Internal Server Error", {}], ["200 OK", "x"]])
        policies = [r.choice([["200 OK", {}], ["200 OK", {}], ["403 Forbidden", {}], ["429 Too Many Requests", {}, r.choice(["Retry-After: 0\r\n", "Retry-After: 0.1\r\n", "Retry-After: 60\r\n"])]]) for _ in range(12)]
        return [first, second, *policies]

    for _ in range(40):
        login = {"type": "oauth", "access": "old", "refresh": "gho", "expires": 0, "accountId": r.choice(["", "", "ghe.test"])}
        cases.append({"flow": "copilot.refresh", "login": login, "replies": session()})
    for _ in range(8):
        start = {"device_code": "dc", "user_code": "UC", "verification_uri": r.choice(["https://github.com/login/device"] * 4 + ["file:/x"]), "interval": 0, "expires_in": 60}
        poll = r.choice([["200 OK", {"access_token": "gho"}]] * 4 + [["200 OK", {"error": "access_denied"}], ["500 Internal Server Error", {}], ["200 OK", "{"]])
        pending = [["200 OK", {"error": "authorization_pending"}]] * r.randint(0, 1)
        cases.append({"flow": "copilot.device", "domain": r.choice(["github.com", "ghe.test"]), "replies": [["200 OK", start], *pending, poll, *session()]})

    def sse(events: list) -> str:
        return "".join(f"data: {event if isinstance(event, str) else json.dumps(event)}\n\n" for event in events)

    item = {"type": "compaction", "encrypted_content": "abc"}
    for number in range(40):
        provider, api, host = r.choice([("openai", "openai-responses", "https://api.openai.com/v1"), ("openai-codex", "openai-codex-responses", "https://chatgpt.com/backend-api")])
        events = [{"type": "response.created", "response": {}}, {"type": "response.output_item.done", "item": item}, {"type": "response.completed", "response": {"usage": {"input_tokens": 90, "input_tokens_details": {"cached_tokens": 40}, "output_tokens": 7}}}]
        change = r.random()
        if change < 0.1:
            events.insert(1, events[1])
        elif change < 0.2:
            del events[r.randint(0, 2)]
        elif change < 0.3:
            events[r.randint(1, 2)] = {"type": "response.failed", "response": {"error": {"code": "x", "message": "no"}}}
        elif change < 0.35:
            events[1] = "{"
        elif change < 0.4:
            events[2] = {"type": "response.completed", "response": {}}
        reply = r.choice([["200 OK", sse(events), "Content-Type: text/event-stream\r\n"]] * 7 + [["400 Bad Request", {"error": {"message": "bad"}}]])
        messages = []
        for turn in range(r.randint(0, 4)):
            messages.append({"role": "user", "content": r.choice(["hi", "x" * 5000, [{"type": "text", "text": "a"}, {"type": "image", "data": "AAEC", "mimeType": "image/png"}]]), "timestamp": 0})
            messages.append({"role": "assistant", "content": [{"type": "text", "text": "said"}, {"type": "toolCall", "id": f"call_{turn}|fc_1", "name": "read", "arguments": {}}], "api": api, "provider": provider, "model": "m", "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}, "stopReason": "toolUse", "timestamp": 0})
            messages.append({"role": "toolResult", "toolCallId": f"call_{turn}|fc_1", "toolName": "read", "content": [{"type": "text", "text": "out"}], "isError": False, "timestamp": 0})
        cases.append({
            "flow": "compact", "system": r.choice([None, "Be exact."]), "messages": messages, "replies": [reply],
            "model": {"id": "gpt-6.1-sol", "name": "G", "api": api, "provider": provider, "baseUrl": r.choice([host, host, "https://elsewhere.test"]) if number > 3 else host, "reasoning": True, "input": ["text", "image"], "contextWindow": 200000, "maxTokens": 1000, "cost": {"input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0}},
            "options": {"credential": r.choice([CHATGPT, CHATGPT, "sk"]), "sessionId": f"s-{number}", "reasoning": r.choice(["off", "high"])} | ({"fastMode": True} if r.random() < 0.3 else {}),
        })
    return cases


def write(folder: Path, r: random.Random) -> None:
    (folder / "hosts.jsonl").write_text("".join(json.dumps(case) + "\n" for case in host_cases(r)))
    (folder / "signin.jsonl").write_text("".join(json.dumps(case) + "\n" for case in signin_cases(r)))
    external_homes(r, folder / "external")
