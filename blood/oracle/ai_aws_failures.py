#!/usr/bin/env python3
"""Run one Bedrock request against services that fail in every way, and print how often a program asks
and what it says at the end.

    python3 blood/oracle/ai_aws_failures.py PROGRAM >OUT

PROGRAM is one of the oracle programs. The services are servers on this computer, a closed port, and
a loopback address that only macOS leaves without an answer. `ai_aws_credentials.py` has the ways
that work.
"""

import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

PROGRAM = sys.argv[1]
MODEL = {"id": "m", "name": "M", "api": "bedrock-converse-stream", "provider": "amazon-bedrock", "baseUrl": ""}
KEYS = {"AWS_ACCESS_KEY_ID": "AKID", "AWS_SECRET_ACCESS_KEY": "s"}
OFF = {"AWS_EC2_METADATA_DISABLED": "true"}


def reply(status: int, body: str, headers: str = "", length: int | None = None) -> str:
    return f"HTTP/1.1 {status} X\r\n{headers}connection: close\r\ncontent-length: {len(body) if length is None else length}\r\n\r\n{body}"


def imds(url: str) -> dict:
    return {"AWS_EC2_METADATA_SERVICE_ENDPOINT": url}


def ecs(url: str) -> dict:
    return OFF | {"AWS_CONTAINER_CREDENTIALS_FULL_URI": url + "/x"}


def sts(url: str) -> dict:
    return OFF | {"AWS_ENDPOINT_URL_STS": url, "AWS_WEB_IDENTITY_TOKEN_FILE": "$HOME/token", "AWS_ROLE_ARN": "arn:w"}


def sso(url: str) -> dict:
    return OFF | {"AWS_ENDPOINT_URL_SSO": url, "AWS_PROFILE": "sso"}


def refresh(url: str) -> dict:
    return OFF | {"AWS_ENDPOINT_URL_SSO": url, "AWS_ENDPOINT_URL_SSO_OIDC": url, "AWS_PROFILE": "session"}


def sts_error(code: str, message: str) -> str:
    return reply(400, f"<ErrorResponse><Error><Type>Sender</Type><Code>{code}</Code><Message>{message}</Message></Error><RequestId>r9</RequestId></ErrorResponse>")


TTL = "x-aws-ec2-metadata-token-ttl-seconds: "
TOKEN, ROLE = reply(200, "T", TTL + "21600\r\n"), reply(200, "r")
KEYS_WITH = '{{"Code":"Success","AccessKeyId":"a","SecretAccessKey":"b","Token":"c","Expiration":"{}"}}'
# name: (the variables that lead to the service, its replies; the last one repeats)
CASES = {
    "imds silent": (imds, ["silent"]),
    "imds close": (imds, ["close"]),
    "imds token 500": (imds, [reply(500, "x")]),
    "imds token 403": (imds, [reply(403, "x")]),
    "imds token 400": (imds, [reply(400, "x")]),
    "imds token 404": (imds, [reply(404, "x")]),
    "imds token no ttl": (imds, [reply(200, "T")]),
    "imds token odd ttl": (imds, [reply(200, "T", TTL + "x\r\n")]),
    "imds role 500": (imds, [TOKEN, reply(500, "x")]),
    "imds role 401": (imds, [TOKEN, reply(401, "x")]),
    "imds role 404": (imds, [TOKEN, reply(404, "x")]),
    "imds role silent": (imds, [TOKEN, "silent"]),
    "imds role close": (imds, [TOKEN, "close"]),
    "imds keys 404": (imds, [TOKEN, ROLE, reply(404, "x")]),
    "imds keys text": (imds, [TOKEN, ROLE, reply(200, "x")]),
    "imds keys empty": (imds, [TOKEN, ROLE, reply(200, "{}")]),
    "imds keys code": (imds, [TOKEN, ROLE, reply(200, '{"Code":"No"}')]),
    "imds keys trust": (imds, [TOKEN, ROLE, reply(200, '{"Code":"AssumeRoleUnauthorizedAccess","Message":"m"}')]),
    "imds keys expiration": (imds, [TOKEN, ROLE, reply(200, KEYS_WITH.format("x"))]),
    "ecs silent": (ecs, ["silent"]),
    "ecs close": (ecs, ["close"]),
    "ecs 500": (ecs, [reply(500, "x")]),
    "ecs 401": (ecs, [reply(401, "x")]),
    "ecs 429": (ecs, [reply(429, "x")]),
    "ecs 301": (ecs, [reply(301, "x", "location: /y\r\n")]),
    "ecs text": (ecs, [reply(200, "x")]),
    "ecs broken": (ecs, [reply(200, "{")]),
    "ecs list": (ecs, [reply(200, "[]")]),
    "ecs nothing": (ecs, [reply(200, "")]),
    "ecs expiration": (ecs, [reply(200, KEYS_WITH.format("x"))]),
    "sts silent": (sts, ["silent"]),
    "sts close": (sts, ["close"]),
    "sts 500": (sts, [reply(500, "x")]),
    "sts 503": (sts, [reply(503, "")]),
    "sts text": (sts, [reply(200, "x")]),
    "sts no keys": (sts, [reply(200, "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>")]),
    "sts expired": (sts, [sts_error("ExpiredTokenException", "old")]),
    "sts claim": (sts, [sts_error("IDPRejectedClaim", "no")]),
    "sts token": (sts, [sts_error("InvalidIdentityToken", "no")]),
    "sts odd": (sts, [sts_error("Odd", "a &lt; b")]),
    "sts throttled": (sts, [sts_error("Throttling", "slow")]),
    "sso close": (sso, ["close"]),
    "sso 401": (sso, [reply(401, '{"message":"Session token not found or invalid"}', "x-amzn-errortype: UnauthorizedException\r\n")]),
    "sso 429": (sso, [reply(429, "{}", "x-amzn-errortype: TooManyRequestsException:http://x\r\n")]),
    "sso odd": (sso, [reply(400, '{"__type":"y#Odd","message":"m"}')]),
    "sso no keys": (sso, [reply(200, "{}")]),
    "sso half": (sso, [reply(200, '{"roleCredentials":{"accessKeyId":"a"}}')]),
    "sso no id": (sso, [reply(200, '{"roleCredentials":{}}')]),
    "sso no refresh": (refresh, [reply(400, '{"error":"invalid_grant"}'), reply(401, "{}", "x-amzn-errortype: UnauthorizedException\r\n")]),
    "bedrock close": (None, ["close"]),
    "bedrock 301": (None, [reply(301, "", "location: /x\r\n")]),
    "bedrock 500": (None, [reply(500, "")]),
    "bedrock cut": (None, [reply(200, "abc", "content-type: application/vnd.amazon.eventstream\r\n", 500)]),
    "bedrock chunk": (None, ["HTTP/1.1 200 OK\r\ncontent-type: application/vnd.amazon.eventstream\r\ntransfer-encoding: chunked\r\n\r\n5\r\nab"]),
}
for kind, variables in {"imds": imds, "ecs": ecs, "sts": sts, "sso": sso, "bedrock": None}.items():
    CASES[f"{kind} refused"] = (variables, "http://127.0.0.1:1")
    if sys.platform == "darwin":
        CASES[f"{kind} unreachable"] = (variables, "http://127.0.0.2:9")
