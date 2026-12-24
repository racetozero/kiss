#!/usr/bin/env python3
"""Run one Bedrock request for each way to set up AWS credentials, and print what went out.

    python3 blood/oracle/ai_aws_credentials.py PROGRAM >OUT

PROGRAM is one of the two oracle programs. A server on this computer plays STS, IAM Identity
Center, the container endpoint and the metadata service. Each setup has a home directory of its
own, and no setup reaches a real service.
"""

import hashlib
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
GOOD = "2099-01-01T00:00:00Z"
STS = "<{0}Response><{0}Result><Credentials><AccessKeyId>ASTS</AccessKeyId><SecretAccessKey>s/&amp;</SecretAccessKey><SessionToken>tok</SessionToken><Expiration>" + GOOD + "</Expiration></Credentials><AssumedRoleUser><AssumedRoleId>i</AssumedRoleId><Arn>arn:aws:sts::123456789012:assumed-role/r/s</Arn></AssumedRoleUser></{0}Result></{0}Response>"


class Services(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass

    def do(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0)).decode()
        hs = {k.lower(): v for k, v in self.headers.items() if k.lower() in ("authorization", "x-aws-ec2-metadata-token", "x-aws-ec2-metadata-token-ttl-seconds", "x-amz-sso_bearer_token", "content-type", "x-amz-security-token")}
        if "authorization" in hs: hs["authorization"] = re.sub(r"/\d{8}/|Signature=.*|SignedHeaders=.*", "/", hs["authorization"])
        body = re.sub(r"RoleSessionName=[a-z-]+\d+", "RoleSessionName=NAME", body)
        self.server.log.append(f"{self.command} {self.path} {json.dumps(hs, sort_keys=True)} {body}")
        out, status, more = "{}", 200, {}
        p = self.path
        if self.command == "PUT": out, more = "IMDSTOK", {"x-aws-ec2-metadata-token-ttl-seconds": "21600"}
        elif p == "/latest/meta-data/iam/security-credentials/": out = "role-1"
        elif p.endswith("/role-1") or p.startswith("/ecs"): out = json.dumps({"Code": "Success", "AccessKeyId": "AMETA", "SecretAccessKey": "s", "Token": "t", "Expiration": GOOD})
        elif p.startswith("/bad"): out = json.dumps({"Code": "Nope", "Message": "why"})
        elif p.startswith("/500"): out, status = "oops", 500
        elif p.startswith("/404"): out, status = "none", 404
        elif p.startswith("/federation"): out = json.dumps({"roleCredentials": {"accessKeyId": "ASSO", "secretAccessKey": "s", "sessionToken": "t", "expiration": 4070908800000}})
        elif p.startswith("/token"): out = json.dumps({"accessToken": "newtok", "expiresIn": 3600, "refreshToken": "r2"})
        elif "AssumeRoleWithWebIdentity" in body: out = STS.format("AssumeRoleWithWebIdentity")
        elif "AssumeRole" in body:
            out = STS.format("AssumeRole")
            if "denied" in body: out, status = "<ErrorResponse><Error><Type>Sender</Type><Code>AccessDenied</Code><Message>no way</Message></Error></ErrorResponse>", 403
        self.send_response(status)
        for k, v in more.items(): self.send_header(k, v)
        self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out.encode())

    do_GET = do_POST = do_PUT = do

B = "$SERVER"

def cache(name: str) -> str:
    return hashlib.sha1(name.encode()).hexdigest() + ".json"

