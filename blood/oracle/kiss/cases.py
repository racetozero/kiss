"""The cases of `run.py`: command lines, the files and variables they start with, and the servers."""

import base64
import json
import random
from pathlib import Path
from typing import Callable, Iterator, NamedTuple

HOSTS = [
    "api.github.com", "github.com", "raw.githubusercontent.com", "auth.openai.com", "chatgpt.com", "api.openai.com", "claude.ai", "platform.claude.com",
    "api.anthropic.com", "openrouter.ai", "api2.cursor.sh", "cursor.com", "auth.kimi.com", "auth.meta.com", "api.meta.ai", "auth.x.ai", "accounts.x.ai",
    "radius.pi.dev", "company.ghe.com", "api.company.ghe.com", "copilot-api.company.ghe.com", "api.individual.githubcopilot.com", "oauth2.googleapis.com", "accounts.google.com",
    "mcp.example.com",
]
# The port of the local server; `run.py` sets it before it asks for the cases.
PORT = 0
Routes = Callable[[str, str, str, bytes, int], "tuple | None"]


class Reply(NamedTuple):
    status: int
    body: bytes
    headers: dict[str, str]


class Case(NamedTuple):
    name: str
    args: list[str]
    setup: Callable[[Path, Path], None] = lambda home, work: None
    env: dict[str, str] = {}
    stdin: bytes = b""
    # Prompts and answers on a terminal; None is a run with pipes.
    talk: list[tuple[str, bytes]] | None = None
    routes: Routes | None = None
    # What only this case has to make equal.
    normal: list[tuple[str, str]] = []
    unordered: bool = False
    lost_directory: bool = False
    waits_for_calls: bool = False


def js(value: object, status: int = 200, **headers: str) -> Reply:
    return Reply(status, json.dumps(value).encode(), {"content-type": "application/json", **headers})


def files(tree: dict[str, object]) -> Callable[[Path, Path], None]:
    """Writes `work/...` below the working directory and everything else below the home."""

    def setup(home: Path, work: Path) -> None:
        for name, content in tree.items():
            path = work / name[5:] if name.startswith("work/") else home / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                path.write_bytes(content)
            else:
                path.write_text(content if isinstance(content, str) else json.dumps(content))

    return setup


def token(claims: dict) -> str:
    def part(value: dict) -> str:
        return base64.urlsafe_b64encode(json.dumps(value).encode()).decode().rstrip("=")

    return f"{part({'alg': 'none'})}.{part(claims)}.sig"


AUTH = ".kiss/agent/auth.json"
MODELS = ".kiss/agent/models.json"
OAUTH = {"type": "oauth", "access": "access-1", "refresh": "refresh-1", "expires": 4102444800000}
ACCOUNT = token({"https://api.openai.com/auth": {"chatgpt_account_id": "account-1"}, "exp": 4102444800})
PROVIDERS = "anthropic openai openai-codex google groq xai azure openrouter mistral amazon-bedrock github-copilot radius nobody azure-openai-responses".split()
LOCAL = {"providers": {"local": {"baseUrl": "http://127.0.0.1:8000/v1", "api": "openai-completions", "apiKey": "$LOCAL_KEY", "models": [{"id": "small", "name": "Small One", "contextWindow": 32000}, {"id": "org/big"}]}}}


def provider_cases() -> Iterator[Case]:
    add = ["provider", "add", "local", "--base-url", "http://127.0.0.1:8000/v1", "--api", "chat-completions", "--model", "small"]
    yield Case("provider list empty", ["provider", "list"])
    yield Case("provider list empty json", ["provider", "list", "--json"])
    yield Case("provider list", ["provider", "list"], files({MODELS: LOCAL}))
    yield Case("provider list json", ["provider", "list", "--json"], files({MODELS: LOCAL}))
    yield Case("provider add", add)
    yield Case("provider add keeps others", add[:2] + ["second"] + add[3:], files({MODELS: LOCAL}))
    yield Case("provider add all options", add + ["--name", "Local Server", "--model-name", "Small", "--api-key-env", "LOCAL_KEY", "--header", "X-B= two =2", "--header", " X-A =one", "--reasoning", "--context-window", "9000", "--max-tokens", "100"])
    yield Case("provider add auth provider", add[:-3] + ["codex", "--model", "m", "--auth-provider", "openai-codex"])
    yield Case("provider add no auth", add + ["--no-auth"])
    yield Case("provider add file", add, env={"KISS_MODELS_FILE": "{WORK}/deep/models.json"})
    yield Case("provider remove", ["provider", "remove", "local"], files({MODELS: LOCAL}))
    yield Case("provider remove unknown", ["provider", "remove", "other"], files({MODELS: LOCAL}))
    yield Case("provider remove nothing", ["provider", "remove", "other"])
    for name, extra in {
        "bad header": ["--header", "broken"], "empty header": ["--header", "=x"], "line break": ["--header", "a=b\nc"], "bad url": ["--base-url", "nonsense"],
        "ftp": ["--base-url", "ftp://x/"], "bad variable": ["--api-key-env", "1 X"], "two sources": ["--api-key-env", "A", "--auth-provider", "b"],
        "no auth and key": ["--no-auth", "--api-key-env", "A"], "zero context": ["--context-window", "0"], "bad model": ["--model", ""],
    }.items():
        line = list(add)
        if extra[0] in line:
            line[line.index(extra[0]) + 1] = extra[1]
            extra = []
        yield Case(f"provider add {name}", line + extra)
    yield Case("provider add bad id", ["provider", "add", "a b"] + add[3:])
    for name, text in {"broken": "{", "list": "[]", "no object": '{"providers": 3}', "empty": ""}.items():
        for command in (["provider", "list"], add, ["provider", "remove", "local"], ["--list-models"], ["doctor", "--summary"]):
            # The place of a wrong value, and what serde says about a list for a struct, are missing in Blood.
            places = [(r" at line \d+ column \d+", ""), (r"invalid length 0, expected struct CatalogFile with 1 element", "missing field `providers`")]
            yield Case(f"models.json {name}: {command[0]} {command[-1]}", command, files({MODELS: text}), unordered=True, normal=places)


