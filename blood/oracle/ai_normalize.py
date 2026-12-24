#!/usr/bin/env python3
"""Take out of the output of an oracle program what may differ between two right programs.

    python3 blood/oracle/ai_normalize.py <RAW >NORMAL

Random call IDs get one name. The signature of a request to AWS is checked here, against the secret
key `secret`, and replaced by the result: the AWS SDK also signs headers that only it sends. The SDK
writes the members of a JSON document in the order of a hash map, so they are sorted.
"""

import hashlib
import hmac
import json
import re
import sys
import urllib.parse


def signature_result(line: str, headers: dict[str, str], body: str) -> str:
    """`valid` or `INVALID` for the signature of a request, with who signed it for what."""
    method, target, _ = line.split(" ", 2)
    path, _, query = target.partition("?")
    found = re.fullmatch(r"AWS4-HMAC-SHA256 Credential=([^/]+)/(\d{8}/[^,]+), SignedHeaders=([^,]+), Signature=(\w+)", headers["authorization"])
    if not found:
        return "INVALID form"
    key_id, scope, names, signature = found.groups()
    if any(name not in headers for name in names.split(";") if name != "x-amz-user-agent"):
        return "INVALID names"
    if "x-amz-user-agent" in names.split(";"):
        return f"{key_id} {scope[9:]} signed by the SDK"
    canonical = "\n".join([
        method, urllib.parse.quote(path, safe="/-_.~"), "&".join(sorted(query.split("&"))),
        "".join(f"{name}:{headers[name]}\n" for name in names.split(";")), names, hashlib.sha256(body.encode()).hexdigest(),
    ])
    key = b"AWS4secret"
    for part in scope.split("/"):
        key = hmac.new(key, part.encode(), hashlib.sha256).digest()
    text = f"AWS4-HMAC-SHA256\n{headers['x-amz-date']}\n{scope}\n{hashlib.sha256(canonical.encode()).hexdigest()}"
    own = hmac.new(key, text.encode(), hashlib.sha256).hexdigest()
    return f"{key_id} {scope[9:]} signed by the SDK" if own == signature else "INVALID signature"


def sort_documents(value):
    if isinstance(value, dict):
        return {k: json.loads(json.dumps(v, sort_keys=True)) if k in ("json", "input", "additionalModelRequestFields") else sort_documents(v) for k, v in value.items()}
    return [sort_documents(v) for v in value] if isinstance(value, list) else value


def main() -> None:
    lines = re.sub(r"call_[0-9a-f]{32}", "call_random", sys.stdin.buffer.read().decode(errors="replace")).split("\n")
    at = 0
    while at < len(lines):
        end = at + 1
        while lines[at].startswith("> POST ") and end < len(lines) and re.match(r"> [a-z0-9-]+: ", lines[end]):
            end += 1
        headers = dict(line[2:].split(": ", 1) for line in lines[at + 1 : end])
        if "x-amz-date" in headers and end < len(lines):
            body = lines[end][2:]
            headers["authorization"] = signature_result(lines[at][2:], headers, body)
            for name in ["x-amz-date", "host"]:
                del headers[name]
            print(lines[at])
            for name in sorted(headers):
                print(f"> {name}: {headers[name]}")
            print("> " + json.dumps(sort_documents(json.loads(body)), ensure_ascii=False))
            at = end + 1
            continue
        if lines[at].startswith("> {") and '"inferenceConfig"' in lines[at]:
            lines[at] = "> " + json.dumps(sort_documents(json.loads(lines[at][2:])), ensure_ascii=False)
        print(lines[at], end="\n" if at + 1 < len(lines) else "")
        at += 1


main()