E = {"AWS_ENDPOINT_URL_STS": B, "AWS_ENDPOINT_URL_SSO": B, "AWS_ENDPOINT_URL_SSO_OIDC": B, "AWS_EC2_METADATA_DISABLED": "true"}
SSO = "sso_account_id = 1\nsso_role_name = R\n"
CASES = {
    "bearer env": ({"AWS_BEARER_TOKEN_BEDROCK": "envtok"}, {}),
    "bearer env and keys": ({"AWS_BEARER_TOKEN_BEDROCK": "envtok", "AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s"}, {}),
    "bearer env blank and keys": ({"AWS_BEARER_TOKEN_BEDROCK": " ", "AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s"}, {}),
    "bearer env empty and keys": ({"AWS_BEARER_TOKEN_BEDROCK": "", "AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s"}, {}),
    "scheme preference": ({"AWS_AUTH_SCHEME_PREFERENCE": "httpBearerAuth", "AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s"}, {}),
    "scheme preference file": ({"AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s"}, {"config": "[default]\nauth_scheme_preference = httpBearerAuth, sigv4\n"}),
    "imds no role": ({"AWS_EC2_METADATA_DISABLED": "false", "AWS_EC2_METADATA_SERVICE_ENDPOINT": B + "/404"}, {}),
    "none": ({}, {}),
    "env": ({"AWS_ACCESS_KEY_ID": "AENV", "AWS_SECRET_ACCESS_KEY": "s", "AWS_SESSION_TOKEN": " st "}, {}),
    "env old secret": ({"AWS_ACCESS_KEY_ID": "AENV", "SECRET_ACCESS_KEY": "s"}, {}),
    "env half": ({"AWS_ACCESS_KEY_ID": "AENV"}, {}),
    "file": ({}, {"credentials": "[default]\naws_access_key_id = AFILE\naws_secret_access_key = s # note\n"}),
    "config wins not": ({}, {"credentials": "[default]\naws_access_key_id = AFILE\naws_secret_access_key = s\n", "config": "[default]\naws_access_key_id = ACONF\naws_secret_access_key = s\n[profile default]\nregion=x\n"}),
    "config profile": ({"AWS_PROFILE": "p"}, {"config": "[profile p]\nAWS_ACCESS_KEY_ID=ACONF\naws_secret_access_key=s\naws_session_token = t\n"}),
    "missing profile": ({"AWS_PROFILE": "p"}, {"config": "[default]\nregion=x\n"}),
    "no secret": ({}, {"config": "[default]\naws_access_key_id = A\n"}),
    "broken file": ({}, {"config": "nonsense\n"}),
    "broken line": ({}, {"config": "[default]\nnonsense\n"}),
    "process": ({}, {"config": "[default]\ncredential_process = echo '{\"Version\":1,\"AccessKeyId\":\"APROC\",\"SecretAccessKey\":\"s\",\"SessionToken\":\"t\"}'\n"}),
    "process fails": ({}, {"config": "[default]\ncredential_process = echo bad >&2; exit 3\n"}),
    "process version": ({}, {"config": "[default]\ncredential_process = echo '{\"Version\":2}'\n"}),
    "role from source": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r1\nsource_profile = b\nexternal_id = e x\n[profile b]\nrole_arn=arn:r2\nsource_profile=c\nrole_session_name = me\n[profile c]\naws_access_key_id=ABASE\naws_secret_access_key=s\n"}),
    "role self": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r1\nsource_profile = a\naws_access_key_id=ABASE\naws_secret_access_key=s\n"}),
    "role env source": ({"AWS_PROFILE": "a", "AWS_ACCESS_KEY_ID": " ", "AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/ecs"}, {"config": "[profile a]\nrole_arn = arn:r1\ncredential_source = EcsContainer\n"}),
    "role odd source": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r1\ncredential_source = Moon\n"}),
    "role no source": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r1\n"}),
    "role loop": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r1\nsource_profile = b\n[profile b]\nrole_arn = arn:r2\nsource_profile = a\n"}),
    "role denied": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:denied\nsource_profile = b\n[profile b]\naws_access_key_id=ABASE\naws_secret_access_key=s\n"}),
    "role missing source": ({"AWS_PROFILE": "a"}, {"config": "[profile a]\nrole_arn = arn:r\nsource_profile = zz\n"}),
    "web identity env": ({"AWS_WEB_IDENTITY_TOKEN_FILE": "$HOME/token", "AWS_ROLE_ARN": "arn:w", "AWS_ROLE_SESSION_NAME": "sess"}, {"../token": "web+tok"}),
    "web identity no arn": ({"AWS_WEB_IDENTITY_TOKEN_FILE": "$HOME/token"}, {"../token": "web+tok"}),
    "web identity no file": ({"AWS_WEB_IDENTITY_TOKEN_FILE": "$HOME/nope", "AWS_ROLE_ARN": "arn:w"}, {}),
    "web identity profile": ({}, {"config": "[default]\nrole_arn = arn:w\nweb_identity_token_file = $HOME/token\n", "../token": "webtok"}),
    "ecs full": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/ecs?x=1", "AWS_CONTAINER_AUTHORIZATION_TOKEN": "auth"}, {}),
    "ecs token file": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/ecs", "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE": "$HOME/token"}, {"../token": "filetok"}),
    "ecs bad host": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": "http://192.168.1.1/x"}, {}),
    "ecs error body": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/bad"}, {}),
    "ecs 404": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/404"}, {}),
    "scheme sso": ({"AWS_AUTH_SCHEME_PREFERENCE": "httpBearerAuth"}, {"config": "[default]\nsso_session = s\n"}),
    "scheme sso profile": ({"AWS_AUTH_SCHEME_PREFERENCE": "httpBearerAuth", "AWS_PROFILE": "q"}, {"config": "[default]\nsso_session = s\n[sso-session s]\nsso_region=eu-west-1\nsso_start_url=https://s\n"}),
    "scheme sso token": ({"AWS_AUTH_SCHEME_PREFERENCE": "httpBearerAuth"}, {"config": "[default]\nsso_session = s\n[sso-session s]\nsso_region=eu-west-1\nsso_start_url=https://s\n"}),
    "ecs empty": ({"AWS_CONTAINER_CREDENTIALS_FULL_URI": B + "/empty"}, {}),
    "imds": ({"AWS_EC2_METADATA_DISABLED": "false", "AWS_EC2_METADATA_SERVICE_ENDPOINT": B}, {}),
    "sso legacy": ({}, {"config": "[default]\nsso_region = eu-west-1\nsso_start_url = https://s\n" + SSO, "sso/cache/" + cache("https://s"): json.dumps({"accessToken": "ssotok", "expiresAt": GOOD})}),
    "sso session": ({}, {"config": "[default]\nsso_session = dev\n" + SSO + "[sso-session dev]\nsso_region = eu-west-1\nsso_start_url = https://s\n", "sso/cache/" + cache("dev"): json.dumps({"accessToken": "ssotok", "expiresAt": GOOD})}),
    "sso refresh": ({}, {"config": "[default]\nsso_session = dev\n" + SSO + "[sso-session dev]\nsso_region = eu-west-1\nsso_start_url = https://s\n", "sso/cache/" + cache("dev"): json.dumps({"accessToken": "ssotok", "expiresAt": "2020-01-01T00:00:00Z", "refreshToken": "r", "clientId": "ci", "clientSecret": "cs", "registrationExpiresAt": GOOD, "region": "eu-west-1", "startUrl": "https://s"})}),
    "sso expired": ({}, {"config": "[default]\nsso_session = dev\n" + SSO + "[sso-session dev]\nsso_region = eu-west-1\nsso_start_url = https://s\n", "sso/cache/" + cache("dev"): json.dumps({"accessToken": "ssotok", "expiresAt": "2020-01-01T00:00:00Z"})}),
    "sso no cache": ({}, {"config": "[default]\nsso_region = eu-west-1\nsso_start_url = https://s\n" + SSO}),
    "sso session no cache": ({}, {"config": "[default]\nsso_session = dev\n" + SSO + "[sso-session dev]\nsso_region = eu-west-1\nsso_start_url = https://s\n"}),
    "sso session bad cache": ({}, {"config": "[default]\nsso_session = dev\n" + SSO + "[sso-session dev]\nsso_region = eu-west-1\nsso_start_url = https://s\n", "sso/cache/" + cache("dev"): "{}"}),
    "sso bad cache": ({}, {"config": "[default]\nsso_region = eu-west-1\nsso_start_url = https://s\n" + SSO, "sso/cache/" + cache("https://s"): "{}"}),
    "sso no region": ({}, {"config": "[default]\nsso_start_url = https://s\n" + SSO}),
    "sso no role": ({}, {"config": "[default]\nsso_region = r\nsso_start_url = https://s\nsso_account_id = 1\n"}),
    "sso both": ({}, {"config": "[default]\nsso_session = dev\nsso_region = r\n" + SSO}),
    "sso no session": ({}, {"config": "[default]\nsso_session = dev\n" + SSO}),
    "login": ({}, {"config": "[default]\nlogin_session = arn:x\n"}),
    "files elsewhere": ({"AWS_CONFIG_FILE": "$HOME/c", "AWS_SHARED_CREDENTIALS_FILE": "~/d"}, {"../c": "[default]\nregion=x\n", "../d": "[default]\naws_access_key_id=AELSE\naws_secret_access_key=s\n"}),
}
model = {"id": "m", "name": "M", "api": "bedrock-converse-stream", "provider": "amazon-bedrock", "baseUrl": ""}


