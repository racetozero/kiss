"""A tool server on standard input and output with two tools. `die` ends it before it answers."""

import json
import os
import sys

if "die" in sys.argv:
    print("cannot start", file=sys.stderr)
    sys.exit(3)
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    reply = {"jsonrpc": "2.0", "id": message["id"]}
    match message["method"]:
        case "initialize":
            reply["result"] = {"protocolVersion": message["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "demo", "version": "1"}}
        case "tools/list":
            names = ["one", "two", os.environ.get("EXTRA", "three")]
            reply["result"] = {"tools": [{"name": name, "description": f"Tool {name}", "inputSchema": {"type": "object"}} for name in names]}
        case _:
            reply["error"] = {"code": -32601, "message": "unknown method"}
    print(json.dumps(reply), flush=True)
