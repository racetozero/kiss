#!/usr/bin/env python3
"""Resolve a credential for each setup, and print the requests, the answers and the credential file.

    python3 blood/oracle/ai_credentials.py PROGRAM >OUT

PROGRAM is one of the two oracle programs. A server on this computer plays the token endpoints and
the metadata service, and a script plays the Azure CLI. Each setup has a home directory of its own.
"""

import http.server
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor

PROGRAM = sys.argv[1]
SHOWN = ["anthropic-beta", "authorization", "content-type", "metadata", "x-identity-header", "accept"]
FAR = 4000000000


class Tokens(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def answer(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        heads = {k.lower(): v for k, v in self.headers.items() if k.lower() in SHOWN and v != "*/*"}
        self.server.log.append(f"{self.command} {self.path} {json.dumps(heads, sort_keys=True)} {body}")
        status, out = self.server.replies.pop(0) if self.server.replies else (500, "no more replies")
        out = out if isinstance(out, str) else json.dumps(out)
        self.send_response(status)
        self.send_header("content-length", str(len(out)))
        self.end_headers()
        self.wfile.write(out.encode())

    do_GET = do_POST = answer


FED = {"ANTHROPIC_BASE_URL": "$SERVER/", "ANTHROPIC_FEDERATION_RULE_ID": "rule", "ANTHROPIC_ORGANIZATION_ID": "org", "ANTHROPIC_IDENTITY_TOKEN_FILE": "$HOME/token"}
ENTRA = {"auth.json": {"azure": {"key": "azure-entra-id"}}}
HOST = {"IDENTITY_ENDPOINT": "$SERVER/msi?x=1", "IDENTITY_HEADER": "word"}
CLI = {"PATH": "$HOME/bin:/usr/bin:/bin", "IDENTITY_ENDPOINT": "x", "IDENTITY_HEADER": "x", "IDENTITY_SERVER_THUMBPRINT": "x"}


def az(line: str) -> dict:
    return ENTRA | {"../../bin/az": f"#!/bin/sh\necho \"$@\" >>$HOME/args\n{line}\n"}


def stored(provider: str, **more) -> dict:
    return {"auth.json": {provider: {"type": "oauth", "access": "old", "refresh": "r+", "expires": 0, "accountId": ""} | more, "zai": "z"}}


# name: (provider, variables, files below ~/.kiss/agent, replies)
CASES = {
    "federation": ("anthropic", FED, {"../../token": " a.b.c \n"}, [(200, {"access_token": "wif", "expires_in": 3600})]),
    "federation ids": ("anthropic", FED | {"ANTHROPIC_SERVICE_ACCOUNT_ID": "sa", "ANTHROPIC_WORKSPACE_ID": "ws"}, {"../../token": "a"}, [(401, "bad"), (200, {"access_token": "wif", "expires_in": 100.5}), (200, {"access_token": "w2", "expires_in": 1})]),
    "federation refused": ("anthropic", FED, {"../../token": "a"}, [(401, "bad"), (403, "x" * 700)]),
    "federation odd reply": ("anthropic", FED, {"../../token": "a"}, [(200, "{"), (200, {"access_token": "", "expires_in": 5})]),
    "federation odd time": ("anthropic", FED, {"../../token": "a"}, [(200, {"access_token": "x", "expires_in": 0}), (200, {"access_token": "x", "expires_in": "5"})]),
    "federation no file": ("anthropic", FED, {}, []),
    "federation empty file": ("anthropic", FED, {"../../token": " \n"}, []),
    "federation long file": ("anthropic", FED, {"../../token": "x" * 16385}, []),
    "federation http": ("anthropic", FED | {"ANTHROPIC_BASE_URL": "http://example.com"}, {}, []),
    "federation no url": ("anthropic", FED | {"ANTHROPIC_BASE_URL": "nope"}, {}, []),
    "federation half": ("anthropic", {k: v for k, v in FED.items() if k != "ANTHROPIC_ORGANIZATION_ID"} | {"ANTHROPIC_API_KEY": "k"}, {}, []),
    "entra host": ("azure", HOST, ENTRA, [(200, {"access_token": "managed", "expires_on": str(FAR), "token_type": "Bearer", "resource": "r"})]),
    "entra host twice": ("azure", HOST, ENTRA, [(200, {"access_token": "one", "expires_on": "5", "token_type": "Bearer", "resource": "r"}), (200, {"access_token": "two", "expires_on": "5", "token_type": "Bearer", "resource": "r"})]),
    "entra host retry": ("azure", HOST, ENTRA, [(500, "x"), (200, {"access_token": "managed", "expires_on": str(FAR), "token_type": "Bearer", "resource": "r"})]),
    "entra host empty": ("azure", HOST, ENTRA, [(200, {"access_token": "", "expires_on": str(FAR), "token_type": "Bearer", "resource": "r"})] * 2),
    "entra host refused": ("azure", HOST | {"PATH": "/nowhere"}, ENTRA, [(400, "x"), (403, "why not")]),
    "entra host half": ("azure", HOST | {"PATH": "/nowhere"}, ENTRA, [(200, {"access_token": "x", "expires_on": "5"})] * 2),
    "entra arc": ("azure", {"IDENTITY_ENDPOINT": "x", "IMDS_ENDPOINT": "x", "PATH": "/nowhere"}, ENTRA, []),
    "entra shell": ("azure", {"MSI_ENDPOINT": "x", "PATH": "/nowhere"}, ENTRA, []),
    "entra ml": ("azure", {"MSI_ENDPOINT": "x", "MSI_SECRET": "", "PATH": "/nowhere"}, ENTRA, []),
    "entra bad url": ("azure", HOST | {"IDENTITY_ENDPOINT": "nope", "PATH": "/nowhere"}, ENTRA, []),
    "entra cli": ("azure", CLI, az(f"echo '{{\"accessToken\":\"cli\",\"expires_on\":{FAR},\"tokenType\":\"Bearer\"}}'"), []),
    "entra cli old": ("azure", CLI, az("echo '{\"accessToken\":\"cli\",\"tokenType\":\"Bearer\"}'"), []),
    "entra cli fails": ("azure", CLI, az("echo '\tPlease run az login ' >&2; exit 1"), []),
    "entra no tenant": ("azure", CLI | {"AZURE_CLIENT_SECRET": "s", "PATH": "/nowhere"}, ENTRA, []),
    "entra bad tenant": ("azure", CLI | {"AZURE_CLIENT_SECRET": "s", "AZURE_TENANT_ID": "a b", "PATH": "/nowhere"}, ENTRA, []),
    "entra no client": ("azure", CLI | {"AZURE_CLIENT_SECRET": "s", "AZURE_TENANT_ID": "t", "PATH": "/nowhere"}, ENTRA, []),
    "entra empty secret": ("azure", CLI | {"AZURE_CLIENT_SECRET": "", "AZURE_TENANT_ID": "t", "AZURE_CLIENT_ID": "c", "PATH": "/nowhere"}, ENTRA, []),
    "entra http authority": ("azure", CLI | {"AZURE_CLIENT_SECRET": "s", "AZURE_TENANT_ID": "t", "AZURE_CLIENT_ID": "c", "AZURE_AUTHORITY_HOST": "$SERVER", "PATH": "/nowhere"}, ENTRA, []),
    "entra workload": ("azure", CLI | {"AZURE_FEDERATED_TOKEN_FILE": "$HOME/none", "PATH": "/nowhere"}, ENTRA, []),
    "entra workload no file": ("azure", CLI | {"AZURE_FEDERATED_TOKEN_FILE": "$HOME/none", "AZURE_TENANT_ID": "t", "AZURE_CLIENT_ID": "c", "AZURE_CLIENT_SECRET": "", "PATH": "/nowhere"}, ENTRA, []),
    "entra workload no client": ("azure", CLI | {"AZURE_FEDERATED_TOKEN_FILE": "$HOME/none", "AZURE_TENANT_ID": "t", "PATH": "/nowhere"}, ENTRA, []),
    "entra inline token": ("azure", CLI | {"AZURE_FEDERATED_TOKEN": "x", "AZURE_TENANT_ID": "t", "PATH": "/nowhere"}, ENTRA, []),
    "azure token variable": ("azure", {"AZURE_OPENAI_AUTH_TOKEN": "t"}, {}, []),
    "azure key": ("azure", {"AZURE_OPENAI_AUTH_TOKEN": "t"}, {"auth.json": {"azure": "k"}}, []),
    "kimi": ("kimi-coding", {"KIMI_CODE_OAUTH_HOST": "$SERVER/"}, stored("kimi-coding"), [(200, {"access_token": "new", "refresh_token": "r2", "expires_in": 900})]),
    "kimi pooled": ("kimi-coding", {"KIMI_OAUTH_HOST": "$SERVER"}, stored("kimi-coding") | {"accounts.json": {"kimi-coding": {"active": 0, "accounts": [{"entry": {"type": "oauth", "access": "old", "refresh": "r+", "expires": 0, "accountId": ""}, "addedAt": 5}, {"entry": "other", "addedAt": 6}]}}}, [(200, {"access_token": "new", "refresh_token": "r2", "expires_in": 900})]),
    "kimi refused": ("kimi-coding", {"KIMI_CODE_OAUTH_HOST": "$SERVER"}, stored("kimi-coding"), [(400, {"error": "invalid_grant"})] * 2),
    "radius": ("radius", {"RADIUS_GATEWAY": "$SERVER/x"}, stored("radius", gateway="$SERVER"), [(200, {"access_token": "new", "refresh_token": "r2"})]),
    "radius elsewhere": ("radius", {"RADIUS_GATEWAY": "$SERVER"}, stored("radius", gateway="https://radius.pi.dev"), []),
    "radius of old": ("radius", {"RADIUS_GATEWAY": "$SERVER"}, stored("radius"), [(400, {"error": "x", "error_description": "why"}), (200, {"access_token": "new", "refresh_token": "r2", "expires_in": 60})]),
    "fresh": ("xai", {}, stored("xai", expires=FAR * 1000), []),
    "snowflake": ("snowflake-cortex", {"SNOWFLAKE_PAT": "p"}, {}, []),
}


def one(item) -> str:
    name, (provider, env, files, replies) = item
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Tokens)
    server.log, server.replies = [], list(replies)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    here = f"http://127.0.0.1:{server.server_port}"
    home = tempfile.mkdtemp(prefix="kiss-cred")
    fill = lambda text: text.replace("$SERVER", here).replace("$HOME", home)
    for path, value in files.items():
        target = os.path.normpath(os.path.join(home, ".kiss/agent", path))
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with open(target, "w") as out:
            out.write(fill(value if isinstance(value, str) else json.dumps(value)))
        os.chmod(target, 0o700)
    done = subprocess.run([PROGRAM, "credential", provider], env={"PATH": "/usr/bin:/bin", "HOME": home} | {k: fill(v) for k, v in env.items()}, capture_output=True, text=True, timeout=60)
    text = "\n".join([f"== {name}", *server.log, done.stdout + done.stderr])
    for file in ["args", ".kiss/agent/accounts.json"]:
        if os.path.exists(f"{home}/{file}"):
            text += open(f"{home}/{file}").read() + "\n"
    shutil.rmtree(home)
    # serde also says where a member is missing.
    text = re.sub(r" at line \d+ column \d+", "", text).replace(here, "$SERVER").replace(home, "$HOME")
    return re.sub(r'("expires"): (\d+)', lambda m: m[0] if m[2] in ("0", str(FAR * 1000)) else f"{m[1]}: later", text)


with ThreadPoolExecutor(8) as pool:
    for text in pool.map(one, CASES.items()):
        print(text, flush=True)
