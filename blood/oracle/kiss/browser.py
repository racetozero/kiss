"""Plays the user's browser: it notes the login page and goes back to the local callback at once."""

import os
import sys
import urllib.parse
import urllib.request

page = urllib.parse.urlsplit(sys.argv[1])
query = dict(urllib.parse.parse_qsl(page.query))
names = " ".join(sorted(query))
with open(os.environ["KISS_ORACLE_CALLS"], "a") as calls:
    calls.write(f"browser {page.scheme}://{page.netloc}{page.path} [{names}]\n")
back = query.get("redirect_uri") or query.get("callback_url")
if back and urllib.parse.urlsplit(back).hostname in ("localhost", "127.0.0.1"):
    answer = {"code": "oracle-code"}
    if "state" in query:
        answer["state"] = query["state"]
    if os.environ.get("KISS_ORACLE_DENY"):
        answer = {"error": "access_denied", "error_description": "no thanks", "state": query.get("state", "")}
    mark = "&" if "?" in back else "?"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        reply = opener.open(back + mark + urllib.parse.urlencode(answer), timeout=10)
        text = f"{reply.status} {reply.read().decode()}"
    except urllib.error.HTTPError as error:
        text = f"{error.code} {error.read().decode()}"
    with open(os.environ["KISS_ORACLE_CALLS"], "a") as calls:
        calls.write(f"page {text}\n")