def login_cases() -> Iterator[Case]:
    saved = files({AUTH: {"openai": {"type": "api_key", "key": "old"}, "anthropic": OAUTH}})
    for provider in PROVIDERS:
        yield Case(f"login key {provider}", ["login", provider, "--api-key", " key-1 "], saved)
        yield Case(f"logout {provider}", ["logout", provider], saved)
        yield Case(f"auth {provider}", ["auth", provider], saved)
    yield Case("login without a home", ["login", "groq", "--api-key", "k"], env={"HOME": "{UNSET}"}, normal=[(r"(?s).*", "")])
    yield Case("login empty key", ["login", "groq", "--api-key", " "])
    yield Case("login base url", ["login", "groq", "--api-key", "k", "--base-url", "https://x"])
    yield Case("login entra other", ["login", "groq", "--entra-id"])
    yield Case("login entra", ["login", "azure", "--entra-id"])
    yield Case("auth after entra", ["auth", "azure"], files({AUTH: {"azure": {"type": "api_key", "key": "azure-entra-id"}}}))
    for provider in ("databricks-unity-gateway", "snowflake-cortex"):
        yield Case(f"login {provider}", ["login", provider, "--api-key", "k", "--base-url", "https://acme.example.com/x/"])
        yield Case(f"login {provider} no url", ["login", provider, "--api-key", "k"])
        yield Case(f"login {provider} bad url", ["login", provider, "--api-key", "k", "--base-url", "acme"])
        yield Case(f"login {provider} terminal", ["login", provider], talk=[("API key", b"secret\r"), ("URL: ", b"https://acme.example.com\r")])
    yield Case("login broken file", ["login", "groq", "--api-key", "k"], files({AUTH: "{"}))
    yield Case("logout broken file", ["logout", "groq"], files({AUTH: "{"}))
    yield Case("auth broken file", ["auth"], files({AUTH: "{"}))
    yield Case("login pool", ["login", "groq", "--api-key", "two", "--add-account"], files({AUTH: {"groq": {"type": "api_key", "key": "one"}}}))
    yield Case("login pool label", ["login", "groq", "--api-key", "two", "--add-account", "--account-label", "work"], files({AUTH: {"groq": {"type": "api_key", "key": "one"}}}))
    yield Case("login pool again", ["login", "groq", "--api-key", "one", "--add-account"], files({AUTH: {"groq": {"type": "api_key", "key": "one"}}}))
    yield Case("login pool first", ["login", "groq", "--api-key", "one", "--add-account"])
    yield Case("login pool failure", ["login", "groq", "--api-key", " ", "--add-account"], files({AUTH: {"groq": {"type": "api_key", "key": "one"}}}))
    yield Case("login prompt", ["login", "groq"], talk=[("API key for groq: ", b" typed-key \r")])
    yield Case("login prompt edits", ["login", "groq"], talk=[("API key for groq: ", b"wrong\x15one two\x17three\x1b[Dx\x7f\xc3\xa9\x01\r")])
    yield Case("login prompt empty", ["login", "groq"], talk=[("API key for groq: ", b"\r")])
    yield Case("login prompt closed", ["login", "groq"], talk=[("API key for groq: ", b"\x04")])
    yield Case("login prompt interrupted", ["login", "groq"], talk=[("API key for groq: ", b"abc\x03")])
    yield Case("login no terminal", ["login", "groq"])


def auth_cases() -> Iterator[Case]:
    everything = {
        ".codex/auth.json": {"tokens": {"access_token": ACCOUNT, "refresh_token": "r", "account_id": "account-1"}},
        ".claude/.credentials.json": {"claudeAiOauth": {"accessToken": "a", "refreshToken": "r", "expiresAt": 4102444800000}},
        ".local/share/opencode/auth.json": {"groq": {"type": "api", "key": "g"}, "xai": {"type": "api", "key": "x"}, "anthropic": {"type": "api", "key": "a"}},
        ".pi/agent/auth.json": {"mistral": {"type": "api_key", "key": "m"}, "xai": {"type": "api_key", "key": "y"}},
    }
    yield Case("auth all", ["auth"])
    yield Case("auth all with variables", ["auth"], env={"OPENAI_API_KEY": "k", "ANTHROPIC_API_KEY": "k", "ANTHROPIC_AUTH_TOKEN": "", "GEMINI_API_KEY": "g", "AWS_BEARER_TOKEN_BEDROCK": "b"})
    yield Case("auth all external", ["auth"], files(everything))
    yield Case("auth import nothing", ["auth", "import"])
    yield Case("auth import nothing for one", ["auth", "import", "groq"])
    yield Case("auth import needs yes", ["auth", "import"], files(everything))
    yield Case("auth import yes", ["auth", "import", "--yes"], files(everything))
    yield Case("auth import one", ["auth", "import", "xai", "-y"], files(everything))
    yield Case("auth import asks", ["auth", "import"], files(everything), talk=[("[y/N] ", b"Yes\r")])
    yield Case("auth import refused", ["auth", "import"], files(everything), talk=[("[y/N] ", b"\r")])
    yield Case("auth login alias", ["auth", "login", "groq", "--api-key", "k"])
    yield Case("auth logout alias", ["auth", "logout", "groq"], files({AUTH: {"groq": "plain"}}))