def one(item) -> str:
    """The requests that one setup makes, and the credential that signs the request to Bedrock. The
    first run has no reply for Bedrock, so that the setups that fail before it end quickly."""
    name, (env, files), key = item
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Services)
    srv.log = []
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    here = f"http://127.0.0.1:{srv.server_port}"
    home = tempfile.mkdtemp(prefix="aws")
    fill = lambda t: t.replace("$HOME", home).replace("$SERVER", here)
    for f, text in files.items():
        path = os.path.normpath(os.path.join(home, ".aws", f))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        open(path, "w").write(fill(text))
    full = {"PATH": "/usr/bin:/bin", "HOME": home} | {k: fill(v) for k, v in (E | env).items()}
    outs = []
    for replies, limit in (([], 6), ([["HTTP/1.1 400 X\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{}"]], 6)):
        case = {"model": model, "messages": [], "tools": [], "options": {"credential": key} if key else {}, "replies": replies}
        open(home + "/case", "w").write(json.dumps(case) + "\n")
        if replies and "errorMessage" in outs[0]:
            break
        if name != "sso refresh": srv.log.clear()
        p = subprocess.Popen([PROGRAM, "bedrock", home + "/case"], env=full, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            outs.append(p.communicate(timeout=limit)[0].decode())
        except subprocess.TimeoutExpired:
            p.kill()
            outs.append(p.communicate()[0].decode())
    out = outs[-1]
    auth = re.search(r"authorization: (.*?)/\d{8}", out)
    tok = re.search(r"x-amz-security-token: (.*)", out)
    err = re.search(r'"errorMessage":"(.*?)","timestamp', out)
    text = [f"== {name}{' with an API key' if key else ''}"] + ["    " + line.replace(home, "$HOME") for line in srv.log]
    text.append(f"    -> {(auth and auth.group(1)) or (re.search(r"authorization: (Bearer .*)", out) or [0, None])[1]} {tok and tok.group(1)} " + (err.group(1) if err and not auth else "").replace(home, "$HOME").replace(here, "$SERVER"))
    if "sso refresh" == name:
        text.append("    " + re.sub(r"20\d\d-[^\"]*", "TIME", open(home + "/.aws/sso/cache/" + cache("dev")).read()))
    shutil.rmtree(home)
    return "\n".join(text)

with ThreadPoolExecutor(8) as pool:
    for text in pool.map(one, [(name, setup, key) for key in (None, "key") for name, setup in CASES.items()]):
        print(text, flush=True)