CASES["bedrock blank"] = (None, "http://127.0.0.1:1/a b")


class Service:
    def __init__(self, replies: list[str]):
        self.replies, self.seen, self.kept = replies, [], []
        self.socket = socket.create_server(("127.0.0.1", 0))
        self.url = f"http://127.0.0.1:{self.socket.getsockname()[1]}"
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            peer, _ = self.socket.accept()
            text = self.replies[min(len(self.seen), len(self.replies) - 1)]
            self.seen.append(peer.recv(65536).decode().split(" HTTP/")[0])
            if text == "silent":
                self.kept.append(peer)
                continue
            if text != "close":
                peer.sendall(text.encode())
                peer.shutdown(socket.SHUT_WR)
                peer.recv(65536)
            peer.close()


def one(item) -> str:
    name, (variables, replies) = item
    service = Service(replies) if isinstance(replies, list) else None
    url = service.url if service else replies
    home = tempfile.mkdtemp(prefix="aws")
    os.makedirs(home + "/.aws/sso/cache")
    soon = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 120))
    client = {"refreshToken": "r", "clientId": "c", "clientSecret": "s", "registrationExpiresAt": "2099-01-01T00:00:00Z"}
    role = "sso_account_id = 1\nsso_role_name = R\n"
    place = "sso_region = eu-west-1\nsso_start_url = https://s\n"
    files = {
        "token": "t",
        ".aws/config": f"[profile sso]\n{place}{role}[profile session]\nsso_session = dev\n{role}[sso-session dev]\n{place}",
        f".aws/sso/cache/{hashlib.sha1(b'https://s').hexdigest()}.json": json.dumps({"accessToken": "tok", "expiresAt": "2099-01-01T00:00:00Z"}),
        f".aws/sso/cache/{hashlib.sha1(b'dev').hexdigest()}.json": json.dumps({"accessToken": "tok", "expiresAt": soon} | client),
    }
    for path, text in files.items():
        with open(f"{home}/{path}", "w") as out:
            out.write(text)
    # The oracle puts its own address before the one of the model, so it has to become a user name.
    model = MODEL if variables else MODEL | {"baseUrl": url.replace("http://", "@")}
    with open(home + "/case", "w") as out:
        out.write(json.dumps({"model": model, "messages": [], "tools": [], "options": {}, "replies": []}) + "\n")
    env = {"PATH": "/usr/bin:/bin", "HOME": home} | (variables(url) if variables else KEYS | OFF)
    done = subprocess.run([PROGRAM, "bedrock", home + "/case"], env={k: v.replace("$HOME", home) for k, v in env.items()}, capture_output=True, text=True, timeout=120)
    shutil.rmtree(home)
    error = (re.findall(r'"errorMessage":"(.*?)","timestamp', done.stdout) or [done.stdout + done.stderr])[0]
    # The SDK also prints its own form of the reply.
    error = re.sub(r"(error response from IMDS \(code: \d+\))\. Response.*", r"\1", error)
    error = re.sub(r"127\.0\.0\.1:\d{4,}", "SERVER", error)
    seen = f"{len(service.seen)} x {service.seen[-1] if service.seen else ''}" if service else "no server"
    return f"== {name}: {seen}\n    {error}"


with ThreadPoolExecutor(8) as pool:
    for text in pool.map(one, CASES.items()):
        print(text, flush=True)