def catalog_cases() -> Iterator[Case]:
    keys = {"OPENAI_API_KEY": "k", "ANTHROPIC_API_KEY": "k", "OPENROUTER_API_KEY": "k", "LOCAL_KEY": "k"}
    yield Case("models none", ["--list-models"])
    yield Case("models all", ["--list-models"], env=keys)
    for text in ("opus", "OPENAI/", "small", "İ", "nothing like this", "/"):
        yield Case(f"models {text}", ["--list-models", text], files({MODELS: LOCAL}), env=keys)
    logins = {name: {"type": "api_key", "key": "k"} for name in PROVIDERS}
    yield Case("models saved keys", ["--list-models"], files({AUTH: logins, MODELS: LOCAL}))
    yield Case("models copilot subset", ["--list-models"], files({AUTH: {"github-copilot": OAUTH | {"availableModelIds": ["gpt-6.1-sol", "claude-sonnet-4.5"]}}}))
    yield Case("models file", ["--list-models"], files({"work/models.json": LOCAL}), env={"KISS_MODELS_FILE": "{WORK}/models.json"})
    radius = {"baseUrl": "https://radius.pi.dev/v1", "models": [{"id": "fast", "name": "Fast", "api": "pi-messages", "reasoning": True, "input": ["text"], "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}, "contextWindow": 128000, "maxTokens": 8000}]}
    yield Case("models radius", ["--list-models", "radius"], env={"RADIUS_API_KEY": "k"}, routes=lambda method, host, path, body, n: js(radius))
    yield Case("models radius refused", ["--list-models", "radius"], env={"RADIUS_API_KEY": "k"}, routes=lambda method, host, path, body, n: Reply(500, b"broken", {}))
    yield Case("models radius bad", ["--list-models", "radius"], env={"RADIUS_API_KEY": "k"}, routes=lambda method, host, path, body, n: js({"baseUrl": 3}), normal=[(r"(parse Radius gateway config): .*", r"\1")])


def doctor_cases() -> Iterator[Case]:
    keys = {"OPENAI_API_KEY": "k", "DATABRICKS_HOST": "https://dbc.example.com", "GOOGLE_CLOUD_LOCATION": "europe-west1", "AZURE_OPENAI_BASE_URL": "https://me.openai.azure.com", "RADIUS_GATEWAY": "https://user:pw@gw.example.com:8443/a?b#c", "KIMI_OAUTH_HOST": "nonsense"}

    def some(method: str, host: str, path: str, body: bytes, n: int) -> Reply:
        return Reply(401 if "openai" in host else 204, b"", {}) if host != "claude.ai" else Reply(302, b"", {"location": "https://claude.ai/login"} if path != "/login" else {})

    for summary in ([], ["--summary"]):
        yield Case(f"doctor {summary}", ["doctor", *summary], routes=some, unordered=True)
        yield Case(f"doctor variables {summary}", ["doctor", *summary], files({MODELS: LOCAL, AUTH: {"groq": {"type": "api_key", "key": "k"}}}), env=keys, routes=some, unordered=True)
        yield Case(f"doctor refused {summary}", ["doctor", *summary], env={"HTTPS_PROXY": "http://127.0.0.1:9"}, unordered=True)
        yield Case(f"doctor terminal {summary}", ["doctor", *summary], talk=[], routes=some, unordered=True)
        yield Case(f"doctor terminal plain {summary}", ["doctor", *summary], talk=[], env={"NO_COLOR": ""}, routes=some, unordered=True)


def root_cases() -> Iterator[Case]:
    """Where the trusted certificates come from. `{TOP}/roots` has the one of the local proxy."""
    radius = {"baseUrl": "https://radius.pi.dev/v1", "models": [{"id": "fast", "name": "Fast", "api": "pi-messages", "contextWindow": 128000, "maxTokens": 8000, "input": ["text"], "reasoning": False, "cost": {"input": 1, "output": 2, "cacheRead": 0, "cacheWrite": 0}}]}
    places = {
        "one directory": {"SSL_CERT_FILE": "{UNSET}", "SSL_CERT_DIR": "{TOP}/roots"},
        "two directories": {"SSL_CERT_FILE": "{UNSET}", "SSL_CERT_DIR": "{WORK}/none:{TOP}/roots:"},
        "file and directory": {"SSL_CERT_FILE": "{WORK}/none.pem", "SSL_CERT_DIR": "{TOP}/roots"},
        "file with text": {"SSL_CERT_FILE": "{TOP}/roots/company.txt"},
        # Then only the roots of Mozilla are left, and those do not know the proxy.
        "missing file": {"SSL_CERT_FILE": "{WORK}/none.pem"},
        "empty file": {"SSL_CERT_FILE": "{WORK}/empty.pem"},
        "broken file": {"SSL_CERT_FILE": "{TOP}/roots/broken.pem"},
        "system": {"SSL_CERT_FILE": "{UNSET}"},
        "empty names": {"SSL_CERT_FILE": "{UNSET}", "SSL_CERT_DIR": ""},
    }
    for name, env in places.items():
        # The reason of a refused certificate is in the words of curl.
        yield Case(f"roots: {name}", ["--list-models", "radius"], files({"work/empty.pem": ""}), env=env | {"RADIUS_API_KEY": "k"}, routes=lambda method, host, path, body, n: js(radius), normal=[(r"(for url \([^)]*\)).*", r"\1")])


INSTALLER = b"""#!/bin/sh
set -eu
[ "${KISS_TARGET-unset}" = unset ]
printf '#!/bin/sh\\necho new kiss %s %s %s\\n' "$KISS_VERSION" "$KISS_REPOSITORY" "$KISS_RELEASES_URL" >"$KISS_INSTALL_DIR/kiss"
/bin/chmod 0755 "$KISS_INSTALL_DIR/kiss"
"""


def update_cases() -> Iterator[Case]:
    def release(tag: object, script: Reply = Reply(200, INSTALLER, {})) -> Routes:
        def routes(method: str, host: str, path: str, body: bytes, n: int) -> Reply:
            if host == "api.github.com":
                return tag if isinstance(tag, Reply) else js({"tag_name": tag, "other": [1]})
            return script

        return routes

    yield Case("update current", ["update"], routes=release("v0.0.51"))
    yield Case("update older", ["update"], routes=release("v0.0.50"))
    yield Case("update preview", ["update"], routes=release("v0.0.51-rc.1"))
    yield Case("update newer", ["update"], routes=release("v0.0.52"), env={"KISS_TARGET": "x"})
    yield Case("update without v", ["update"], routes=release("1.0.0+build.7"))
    for tag in ("release-1", "v1", "v01.2.3", "", "vv1.2.3", "v1.2.3-", "v1.2.3 "):
        yield Case(f"update tag {tag!r}", ["update"], routes=release(tag))
    yield Case("update no tag", ["update"], routes=release(js({"name": "x"})))
    yield Case("update number tag", ["update"], routes=release(js({"tag_name": 5})))
    yield Case("update list", ["update"], routes=release(js([])))
    yield Case("update no json", ["update"], routes=release(Reply(200, b"<html>", {})))
    yield Case("update forbidden", ["update"], routes=release(js({"message": "rate limit"}, 403)))
    yield Case("update server error", ["update"], routes=release(Reply(503, b"", {})))
    yield Case("update no installer", ["update"], routes=release("v9.0.0", Reply(404, b"", {})))
    yield Case("update installer fails", ["update"], routes=release("v9.0.0", Reply(200, b"echo out; echo wrong >&2; exit 4", {})))
    yield Case("update installer fails on out", ["update"], routes=release("v9.0.0", Reply(200, b"echo only out; exit 4", {})))
    yield Case("update installer killed", ["update"], routes=release("v9.0.0", Reply(200, b"kill -9 $$", {})))
    yield Case("update installer does nothing", ["update"], routes=release("v9.0.0", Reply(200, b"exit 0", {})), normal=[(r"<ROOT>/tmp/\S+", "<TEMP>")])
    # The reason of a failed connection is in the words of curl.
    offline = [(r"(for url \([^)]*\)).*", r"\1")]
    yield Case("update offline", ["update"], env={"HTTPS_PROXY": "http://127.0.0.1:9"}, normal=offline)
    command = {"KISS_SELF_UPDATE_COMMAND": "updater  {packageName}@{version} {installSpec}"}
    yield Case("update command", ["update"], env=command, routes=release("v0.0.52"))
    yield Case("update command current", ["update"], env=command, routes=release("v0.0.51"))
    yield Case("update command fails", ["update"], env=command | {"KISS_ORACLE_EXIT": "7"}, routes=release("v0.0.52"))
    yield Case("update command missing", ["update"], env={"KISS_SELF_UPDATE_COMMAND": "no-such-program x"}, routes=release("v0.0.52"))
    yield Case("update command blank", ["update"], env={"KISS_SELF_UPDATE_COMMAND": " "}, routes=release("v0.0.51"))
    setting = {".kiss/agent/settings.json": {"selfUpdateCommand": ["updater", "a b", "{version}"]}, "work/.kiss/settings.json": {"selfUpdateCommand": ["false"]}}
    yield Case("update setting", ["update"], files(setting), routes=release("v0.0.52"))


def oauth_cases() -> Iterator[Case]:
    codex_done = {"access_token": ACCOUNT, "refresh_token": "refresh-2", "expires_in": 3600, "id_token": ACCOUNT}
    device = {"device_code": "device-1", "user_code": "ABCD-1234", "verification_uri": "https://github.com/login/device", "expires_in": 900, "interval": 1}

    def by_path(replies: dict[str, object]) -> Routes:
        seen: dict[str, int] = {}

        def routes(method: str, host: str, path: str, body: bytes, n: int) -> Reply | None:
            if n == 0:
                seen.clear()
            for part, reply in replies.items():
                if part in f"{host}{path}":
                    turn = seen.get(part, 0)
                    seen[part] = turn + 1
                    chosen = reply[min(turn, len(reply) - 1)] if isinstance(reply, list) else reply
                    return chosen if isinstance(chosen, Reply) else js(chosen)
            return None

        return routes

    pending = js({"error": "authorization_pending"}, 400)
    tokens = {"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600, "token_type": "Bearer"}
    codex = {"deviceauth/usercode": {"device_auth_id": "auth-1", "user_code": "WXYZ-1", "interval": "1"}, "deviceauth/token": [js({"error": {"code": "deviceauth_authorization_pending"}}, 403), {"authorization_code": "code-1", "code_verifier": "verifier-1"}], "oauth/token": codex_done}
    yield Case("oauth codex device", ["login", "openai-codex", "--device-auth"], routes=by_path(codex))
    yield Case("oauth codex device refused", ["login", "--device-code"], routes=by_path({"usercode": Reply(500, b"down", {})}))
    yield Case("oauth codex device denied", ["login", "--device-code"], routes=by_path(codex | {"deviceauth/token": js({"error": "access_denied"}, 400)}))
    yield Case("oauth codex browser", ["login"], routes=by_path(codex), waits_for_calls=True)
    yield Case("oauth codex browser denied", ["login"], env={"KISS_ORACLE_DENY": "1"}, routes=by_path(codex), waits_for_calls=True)
    yield Case("oauth codex pool", ["login", "openai-codex", "--add-account"], files({AUTH: {"openai-codex": OAUTH | {"accountId": "account-0"}}}), routes=by_path(codex), waits_for_calls=True)
    yield Case("oauth codex pool fails", ["login", "openai-codex", "--add-account"], files({AUTH: {"openai-codex": OAUTH}}), env={"KISS_ORACLE_DENY": "1"}, routes=by_path(codex), waits_for_calls=True)
    yield Case("oauth anthropic browser", ["login", "anthropic"], routes=by_path({"oauth/token": tokens}), waits_for_calls=True)
    yield Case("oauth anthropic no reply", ["login", "anthropic"], routes=by_path({}), waits_for_calls=True)
    yield Case("oauth anthropic paste", ["login", "anthropic", "--no-browser"], talk=[("authorization code: ", b"nonsense\r")], routes=by_path({"oauth/token": tokens}))
    yield Case("oauth openrouter browser", ["login", "openrouter"], routes=by_path({"auth/keys": {"key": "sk-or-1"}}), waits_for_calls=True, normal=[(r"[0-9a-f]{8}-[0-9a-f-]{27}", "<UUID>")])
    yield Case("oauth openrouter paste", ["login", "openrouter", "--no-browser"], talk=[("authorization code: ", b"code-7\r")], routes=by_path({"auth/keys": {"key": "sk-or-1"}}))
    yield Case("oauth openrouter refused", ["login", "openrouter", "--no-browser"], talk=[("authorization code: ", b"code-7\r")], routes=by_path({"auth/keys": js({"error": "bad code"}, 400)}))
    copilot = {"login/device/code": device, "oauth/access_token": [{"error": "authorization_pending"}, {"access_token": "gho_1"}], "copilot_internal": {"token": "tid=1;proxy-ep=proxy.individual.githubcopilot.com;", "expires_at": 4102444800}, "githubcopilot.com": {"data": []}, "ghe.com": {"data": []}}
    yield Case("oauth copilot", ["login", "github-copilot"], stdin=b"\n", routes=by_path(copilot), unordered=True)
    yield Case("oauth copilot enterprise", ["login", "github-copilot"], stdin=b"https://company.ghe.com/x\n", routes=by_path(copilot), unordered=True)
    yield Case("oauth copilot bad domain", ["login", "github-copilot"], stdin=b"not a domain/\n", routes=by_path(copilot))
    yield Case("oauth copilot bad text", ["login", "github-copilot"], stdin=b"\xff\n", routes=by_path(copilot))
    page = device | {"verification_uri": "https://auth.kimi.com/device", "verification_uri_complete": "https://auth.kimi.com/device?c=1"}
    yield Case("oauth kimi", ["login", "kimi-coding"], routes=by_path({"device_authorization": page, "oauth/token": [pending, tokens]}))
    yield Case("oauth kimi denied", ["login", "kimi-coding"], routes=by_path({"device_authorization": page, "oauth/token": js({"error": "access_denied"}, 400)}))
    page = device | {"verification_uri": "https://auth.meta.com/device"}
    yield Case("oauth meta", ["login", "meta"], routes=by_path({"device/authorization": page, "device/token": [pending, tokens | {"id_token": "id-1"}], "muse-code/key": {"api_key": "meta-key", "expires_in": 3600}}))
    page = device | {"verification_uri": "https://accounts.x.ai/device"}
    yield Case("oauth xai", ["login", "xai"], routes=by_path({"device/code": page, "oauth2/token": [pending, tokens]}))
    yield Case("oauth xai odd page", ["login", "xai"], routes=by_path({"device/code": page | {"verification_uri": "https://evil.example/"}, "oauth2/token": tokens}))
    page = device | {"verification_uri": "https://radius.pi.dev/device"}
    yield Case("oauth radius device", ["login", "radius", "--device-auth"], routes=by_path({"oauth/device": page, "oauth/token": [pending, tokens]}))
    yield Case("oauth radius browser", ["login", "radius"], routes=by_path({"oauth/token": tokens, "v1/oauth": {"authorizationEndpoint": "https://radius.pi.dev/authorize", "issuer": "https://radius.pi.dev"}}), waits_for_calls=True)
    yield Case("oauth cursor", ["login", "cursor", "--device-auth"], routes=by_path({"auth/poll": [Reply(404, b"", {}), {"accessToken": token({"exp": 4102444800}), "refreshToken": "r"}]}))
    yield Case("oauth google paste", ["login", "google-ai-ultra", "--device-auth"], stdin=b"nonsense\n", normal=[(r"dpop_jkt=[A-Za-z0-9_-]+", "dpop_jkt=<KEY>")])
    yield Case("oauth no device flow", ["login", "openai", "--device-auth"])


SERVERS = ".kiss/agent/mcp.json"
REMOTE = "https://mcp.example.com/mcp"
MCP_SERVER = str(Path(__file__).resolve().parent / "mcp_server.py")


def demo(*args: str, **more: object) -> dict:
    return {"command": "/usr/bin/python3", "args": ["-B", MCP_SERVER, *args], **more}


def mcp_cases() -> Iterator[Case]:
    secrets = {"command": "tool", "args": ["--x"], "env": {"API_KEY": "k", "MODE": "fast"}, "description": "Local tool"}
    remote = {"url": "https://mcp.example.com/mcp?api_key=1&x=2", "headers": {"Authorization": "Bearer t", "X-A": "b", "X-B": "Basic q"}, "bearerToken": "t", "disabled": True, "unknown": [1.5, None]}
    everywhere = {
        SERVERS: {"mcpServers": {"tool": secrets, "remote": remote}}, ".config/mcp/mcp.json": {"mcpServers": {"tool": {"description": "Shared"}, "old": {"command": "old"}}},
        "work/.mcp.json": "// shared by the team\n" + json.dumps({"mcpServers": {"team": {"command": "team"}, "remote": {"disabled": False}}}), "work/.kiss/mcp.json": {"mcpServers": {"tool": {"args": ["--y"]}}},
    }
    login = {"mcpServers": {"site": {"url": REMOTE}, "tool": secrets}}
    for command in (["list"], ["list", "--json"], ["get", "tool"], ["get", "remote", "--json"], ["get", "nobody"]):
        yield Case(f"mcp {' '.join(command)}", ["mcp", *command], files(everywhere))
    yield Case("mcp list empty", ["mcp", "list"])
    yield Case("mcp list empty json", ["mcp", "list", "--json"])
    for name, text in {"broken": "{", "list": "[]", "wrong server": '{"mcpServers": {"a": 3}}', "wrong field": '{"mcpServers": {"a": {"command": 3}}}', "both": '{"mcpServers": {"a": {"command": "x", "url": "https://x"}}}', "empty": "", "comments": '/* a */ {"mcpServers": {} // b\n}'}.items():
        yield Case(f"mcp list {name}", ["mcp", "list"], files({SERVERS: text}))
        yield Case(f"mcp add to {name}", ["mcp", "add", "demo", "--", "x"], files({SERVERS: text}))
    site = ["--url", REMOTE]
    full = ["--oauth-scope", "a b", "--client-id", "id", "--client-secret", "s", "--redirect-uri", "http://127.0.0.1:9/x", "--oauth-client-name", "Me", "--auth-server-metadata-url", "https://auth.example.com/.well-known/oauth-authorization-server", "--timeout-ms", "10"]
    for name, line in {
        "stdio": ["--env", "A=b=c", "--env", "K=", "--cwd", "/tmp", "--description", "Two words", "--", "server", "--flag", "x"], "url": site + ["--header", "X-A= b", "--bearer-token-env", "TOKEN"], "oauth": site + ["--auth", "oauth"],
        "all oauth": site + full, "credentials": site + ["--client-credentials", "--client-id", "i", "--client-secret", "s"], "credentials without id": site + ["--client-credentials"], "none": site + ["--auth", "none"], "bearer": site + ["--auth", "bearer", "--bearer-token", "t"],
        "provider": site + ["--auth-provider", "radius"], "provider http": ["--url", "http://x.example", "--auth-provider", "radius"], "nothing": [], "bad auth": site + ["--auth", "digest"], "bad pair": ["--env", "A", "--", "x"], "no key": site + ["--header", "=x"],
        "zero timeout": site + ["--timeout-ms", "0"], "bad url": ["--url", "nonsense"], "ftp": ["--url", "ftp://x"], "stdio with token": ["--bearer-token", "t", "--", "x"], "blank description": ["--description", " ", "--", "x"],
        "document": site + ["--client-metadata-url", "https://example.com/kiss.json", "--oauth-client-registration", "cimd"], "dcr": site + ["--oauth-client-registration", "dcr"], "bad document": site + ["--client-metadata-url", "https://example.com"], "both": site + ["--", "x"],
    }.items():
        yield Case(f"mcp add {name}", ["mcp", "add", "demo", *line])
        yield Case(f"mcp add project {name}", ["mcp", "add", "demo", "--scope", "project", *line])
        yield Case(f"mcp update {name}", ["mcp", "update", "tool", *line], files(everywhere))
    yield Case("mcp add again", ["mcp", "add", "tool", "--", "x"], files(everywhere))
    yield Case("mcp add bad name", ["mcp", "add", "a b", "--", "x"])
    for command in ("remove", "enable", "disable"):
        for scope in ("user", "project"):
            for server in ("tool", "team", "old", "nobody"):
                yield Case(f"mcp {command} {scope} {server}", ["mcp", command, server, "--scope", scope], files(everywhere))
    yield Case("mcp update unknown", ["mcp", "update", "nobody", "--description", "x"], files(everywhere))
    saved = {".kiss/agent/mcp-oauth.json": {"site": {"url": REMOTE, "credentials": {"client_id": "c", "token_response": {"access_token": "a", "token_type": "bearer"}, "granted_scopes": [], "token_received_at": 1}}}}
    yield Case("mcp logout nothing", ["mcp", "logout", "site"], files({SERVERS: login}))
    yield Case("mcp logout", ["mcp", "logout", "site"], files({SERVERS: login} | saved))
    for command in ("login", "logout", "test"):
        yield Case(f"mcp {command} unknown", ["mcp", command, "nobody"], files({SERVERS: login}))
    yield Case("mcp login stdio", ["mcp", "login", "tool"], files({SERVERS: login}))
    yield Case("mcp login provider", ["mcp", "login", "site"], files({SERVERS: {"mcpServers": {"site": {"url": REMOTE, "auth": {"provider": "radius"}}}}}))

    # The OAuth client of the Rust program does not read SSL_CERT_FILE, so these servers have no TLS.
    base = f"http://127.0.0.1:{PORT}"
    local = f"{base}/mcp"
    login = {"mcpServers": {"site": {"url": local}, "tool": secrets}}
    server = {"issuer": base, "authorization_endpoint": f"{base}/authorize", "token_endpoint": f"{base}/token", "registration_endpoint": f"{base}/register", "response_types_supported": ["code"], "code_challenge_methods_supported": ["S256"], "scopes_supported": ["read"]}

    def sign_in(**changes: object) -> Routes:
        def routes(method: str, host: str, path: str, body: bytes, n: int) -> Reply | None:
            if path == "/mcp":
                return Reply(401, b"", {"www-authenticate": f'Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp"'})
            if "oauth-protected-resource" in path:
                return js({"resource": local, "authorization_servers": [base]})
            if path == "/.well-known/oauth-authorization-server":
                return js({k: v for k, v in (server | changes).items() if v is not None})
            if path == "/register":
                return js(json.loads(body) | {"client_id": "client-1"}, 201)
            if path == "/token":
                return js({"access_token": "access-1", "token_type": "Bearer", "refresh_token": "refresh-1", "expires_in": 3600})
            return None

        return routes

    # The time of the login is in seconds.
    seconds = [(r'("(?:token_)?received_at": ?)\d+', r"\1<S>")]
    start = files({SERVERS: login})
    yield Case("mcp login browser", ["mcp", "login", "site"], start, routes=sign_in(), waits_for_calls=True, normal=seconds)
    yield Case("mcp login denied", ["mcp", "login", "site"], start, env={"KISS_ORACLE_DENY": "1"}, routes=sign_in(), waits_for_calls=True, normal=seconds)
    yield Case("mcp login no registration", ["mcp", "login", "site"], start, routes=sign_in(registration_endpoint=None))
    yield Case("mcp login bad endpoint", ["mcp", "login", "site"], start, routes=sign_in(authorization_endpoint="file:///etc/passwd"))
    yield Case("mcp login paste nonsense", ["mcp", "login", "site", "--no-browser"], start, stdin=b"nonsense\n", routes=sign_in())
    yield Case("mcp login paste other state", ["mcp", "login", "site", "--no-browser"], start, stdin=b"http://127.0.0.1:3118/callback?code=c&state=other\n", routes=sign_in())
    program = {"mcpServers": {"site": {"url": local, "oauth": {"grantType": "client_credentials", "clientId": "i", "clientSecret": "s"}}}}
    yield Case("mcp login program", ["mcp", "login", "site"], files({SERVERS: program}), routes=sign_in(), normal=seconds)
    yield Case("mcp login elsewhere", ["mcp", "login", "site"], files({SERVERS: {"mcpServers": {"site": {"url": local, "oauth": {"redirectUri": "https://app.example.com/done"}}}}}), stdin=b"nonsense\n", routes=sign_in(), waits_for_calls=True)

    stamps = [(r'("(?:savedAt|fetchedAt|updatedAt|cachedAt)": ?)\d+', r"\1<TIME>")]
    yield Case("mcp test", ["mcp", "test", "demo"], files({SERVERS: {"mcpServers": {"demo": demo(env={"EXTRA": "four"})}}}), normal=stamps)
    yield Case("mcp test dead", ["mcp", "test", "demo"], files({SERVERS: {"mcpServers": {"demo": demo("die")}}}))
    yield Case("mcp test missing", ["mcp", "test", "demo"], files({SERVERS: {"mcpServers": {"demo": {"command": "no-such-server"}}}}))
    yield Case("mcp test disabled", ["mcp", "test", "demo"], files({SERVERS: {"mcpServers": {"demo": demo(disabled=True)}}}))
    yield Case("mcp test refused", ["mcp", "test", "site"], files({SERVERS: login}), routes=sign_in())
    project = files({"work/.mcp.json": {"mcpServers": {"demo": demo()}}})
    yield Case("mcp test untrusted", ["mcp", "test", "demo"], project)
    yield Case("mcp test approved", ["--approve", "mcp", "test", "demo"], project, normal=stamps)


def stamp(r: random.Random) -> str:
    return f"2026-0{r.randrange(1, 9)}-1{r.randrange(9)}T0{r.randrange(9)}:0{r.randrange(9)}:00.{r.randrange(1000):03}Z"


def session(r: random.Random, number: int) -> str:
    """A session file with usage of several providers."""
    lines = [{"type": "session", "version": 3, "id": f"{r.randrange(16**8):08x}-{number}", "timestamp": stamp(r), "cwd": "/work"}]
    parent = None
    for i in range(r.randrange(1, 12)):
        entry: dict = {"id": f"{number:04x}{i:04x}", "parentId": parent, "timestamp": stamp(r)}
        usage = {"input": r.randrange(2000), "output": 5, "cacheRead": r.choice([0, 0, r.randrange(5000)]), "cacheWrite": r.choice([0, r.randrange(300)]), "totalTokens": 9, "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}}
        if r.random() < 0.5:
            usage["cacheReadAvailable"] = True
        kind = r.randrange(6)
        provider = r.choice(["anthropic", "openai", "ünïque"])
        if kind == 0:
            entry |= {"type": "model_change", "provider": provider, "modelId": "m"}
        elif kind == 1:
            entry |= {"type": "message", "message": {"role": "user", "content": r.choice(["hello <b>", "two\nlines", "ünï"]), "timestamp": 1760000000000 + i}}
        elif kind == 2:
            entry |= {"type": "compaction", "summary": "short", "tokensBefore": 10, "firstKeptEntryId": "none", "usage": usage}
        elif kind == 3:
            entry |= {"type": "session_info", "name": f"name {number}"}
        else:
            entry |= {"type": "message", "message": {"role": "assistant", "content": [{"type": "text", "text": "answer & more"}], "api": "x", "provider": provider, "model": "m", "usage": usage, "stopReason": "stop", "timestamp": 1750000000000 + r.randrange(10**9)}}
        parent = entry["id"]
        lines.append(entry)
    return "".join(json.dumps(line, ensure_ascii=False) + "\n" for line in lines)


def session_cases(r: random.Random) -> Iterator[Case]:
    folder = ".kiss/agent/sessions/--work--"
    many = {f"{folder}/{i:03}_x.jsonl": session(r, i) for i in range(12)}
    many[f"{folder}/dup_x.jsonl"] = many[f"{folder}/003_x.jsonl"].replace('"timestamp": "2026-0', '"timestamp": "2026-0', 1)
    first = json.loads(many[f"{folder}/005_x.jsonl"].split("\n")[0])["id"]
    # Sessions that changed at the same time have no order.
    yield Case("usage none", ["cache-usage"])
    yield Case("usage all", ["cache-usage"], files(many))
    yield Case("usage provider", ["cache-usage", "--provider", "openai"], files(many))
    yield Case("usage no provider", ["cache-usage", "--provider", "nobody"], files(many))
    yield Case("usage prefix", ["cache-usage", "--session", first[:6]], files(many))
    yield Case("usage file", ["cache-usage", "--session", "{HOME}/" + folder + "/005_x.jsonl"], files(many))
    yield Case("usage missing", ["cache-usage", "--session", "missing"], files(many))
    yield Case("usage directory flag", ["--session-dir", "{WORK}/s", "cache-usage"], files({"work/s/--work--/a.jsonl": session(r, 50)}))
    yield Case("usage directory variable", ["cache-usage"], files({"other/--work--/a.jsonl": session(r, 51)}), env={"KISS_SESSION_DIR": "~/other"})
    yield Case("usage directory setting", ["cache-usage"], files({"other/--work--/a.jsonl": session(r, 52), ".kiss/agent/settings.json": {"sessionDir": "~/other"}}))
    for i in range(20):
        yield Case(f"usage random {i}", ["cache-usage"], files({f"{folder}/a.jsonl": session(r, i), f"{folder}/b.jsonl": session(r, i + 100)}))
    text = session(r, 7)
    broken = text + '{"type":"message"\n'
    for name, args in {"default": ["s.jsonl"], "html": ["s.jsonl", "out/deep/x.html"], "jsonl": ["s.jsonl", "copy.jsonl"], "no extension": ["plain"], "two dots": ["a.b.jsonl"], "folder": ["d.x/plain"]}.items():
        yield Case(f"export {name}", ["--export", *args], files({"work/" + args[0]: text}))
    yield Case("export missing", ["--export", "none.jsonl"])
    yield Case("export folder", ["--export", "."])
    yield Case("export broken", ["--export", "s.jsonl"], files({"work/s.jsonl": broken}))
    yield Case("export no session", ["--export", "s.jsonl"], files({"work/s.jsonl": "{}\n"}))
    yield Case("export into file", ["--export", "s.jsonl", "s.jsonl/x"], files({"work/s.jsonl": text}))


def mode_cases() -> Iterator[Case]:
    """That `kiss` reaches each mode. `oracle` of the package `modes` compares what the modes do."""
    local = {"providers": {"local": {"baseUrl": f"http://127.0.0.1:{PORT}/v1", "api": "openai-completions", "apiKey": "k", "models": [{"id": "small", "contextWindow": 32000}]}}}
    choose = ["--provider", "local", "--model", "small", "--no-session", "--no-tools", "--no-context-files", "--system-prompt", "Be brief"]

    def routes(method: str, host: str, path: str, body: bytes, n: int) -> Reply | None:
        if not path.endswith("/chat/completions"):
            return None
        parts = [{"choices": [{"index": 0, "delta": {"role": "assistant", "content": "good "}}]}, {"choices": [{"index": 0, "delta": {"content": "morning"}, "finish_reason": "stop"}]}, {"choices": [], "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}}]
        return Reply(200, "".join(f"data: {json.dumps({'id': 'c1', 'object': 'chat.completion.chunk', 'model': 'small'} | part)}\n\n" for part in parts).encode() + b"data: [DONE]\n\n", {"content-type": "text/event-stream"})

    ids = [(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f-]{22}", "<UUID>"), (r"\d{4}-\d\d-\d\dT[\d:.]+Z", "<TIME>")]
    for name, args in {"print": ["-p"], "json": ["--mode", "json"]}.items():
        yield Case(f"mode {name}", [*args, *choose, "hello"], files({MODELS: local}), routes=routes, normal=ids)
        yield Case(f"mode {name} from standard input", [*args, *choose], files({MODELS: local}), stdin=b"hello\n", routes=routes, normal=ids)
        yield Case(f"mode {name} without a prompt", [*args, *choose], files({MODELS: local}))
        yield Case(f"mode {name} without a model", [*args, "hello"])
    yield Case("mode rpc", ["--mode", "rpc", *choose], files({MODELS: local}), normal=ids)
    yield Case("mode rpc bad line", ["--mode", "rpc", *choose], files({MODELS: local}), stdin=b"nonsense\n", normal=ids)
    yield Case("mode acp", ["acp"], files({MODELS: local}))
    yield Case("mode acp initialize", ["acp"], files({MODELS: local}), stdin=b'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}\n')


def other_cases() -> Iterator[Case]:
    yield Case("unknown mode", ["--mode", "yaml"])
    # The program must end although its background work waits for servers.
    yield Case("unknown mode with servers", ["--mode", "yaml"], files({SERVERS: {"mcpServers": {"demo": demo()}}}))
    yield Case("lost directory", ["auth"], lost_directory=True)
    yield Case("lost directory version", ["--version"], lost_directory=True)


def all_cases(r: random.Random) -> Iterator[Case]:
    for group in (provider_cases(), login_cases(), auth_cases(), catalog_cases(), doctor_cases(), root_cases(), update_cases(), oauth_cases(), mcp_cases(), session_cases(r), mode_cases(), other_cases()):
        yield from group
